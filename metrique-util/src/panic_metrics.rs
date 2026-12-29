// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

//! Record panics as metrics entries.
//!
//! A [`PanicRecorder`] turns each panic into a [`PanicMetrics`] entry, appends
//! it to a sink, and waits up to a time limit for the sink to flush.
//!
//! Call [`PanicRecorder::install`] once, early in `main`:
//!
//! ```
//! use metrique::ServiceMetrics;
//! use metrique::writer::{AttachGlobalEntrySink, BoxEntrySink};
//! use metrique_util::panic_metrics::PanicRecorder;
//!
//! // Writes to the global `ServiceMetrics` sink, looked up at panic time.
//! // Entries are dropped while nothing is attached to `ServiceMetrics`.
//! let sink = BoxEntrySink::lazy(ServiceMetrics::try_sink);
//! PanicRecorder::builder(sink).build().unwrap().install();
//! ```
//!
//! # Using your own panic hook
//!
//! If your application needs its own panic hook, set it after `install` and
//! wrap the hook that [`std::panic::take_hook`] returns. That hook records the
//! panic, then calls the hook that was set before `install`. Your wrapper
//! decides whether its own work runs before or after it.
//!
//! ```
//! use metrique::ServiceMetrics;
//! use metrique::writer::{AttachGlobalEntrySink, BoxEntrySink};
//! use metrique_util::panic_metrics::PanicRecorder;
//!
//! let sink = BoxEntrySink::lazy(ServiceMetrics::try_sink);
//! PanicRecorder::builder(sink).build().unwrap().install();
//!
//! let recorder_hook = std::panic::take_hook();
//! std::panic::set_hook(Box::new(move |info| {
//!     // your work here, before or after
//!     recorder_hook(info);
//! }));
//! ```
//!
//! To record without calling any earlier hook, call [`PanicRecorder::record`]
//! from a hook you own instead of `install`.
//!
//! # Entry
//!
//! `PanicCount` (always 1) is the only metric. `Location`, `Thread` and
//! `Message` are properties. In EMF the entry has one dimension, `Event=Panic`
//! by default; see [`PanicRecorderBuilder::dimension`].
//!
//! # Field names
//!
//! The built-in fields are named in PascalCase: `PanicCount`, `Location`,
//! `Thread` and `Message`. A parent struct's `rename_all` does not change
//! them. If you flatten [`PanicMetrics`] with
//! `#[metrics(flatten, prefix = "...")]`, the prefix is added to them.
//!
//! The names you pass to [`PanicRecorderBuilder::dimension`] and
//! [`PanicRecorderBuilder::static_field`] are written exactly as given.
//! `rename_all` and `prefix` only rename fields that the `#[metrics]` macro
//! sees at compile time, and these names are chosen at run time. So write them
//! in the case you want in the output, and include any prefix in the name
//! itself. For example, `.static_field("stage", "prod")` writes `stage` next
//! to `PanicCount`, and flattening with a prefix adds it to `PanicCount` but
//! not to `Event`.
//!
//! # Not covered
//!
//! Anything that ends the process without running the panic hook, such as a
//! stack overflow or an out-of-memory kill.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::fmt;
use std::panic::PanicHookInfo;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Weak};
use std::task::{Context, Wake, Waker};
use std::thread::Thread;
use std::time::{Duration, Instant};

use metrique::emf::EntryDimensions;
use metrique::unit_of_work::metrics;
use metrique::writer::{AnyEntrySink, BoxEntrySink, Entry, EntryWriter};

const DEFAULT_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);
const DEFAULT_MAX_MESSAGE_CHARS: usize = 512;
const BUILT_IN_FIELDS: [&str; 4] = ["PanicCount", "Location", "Thread", "Message"];

thread_local! {
    static IN_FLUSH_THREAD: Cell<bool> = const { Cell::new(false) };
    // On a thread that panicked: for each recorder (by id), the last helper
    // thread it started from this thread. The helper holds the only strong
    // reference until its append and flush return, so a live `Weak` means that
    // helper is still running. Limits each recorder to one helper per thread
    // at a time.
    static RUNNING_HELPERS: RefCell<Vec<(usize, Weak<()>)>> = const { RefCell::new(Vec::new()) };
}

static NEXT_RECORDER_ID: AtomicUsize = AtomicUsize::new(0);

/// Records panics as metrics entries on a sink.
///
/// Build one with [`PanicRecorder::builder`], then call
/// [`install`](Self::install).
#[derive(Debug)]
pub struct PanicRecorder {
    sink: BoxEntrySink,
    flush_timeout: Duration,
    message: PanicMessage,
    fields: Arc<RecorderFields>,
    id: usize,
}

impl PanicRecorder {
    /// Start building a recorder that writes to `sink`. Use the sink your
    /// other metrics go to.
    ///
    /// For a global sink such as `ServiceMetrics`, pass
    /// `BoxEntrySink::lazy(ServiceMetrics::try_sink)` to look it up at panic
    /// time.
    ///
    /// ```
    /// use metrique_util::panic_metrics::PanicRecorder;
    /// # use metrique::writer::{BoxEntry, BoxEntrySink, sink::VecEntrySink};
    /// # let my_sink = BoxEntrySink::new(VecEntrySink::<BoxEntry>::new());
    ///
    /// let recorder = PanicRecorder::builder(my_sink)
    ///     .static_field("Stage", "prod")
    ///     .build()
    ///     .unwrap();
    /// recorder.install();
    /// ```
    pub fn builder(sink: BoxEntrySink) -> PanicRecorderBuilder {
        PanicRecorderBuilder::new(sink)
    }

    /// Record one panic: build an entry from `info`, append it to the sink,
    /// and wait up to the flush timeout for the sink to flush.
    ///
    /// Prefer [`install`](Self::install). Call `record` from your own hook
    /// only if you do not want any earlier hook called.
    ///
    /// A panic raised by the sink while it writes the entry is not recorded.
    /// If a thread panics again while the sink is still appending or flushing
    /// that thread's previous entry, the new panic is not recorded and a
    /// `tracing` warning is logged.
    pub fn record(&self, info: &PanicHookInfo<'_>) {
        if IN_FLUSH_THREAD.with(Cell::get) {
            return;
        }
        let helper = Arc::new(());
        // `try_with` fails only while this thread's locals are being destroyed;
        // record without the limit then.
        let busy = RUNNING_HELPERS
            .try_with(|running| {
                let mut running = running.borrow_mut();
                running.retain(|(_, h)| h.strong_count() > 0);
                if running.iter().any(|(id, _)| *id == self.id) {
                    return true;
                }
                running.push((self.id, Arc::downgrade(&helper)));
                false
            })
            .unwrap_or(false);
        if busy {
            tracing::warn!(
                "panic not recorded: the previous panic on this thread is still being recorded"
            );
            return;
        }
        let entry = PanicMetrics::from_hook_info(info, self);
        append_and_flush(entry, self.sink.clone(), self.flush_timeout, helper);
    }

    /// Set a panic hook that calls [`record`](Self::record), then the hook
    /// that was set before it.
    ///
    /// Call once, early in `main`. Each call adds a hook, so two calls record
    /// each panic twice. To add your own hook, wrap this one afterwards; see
    /// the [module docs](self#using-your-own-panic-hook).
    pub fn install(self) {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            self.record(info);
            previous(info);
        }));
    }
}

/// Builds a [`PanicRecorder`].
///
/// Defaults: 2 second flush timeout, first 512 characters of the message,
/// dimension `Event=Panic`.
#[derive(Debug)]
pub struct PanicRecorderBuilder {
    sink: BoxEntrySink,
    flush_timeout: Duration,
    message: PanicMessage,
    dimension: (String, String),
    static_fields: Vec<(String, String)>,
}

impl PanicRecorderBuilder {
    fn new(sink: BoxEntrySink) -> Self {
        Self {
            sink,
            flush_timeout: DEFAULT_FLUSH_TIMEOUT,
            message: PanicMessage::include_chars(DEFAULT_MAX_MESSAGE_CHARS),
            dimension: ("Event".to_owned(), "Panic".to_owned()),
            static_fields: Vec::new(),
        }
    }

    /// How long the panicking thread waits for the sink to flush. Default 2
    /// seconds.
    ///
    /// If the sink does not flush in time, the entry may be lost and a
    /// `tracing` warning is logged. The flush runs without an async runtime,
    /// so a sink whose flush needs one may not finish in time.
    ///
    /// `Duration::ZERO` appends the entry without flushing or waiting, so the
    /// entry is lost if the process exits first. With `panic = "abort"` the
    /// process ends as soon as the hook returns, so [`build`](Self::build)
    /// rejects a zero timeout.
    pub fn flush_timeout(mut self, timeout: Duration) -> Self {
        self.flush_timeout = timeout;
        self
    }

    /// Whether to record the panic message, and how much of it.
    /// Default `PanicMessage::include_chars(512)`.
    pub fn message_capture(mut self, message: PanicMessage) -> Self {
        self.message = message;
        self
    }

    /// The entry's EMF dimension. Default `("Event", "Panic")`.
    ///
    /// Every format writes it as a string field. EMF also adds `name` to each
    /// dimension set the formatter is configured with, so `[["Service"]]`
    /// becomes `[["Service", "Event"]]`. JSON and `LocalFormat` ignore the
    /// dimension and write a plain property. `metrique-otel` makes it an
    /// attribute, as it does for every string field.
    ///
    /// `name` is written exactly as given. `rename_all` and `prefix` do not
    /// change it; see [Field names](self#field-names).
    pub fn dimension(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.dimension = (name.into(), value.into());
        self
    }

    /// A property with a fixed value, written on every entry, such as the
    /// deployment stage. Can be called more than once.
    ///
    /// `name` is written exactly as given. `rename_all` and `prefix` do not
    /// change it; see [Field names](self#field-names).
    pub fn static_field(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.static_fields.push((name.into(), value.into()));
        self
    }

    /// Finish building.
    ///
    /// Fails if a dimension or static field name is empty or used twice
    /// (including the built-in field names), or if the flush timeout is zero
    /// and the program is built with `panic = "abort"`. Names are compared
    /// exactly as written, so `location` does not clash with `Location`.
    pub fn build(self) -> Result<PanicRecorder, PanicRecorderError> {
        check_flush_timeout(self.flush_timeout, cfg!(panic = "abort"))?;
        let (dimension_name, dimension_value) = self.dimension;
        let mut seen: Vec<&str> = BUILT_IN_FIELDS.to_vec();
        for name in std::iter::once(&dimension_name).chain(self.static_fields.iter().map(|f| &f.0))
        {
            if name.is_empty() || seen.contains(&name.as_str()) {
                return Err(PanicRecorderError::InvalidFieldName { name: name.clone() });
            }
            seen.push(name);
        }
        let dimensions = EntryDimensions::new(Cow::Owned(vec![Cow::Owned(vec![Cow::Owned(
            dimension_name.clone(),
        )])]));
        Ok(PanicRecorder {
            sink: self.sink,
            flush_timeout: self.flush_timeout,
            message: self.message,
            fields: Arc::new(RecorderFields {
                dimensions,
                dimension_name,
                dimension_value,
                static_fields: self.static_fields,
            }),
            id: NEXT_RECORDER_ID.fetch_add(1, Ordering::Relaxed),
        })
    }
}

/// Why [`PanicRecorderBuilder::build`] failed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PanicRecorderError {
    /// A dimension or static field name is empty or already in use.
    #[non_exhaustive]
    InvalidFieldName {
        /// The rejected name.
        name: String,
    },
    /// The flush timeout is zero and the program is built with
    /// `panic = "abort"`. The process would abort before the entry is
    /// written, so no panic would be recorded.
    ZeroFlushTimeoutWithAbort,
}

impl fmt::Display for PanicRecorderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFieldName { name } => {
                write!(f, "field name {name:?} is empty or already in use")
            }
            Self::ZeroFlushTimeoutWithAbort => write!(
                f,
                "a zero flush timeout records nothing with panic = \"abort\": \
                 the process aborts before the entry is written"
            ),
        }
    }
}

// Split out from `build` so both panic strategies can be tested; tests always
// build with `panic = "unwind"`.
fn check_flush_timeout(timeout: Duration, panic_abort: bool) -> Result<(), PanicRecorderError> {
    if panic_abort && timeout.is_zero() {
        return Err(PanicRecorderError::ZeroFlushTimeoutWithAbort);
    }
    Ok(())
}

impl std::error::Error for PanicRecorderError {}

/// Whether to record the panic message.
///
/// A message can quote the data being processed, so applications that handle
/// sensitive data can leave it out. Only the `panic!` message is recorded,
/// never a backtrace. A panic whose payload is not a string has no message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PanicMessage {
    /// Record the message, cut to at most `max_chars` characters.
    #[non_exhaustive]
    Include {
        /// The most characters to keep.
        max_chars: usize,
    },
    /// Leave the message out.
    Omit,
}

impl PanicMessage {
    /// Record the message, cut to at most `max_chars` characters.
    pub fn include_chars(max_chars: usize) -> Self {
        Self::Include { max_chars }
    }

    /// Leave the message out.
    pub fn omit() -> Self {
        Self::Omit
    }
}

/// The metrics entry for one panic.
///
/// Fields: `PanicCount` (always 1), `Location` (`file:line:column`), `Thread`
/// (if the thread is named) and `Message`, plus the recorder's dimension and
/// static fields.
///
/// # Flattening
///
/// You can flatten this into your own struct with `#[metrics(flatten)]`. That
/// bypasses [`PanicRecorder::record`]: you write your own panic hook, append
/// the entry, and do your own flush and timeout. The parent must not set
/// `emf::dimension_sets`, because this entry already sets its dimension.
///
/// A `prefix` in `#[metrics(flatten, prefix = "...")]` is added to the
/// built-in field names, but not to the recorder's dimension and static
/// fields. The parent's `rename_all` changes neither. See
/// [Field names](self#field-names).
///
/// For fixed fields only, use [`PanicRecorderBuilder::static_field`] with
/// [`PanicRecorder::install`] instead. That needs no custom hook.
#[metrics(rename_all = "PascalCase")]
pub struct PanicMetrics {
    panic_count: u64,
    location: Option<String>,
    thread: Option<String>,
    message: Option<String>,
    #[metrics(flatten_entry, no_close)]
    recorder_fields: SharedRecorderFields,
}

impl PanicMetrics {
    /// Build the entry for one panic, using `recorder`'s settings.
    ///
    /// This only builds the entry. It does not append or flush it; see
    /// [Flattening](PanicMetrics#flattening).
    ///
    /// ```
    /// use metrique::unit_of_work::metrics;
    /// use metrique_util::panic_metrics::{PanicMetrics, PanicRecorder};
    /// # use metrique::writer::{BoxEntry, BoxEntrySink, sink::VecEntrySink};
    /// # let sink = BoxEntrySink::new(VecEntrySink::<BoxEntry>::new());
    ///
    /// #[metrics(rename_all = "PascalCase")]
    /// struct MyPanicMetrics {
    ///     request_kind: &'static str,
    ///     #[metrics(flatten)]
    ///     panic: PanicMetrics,
    /// }
    ///
    /// let recorder = PanicRecorder::builder(sink.clone()).build().unwrap();
    /// std::panic::set_hook(Box::new(move |info| {
    ///     let panic = PanicMetrics::from_hook_info(info, &recorder);
    ///     MyPanicMetrics { request_kind: "Get", panic }.append_on_drop(sink.clone());
    ///     // flush `sink` here, with your own timeout
    /// }));
    /// ```
    pub fn from_hook_info(info: &PanicHookInfo<'_>, recorder: &PanicRecorder) -> Self {
        let message = match recorder.message {
            PanicMessage::Include { max_chars } => info
                .payload_as_str()
                .map(|m| m.chars().take(max_chars).collect()),
            PanicMessage::Omit => None,
        };
        PanicMetrics {
            panic_count: 1,
            location: info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())),
            thread: std::thread::current().name().map(str::to_owned),
            message,
            recorder_fields: SharedRecorderFields(recorder.fields.clone()),
        }
    }
}

#[derive(Debug)]
struct RecorderFields {
    dimensions: EntryDimensions,
    dimension_name: String,
    dimension_value: String,
    static_fields: Vec<(String, String)>,
}

// Writes the dimension and static fields, and passes the dimension to EMF as entry configuration.
#[derive(Debug)]
struct SharedRecorderFields(Arc<RecorderFields>);

impl Entry for SharedRecorderFields {
    fn write<'a>(&'a self, writer: &mut impl EntryWriter<'a>) {
        writer.config(&self.0.dimensions);
        writer.value(
            self.0.dimension_name.as_str(),
            self.0.dimension_value.as_str(),
        );
        for (name, value) in &self.0.static_fields {
            writer.value(name.as_str(), value.as_str());
        }
    }

    fn descriptors(&self) -> metrique::writer::core::Descriptors<'_> {
        metrique::writer::core::Descriptors::Unavailable
    }
}

// Append and flush run on a helper thread, so a sink lock held by the
// panicking thread (such as `FlushImmediately`'s) cannot deadlock the hook. The
// helper has no async runtime; it polls the flush with `block_on` and stops at
// the deadline. An `append` or a `poll` that blocks is not interrupted. A panic
// on the helper is not recorded (`IN_FLUSH_THREAD`), so a failing sink cannot
// loop.
//
// `helper` is dropped once the flush returns (or the helper panics, or fails
// to start), which lets the panicking thread start another helper. It is held
// through the flush because a `poll` that blocks is not stopped by the
// deadline.
fn append_and_flush(entry: PanicMetrics, sink: BoxEntrySink, timeout: Duration, helper: Arc<()>) {
    let deadline = Instant::now().checked_add(timeout);
    // Only one message is ever sent. `std::sync::mpsc` is used because std has
    // no stable oneshot, and the hook needs a blocking `recv_timeout` without
    // an async runtime (tokio's `oneshot::blocking_recv` has no timeout and
    // panics on a runtime thread). If the helper panics, `done_tx` is dropped
    // unsent and `recv_timeout` reports `Disconnected`.
    let (done_tx, done_rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("panic-metrics-flush".into())
        .spawn(move || {
            // Declared after `done_tx`, so if the append or flush panics,
            // `helper` is dropped first and the slot is free by the time the
            // hook sees `Disconnected`.
            let done_tx = done_tx;
            let helper = helper;
            IN_FLUSH_THREAD.with(|f| f.set(true));
            drop(entry.append_on_drop(sink.clone()));
            let outcome = if timeout.is_zero() {
                FlushOutcome::Completed
            } else {
                block_on(AnyEntrySink::flush_async(&sink), deadline)
            };
            drop(helper);
            let _ = done_tx.send(outcome);
        });
    if spawned.is_err() {
        tracing::warn!("panic not recorded: could not start the flush thread");
        return;
    }
    if timeout.is_zero() {
        return;
    }
    match done_rx.recv_timeout(timeout) {
        Ok(FlushOutcome::Completed) => {}
        Ok(FlushOutcome::TimedOut) | Err(RecvTimeoutError::Timeout) => {
            tracing::warn!(
                ?timeout,
                "panic entry may be lost: the sink did not flush in time"
            );
        }
        Err(RecvTimeoutError::Disconnected) => {
            tracing::warn!("panic entry may be lost: the sink's flush panicked");
        }
    }
}

struct ThreadWaker(Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

enum FlushOutcome {
    Completed,
    TimedOut,
}

// Polls `future` until it finishes or `deadline` passes. `None` means no deadline.
fn block_on(future: impl Future<Output = ()>, deadline: Option<Instant>) -> FlushOutcome {
    let mut future = pin!(future);
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    while future.as_mut().poll(&mut cx).is_pending() {
        match deadline {
            None => std::thread::park(),
            Some(deadline) => {
                let now = Instant::now();
                if now >= deadline {
                    return FlushOutcome::TimedOut;
                }
                std::thread::park_timeout(deadline - now);
            }
        }
    }
    FlushOutcome::Completed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_on_reports_whether_the_future_finished_in_time() {
        let soon = Instant::now().checked_add(Duration::from_millis(10));
        assert!(matches!(
            block_on(std::future::ready(()), soon),
            FlushOutcome::Completed
        ));
        assert!(matches!(
            block_on(std::future::pending(), soon),
            FlushOutcome::TimedOut
        ));
    }

    #[test]
    fn zero_flush_timeout_is_rejected_only_with_panic_abort() {
        assert_eq!(
            check_flush_timeout(Duration::ZERO, true),
            Err(PanicRecorderError::ZeroFlushTimeoutWithAbort)
        );
        assert_eq!(check_flush_timeout(Duration::ZERO, false), Ok(()));
        assert_eq!(check_flush_timeout(Duration::from_millis(1), true), Ok(()));
    }
}
