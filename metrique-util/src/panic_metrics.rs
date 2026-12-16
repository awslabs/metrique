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
//! use metrique_util::panic_metrics::PanicRecorder;
//!
//! // Writes to the global `ServiceMetrics` sink, looked up at panic time.
//! PanicRecorder::default().install();
//! ```
//!
//! If your application needs its own panic hook, set it after `install` and
//! wrap the hook that [`std::panic::take_hook`] returns. That hook records the
//! panic, then calls the hook that was set before `install`. Your wrapper
//! decides whether its own work runs before or after it.
//!
//! ```
//! use metrique_util::panic_metrics::PanicRecorder;
//!
//! PanicRecorder::default().install();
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
//! # Not covered
//!
//! Anything that ends the process without running the panic hook, such as a
//! stack overflow or an out-of-memory kill.

use std::borrow::Cow;
use std::cell::Cell;
use std::fmt;
use std::panic::PanicHookInfo;
use std::pin::pin;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::task::{Context, Wake, Waker};
use std::thread::Thread;
use std::time::Duration;

use metrique::ServiceMetrics;
use metrique::emf::EntryDimensions;
use metrique::unit_of_work::metrics;
use metrique::writer::{AnyEntrySink, AttachGlobalEntrySink, BoxEntrySink, Entry, EntryWriter};

const DEFAULT_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);
const DEFAULT_MAX_MESSAGE_CHARS: usize = 512;
const BUILT_IN_FIELDS: [&str; 4] = ["PanicCount", "Location", "Thread", "Message"];

thread_local! {
    static IN_FLUSH_THREAD: Cell<bool> = const { Cell::new(false) };
}

/// Records panics as metrics entries on a sink.
///
/// Build one with [`PanicRecorder::default`] (global `ServiceMetrics` sink) or
/// [`PanicRecorder::builder`], then call [`install`](Self::install).
#[derive(Debug)]
pub struct PanicRecorder {
    sink: SinkSource,
    flush_timeout: Duration,
    message: PanicMessage,
    fields: Arc<RecorderFields>,
}

#[derive(Debug)]
enum SinkSource {
    Sink(BoxEntrySink),
    Global(fn() -> Option<BoxEntrySink>),
}

impl Default for PanicRecorder {
    /// A recorder for the global `ServiceMetrics` sink with default settings.
    ///
    /// The sink is looked up at panic time, so this works before or after
    /// `ServiceMetrics` is attached. If nothing is attached, the entry is
    /// dropped with a `tracing` warning.
    fn default() -> Self {
        PanicRecorderBuilder::new()
            .global_sink::<ServiceMetrics>()
            .build()
            .expect("default settings are valid")
    }
}

impl PanicRecorder {
    /// Start building a recorder.
    ///
    /// ```
    /// use metrique_util::panic_metrics::PanicRecorder;
    /// # use metrique::writer::{BoxEntry, BoxEntrySink, sink::VecEntrySink};
    /// # let my_sink = BoxEntrySink::new(VecEntrySink::<BoxEntry>::new());
    ///
    /// let recorder = PanicRecorder::builder()
    ///     .sink(my_sink)
    ///     .static_field("Stage", "prod")
    ///     .build()
    ///     .unwrap();
    /// recorder.install();
    /// ```
    pub fn builder() -> PanicRecorderBuilder {
        PanicRecorderBuilder::new()
    }

    /// Record one panic: build an entry from `info`, append it, and wait up to
    /// the flush timeout for the sink to flush.
    ///
    /// Prefer [`install`](Self::install). Call `record` from your own hook
    /// only if you do not want any earlier hook called.
    ///
    /// Panics raised by the sink's own flush are not recorded, so a failing
    /// sink cannot cause a loop.
    pub fn record(&self, info: &PanicHookInfo<'_>) {
        if IN_FLUSH_THREAD.with(Cell::get) {
            return;
        }
        let sink = match &self.sink {
            SinkSource::Sink(sink) => sink.clone(),
            SinkSource::Global(try_sink) => match try_sink() {
                Some(sink) => sink,
                None => {
                    tracing::warn!("panic not recorded: no sink is attached to the global sink");
                    return;
                }
            },
        };
        drop(PanicMetrics::from_hook_info(info, self).append_on_drop(sink.clone()));
        if !self.flush_timeout.is_zero() {
            flush_with_timeout(&sink, self.flush_timeout);
        }
    }

    /// Set a panic hook that calls [`record`](Self::record), then the hook
    /// that was set before it.
    ///
    /// Call once, early in `main`. Each call adds a hook, so two calls record
    /// each panic twice. To add your own hook, wrap this one afterwards; see
    /// the [module docs](self).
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
/// dimension `Event=Panic`. A sink is required.
#[derive(Debug)]
pub struct PanicRecorderBuilder {
    sink: Option<SinkSource>,
    flush_timeout: Duration,
    message: PanicMessage,
    dimension: (String, String),
    static_fields: Vec<(String, String)>,
}

impl PanicRecorderBuilder {
    fn new() -> Self {
        Self {
            sink: None,
            flush_timeout: DEFAULT_FLUSH_TIMEOUT,
            message: PanicMessage::include_chars(DEFAULT_MAX_MESSAGE_CHARS),
            dimension: ("Event".to_owned(), "Panic".to_owned()),
            static_fields: Vec::new(),
        }
    }

    /// Write entries to `sink`. Use the sink your other metrics go to.
    pub fn sink(mut self, sink: BoxEntrySink) -> Self {
        self.sink = Some(SinkSource::Sink(sink));
        self
    }

    /// Write entries to the global sink `G`, looked up at panic time.
    ///
    /// If nothing is attached to `G` then, the entry is dropped with a
    /// `tracing` warning.
    pub fn global_sink<G: AttachGlobalEntrySink>(mut self) -> Self {
        self.sink = Some(SinkSource::Global(G::try_sink));
        self
    }

    /// How long the panicking thread waits for the flush. Default 2 seconds.
    /// `Duration::ZERO` skips the wait.
    ///
    /// The flush runs on a helper thread with no async runtime. If it does not
    /// finish in time, the entry may be lost, a `tracing` warning is logged,
    /// and the helper thread is left waiting on the flush. Appending the entry
    /// runs on the panicking thread and is not covered by the timeout.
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
    /// Other formats write it as a plain property.
    pub fn dimension(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.dimension = (name.into(), value.into());
        self
    }

    /// A property with a fixed value, written on every entry, such as the
    /// deployment stage. Can be called more than once.
    pub fn static_field(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.static_fields.push((name.into(), value.into()));
        self
    }

    /// Finish building.
    ///
    /// Fails if no sink was set, or if a dimension or static field name is
    /// empty or used twice (including the built-in field names).
    pub fn build(self) -> Result<PanicRecorder, PanicRecorderError> {
        let sink = self.sink.ok_or(PanicRecorderError::MissingSink)?;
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
            sink,
            flush_timeout: self.flush_timeout,
            message: self.message,
            fields: Arc::new(RecorderFields {
                dimensions,
                dimension_name,
                dimension_value,
                static_fields: self.static_fields,
            }),
        })
    }
}

/// Why [`PanicRecorderBuilder::build`] failed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PanicRecorderError {
    /// No sink was set. Call `sink` or `global_sink`.
    MissingSink,
    /// A dimension or static field name is empty or already in use.
    #[non_exhaustive]
    InvalidFieldName {
        /// The rejected name.
        name: String,
    },
}

impl fmt::Display for PanicRecorderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingSink => f.write_str("no sink was set on the PanicRecorderBuilder"),
            Self::InvalidFieldName { name } => {
                write!(f, "field name {name:?} is empty or already in use")
            }
        }
    }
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
    /// let recorder = PanicRecorder::builder().sink(sink.clone()).build().unwrap();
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

fn flush_with_timeout(sink: &BoxEntrySink, timeout: Duration) {
    let flush = AnyEntrySink::flush_async(sink);
    let (done_tx, done_rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("panic-metrics-flush".into())
        .spawn(move || {
            IN_FLUSH_THREAD.with(|f| f.set(true));
            block_on(flush);
            let _ = done_tx.send(());
        });
    if spawned.is_err() {
        tracing::warn!("panic entry not flushed: could not start the flush thread");
        return;
    }
    match done_rx.recv_timeout(timeout) {
        Ok(()) => {}
        Err(RecvTimeoutError::Timeout) => {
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

fn block_on(future: impl Future<Output = ()>) {
    let mut future = pin!(future);
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    while future.as_mut().poll(&mut cx).is_pending() {
        std::thread::park();
    }
}
