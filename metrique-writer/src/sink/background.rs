// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use metrique_writer_core::{
    BoxEntrySink, EntryIoStream, IoStreamError, ValidationError, sink::FlushWait,
};

use crate::{Entry, EntryIoStreamExt, EntrySink, rate_limit::rate_limited};

#[cfg(feature = "metrics-rs")]
use super::metrics::{BackgroundQueueMetricsRsObserver, LocalRecorderVersion};
use super::metrics::{DescribedMetric, GlobalRecorderVersion, MetricsRsType, MetricsRsUnit};
use super::observer::{BackgroundQueueEvent, BackgroundQueueObserver};
use super::shuttle_primitives::{
    ArrayQueue, AtomicBool, Ordering, Parker, Unparker, deadline_reached, mpsc, thread,
};

/// Builder for [`BackgroundQueue`]
pub struct BackgroundQueueBuilder {
    capacity: usize,
    thread_name: String,
    metric_name: Option<String>,
    observer: Option<Box<dyn BackgroundQueueObserver>>,
    flush_interval: Duration,
    shutdown_timeout: Duration,
}

impl Default for BackgroundQueueBuilder {
    fn default() -> Self {
        Self {
            capacity: 64 * 1024,
            thread_name: "metric-background-queue".into(),
            metric_name: None,
            observer: None,
            flush_interval: Duration::from_secs(1),
            shutdown_timeout: Duration::from_secs(30),
        }
    }
}

/// Contains metadata for the BackgroundQueue metrics emitted by this crate, for implementing
/// your custom describe function.
///
///
/// The following metrics exist:
/// 1. `metrique_idle_percent` - the percentage of time that the background queue is idle.
/// 2. `metrique_queue_len` - the measured length of the background queue.
/// 3. `metrique_metrics_emitted` - the count of metrics emitted.
/// 4. `metrique_io_errors` - the amount of IO errors encountered emitting metrics.
/// 5. `metrique_validation_errors` - the amount of validation errors encountered emitting metrics.
/// 6. `metrique_queue_overflows` - the count of metrics being lost due to a full queue.
pub const BACKGROUND_QUEUE_METRICS: &[DescribedMetric] = &[
    DescribedMetric {
        name: "metrique_idle_percent",
        unit: MetricsRsUnit::Percent,
        r#type: MetricsRsType::Histogram,
        description: "Percent of time the background queue is idle",
    },
    DescribedMetric {
        name: "metrique_queue_len",
        unit: MetricsRsUnit::Count,
        r#type: MetricsRsType::Histogram,
        description: "Length of the background queue",
    },
    DescribedMetric {
        name: "metrique_metrics_emitted",
        unit: MetricsRsUnit::Count,
        r#type: MetricsRsType::Counter,
        description: "Number of metrics emitted from this queue",
    },
    DescribedMetric {
        name: "metrique_io_errors",
        unit: MetricsRsUnit::Count,
        r#type: MetricsRsType::Counter,
        description: "Number of IO errors when emitting from this queue",
    },
    DescribedMetric {
        name: "metrique_validation_errors",
        unit: MetricsRsUnit::Count,
        r#type: MetricsRsType::Counter,
        description: "Number of metric validation errors when emitting from this queue",
    },
    DescribedMetric {
        name: "metrique_queue_overflows",
        unit: MetricsRsUnit::Count,
        r#type: MetricsRsType::Counter,
        description: "Number of metrics lost due to the queue being full",
    },
];

impl BackgroundQueueBuilder {
    /// Create a new [`BackgroundQueueBuilder`] with the default configuration.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the number of entries that can be stored in the background queue before older entries start being dropped.
    ///
    /// Defaults to `64*1024`. Note that this is the *number* of entries, not their byte size when written.
    ///
    /// Higher capacity values give greater tolerance for transient writer slowdowns but comes at the cost of higher
    /// memory consumption. It also won't help if entries are being appended faster than the writer can consume them on
    /// average.
    ///
    /// Note that we deliberately drop the oldest entries on hitting capacity. We almost always care more about the most
    /// recent metrics as they're more reflective of the system state. See the [`crate`] documentation.
    ///
    /// A [`tracing`] error will be emitted periodically if metrics are being dropped.
    pub fn capacity(mut self, capacity: usize) -> Self {
        assert!(capacity > 0);
        self.capacity = capacity;
        self
    }

    /// Thread name assigned to the background thread that reads from the queue.
    pub fn thread_name(mut self, name: impl Into<String>) -> Self {
        let name = name.into();
        assert!(!name.is_empty());
        self.thread_name = name;
        self
    }

    /// Send lifecycle events from the background queue to a user-provided observer.
    ///
    /// Use this to capture queue overflow, per-flush emission counts, IO/validation
    /// error counts, and idle/length samples from any observability backend, not just
    /// `metrics.rs`. See [`BackgroundQueueObserver`] for the events available.
    ///
    /// # Example
    ///
    /// A closure is an observer, so handling a single event takes no boilerplate:
    ///
    /// ```
    /// # use std::sync::{Arc, atomic::{AtomicU64, Ordering}};
    /// # use metrique_writer::sink::{BackgroundQueueBuilder, BackgroundQueueEvent};
    /// let overflows = Arc::new(AtomicU64::new(0));
    /// let counter = Arc::clone(&overflows);
    /// let _builder = BackgroundQueueBuilder::new().observer(move |_queue: &str, event| {
    ///     if let BackgroundQueueEvent::QueueOverflow { .. } = event {
    ///         counter.fetch_add(1, Ordering::Relaxed);
    ///     }
    /// });
    /// ```
    pub fn observer(mut self, observer: impl BackgroundQueueObserver + 'static) -> Self {
        self.observer = Some(Box::new(observer));
        self
    }

    /// Send metrics to the global recorder. Pass `dyn metrics::Recorder` as a type parameter
    /// to allow it to autodetect the right metrics.rs version.
    ///
    /// See [BACKGROUND_QUEUE_METRICS] for the precise list of emitted metrics, which
    /// are All metrics emitted with the dimension `queue` equal to the
    /// [Self::metric_name] config.
    ///
    /// This function does not assign units to metrics, since there are often race conditions as the
    /// metric recorder can be set after the background queue. You can use [`describe_sink_metrics`]
    /// or [`BACKGROUND_QUEUE_METRICS`] to do that.
    ///
    /// # Example
    ///
    /// To get a metrics.rs recorder, you can use [metrique_metricsrs] to emit
    /// these metrics via a Metrique sink, or of course any other metrics.rs backend.
    ///
    /// For example (assuming you already have a [`metrics::Recorder`] named `recorder`
    /// and an [`EntryIoStream`] named `stream`):
    ///
    /// [`metrics::Recorder`]: https://docs.rs/metrics/latest/metrics/trait.Recorder.html
    /// ```
    /// # #[cfg(feature = "metrics-rs-024")] use metrics_024 as metrics;
    /// # #[cfg(feature = "metrics-rs-025")] use metrics_025 as metrics;
    /// # #[cfg(feature = "metrics-rs-024")] use metrics_util_020 as metrics_util;
    /// # #[cfg(feature = "metrics-rs-025")] use metrics_util_021 as metrics_util;
    /// # use std::sync::{Arc, Mutex};
    /// # use metrique_writer::{AnyEntrySink, Entry, GlobalEntrySink};
    /// # use metrique_writer::sink::{BackgroundQueue, BackgroundQueueBuilder};
    /// # use metrique_writer::sink::{describe_sink_metrics, global_entry_sink};
    /// # use metrique_writer::AttachGlobalEntrySink;
    /// # use metrics_util::debugging::DebugValue;
    /// # let recorder = Arc::new(metrics_util::debugging::DebuggingRecorder::new());
    /// # let recorder_clone = recorder.clone();
    /// # let output: Arc<Mutex<metrique_writer_core::test_stream::TestStream>> = Default::default();
    /// # let stream = Arc::clone(&output);
    ///
    /// global_entry_sink! { ServiceMetrics }
    ///
    /// #[derive(Entry)]
    /// struct MyMetrics {
    ///      value: usize
    /// }
    ///
    /// metrics::set_global_recorder(recorder).unwrap();
    /// describe_sink_metrics::<dyn metrics::Recorder>();
    ///
    /// let _handle = ServiceMetrics::attach(BackgroundQueueBuilder::new()
    ///     .metrics_recorder_global::<dyn metrics::Recorder>()
    ///     .build(stream));
    ///
    /// let metric_base = MyMetrics { value: 0 };
    /// let mut metric = ServiceMetrics::append_on_drop(metric_base);
    /// # drop(metric);
    /// # futures::executor::block_on(ServiceMetrics::sink().flush_async());
    /// # assert_eq!(output.lock().unwrap().values, vec![0]);
    /// # assert!(recorder_clone.snapshotter().snapshot().into_vec().iter().any(|(k, u, d, v)| {
    /// #     k.key().name() == "metrique_metrics_emitted" && *v == DebugValue::Counter(1) &&
    /// #     u.is_some() && d.is_some()
    /// # }))
    /// ```
    ///
    /// # Example using [metrique_metricsrs] and a single queue
    ///
    /// Using [metrique_metricsrs] works to emit the metrics to the same background queue:
    ///
    /// ```
    /// # #[cfg(feature = "metrics-rs-024")] use metrics_024 as metrics;
    /// # #[cfg(feature = "metrics-rs-025")] use metrics_025 as metrics;
    /// # use std::sync::{Arc, Mutex};
    /// # use metrique_writer::{AnyEntrySink, Entry, FormatExt, GlobalEntrySink};
    /// # use metrique_writer::sink::{BackgroundQueue, BackgroundQueueBuilder};
    /// # use metrique_writer::sink::{describe_sink_metrics, global_entry_sink};
    /// # use metrique_writer::AttachGlobalEntrySink;
    /// # use metrique_writer_format_emf::Emf;
    ///
    /// global_entry_sink! { ServiceMetrics }
    ///
    /// #[derive(Entry)]
    /// struct MyMetrics {
    ///      value: usize
    /// }
    /// # #[tokio::main(flavor = "current_thread", start_paused = true)]
    /// # async fn main() {
    /// # let output = metrique_writer_core::test_stream::TestSink::default();
    /// # let stream = Emf::all_validations("MyApp".into(), vec![vec![]])
    /// #       .output_to(output.clone());
    ///
    /// let bg_handle = ServiceMetrics::attach(BackgroundQueueBuilder::new()
    ///     .metrics_recorder_global::<dyn metrics::Recorder>()
    ///     .build(stream));
    ///
    /// // Set up a `metrique_metricsrs` recorder that outputs to `ServiceMetrics`
    /// // This should be done *after* setting up the background queue,
    /// // the use of `metrics_recorder_global` breaks the cycle.
    /// let reporter_handle = metrique_metricsrs::MetricReporter::builder()
    ///     .metrics_rs_version::<dyn metrics::Recorder>()
    ///     .metrics_sink((ServiceMetrics::sink(), ()))
    ///     .build_and_install();
    /// // call `describe_sink_metrics` after it has been set up
    /// describe_sink_metrics::<dyn metrics::Recorder>();
    ///
    /// let metric_base = MyMetrics { value: 0 };
    /// let mut metric = ServiceMetrics::append_on_drop(metric_base);
    /// # drop(metric);
    /// # // the first background queue flush causes metrics to be emitted. The fake time
    /// # // sleep causes them to be reported, the next flush causes the reported metrics
    /// # // to be written. In the real world, this happens in a timely manner.
    /// # ServiceMetrics::sink().flush_async().await;
    /// # tokio::time::sleep(std::time::Duration::from_secs(120)).await;
    /// # ServiceMetrics::sink().flush_async().await;
    /// # let output = output.dump();
    /// # assert!(output.contains("\"Name\":\"metrique_metrics_emitted\",\"Unit\":\"Count\""));
    /// # assert!(output.contains("\"metrique_metrics_emitted\":"));
    /// # }
    /// ```
    ///
    /// [metrique_metricsrs]: https://docs.rs/metrique_metricsrs
    #[cfg(feature = "metrics-rs")]
    #[allow(private_bounds)]
    pub fn metrics_recorder_global<V: GlobalRecorderVersion + ?Sized>(mut self) -> Self {
        self.observer = Some(Box::new(BackgroundQueueMetricsRsObserver(V::recorder())));
        self
    }

    /// Send metrics to a local metrics recorder. Pass `dyn metrics::Recorder` as the first type parameter
    /// to allow it to autodetect the right metrics.rs version.
    ///
    /// See [BACKGROUND_QUEUE_METRICS] for the precise list of emitted metrics, which
    /// are All metrics emitted with the dimension `queue` equal to the
    /// [Self::metric_name] config.
    ///
    /// This function does not assign units to metrics, since there are often race conditions as the
    /// metric recorder can be set after the background queue. You can use [`describe_sink_metrics`]
    /// or [`BACKGROUND_QUEUE_METRICS`] to do that.
    ///
    /// For example (assuming you already have a [`metrics::Recorder`] named `recorder`
    /// and an [`EntryIoStream`] named `stream`).
    ///
    /// To get a recorder, you can find a third-party [`metrics::Recorder`] compatible with your
    /// format, or implement the trait yourself.
    ///
    /// [`metrics::Recorder`]: https://docs.rs/metrics/latest/metrics/trait.Recorder.html
    /// ```
    /// # #[cfg(feature = "metrics-rs-024")] use metrics_024 as metrics;
    /// # #[cfg(feature = "metrics-rs-025")] use metrics_025 as metrics;
    /// # #[cfg(feature = "metrics-rs-024")] use metrics_util_020 as metrics_util;
    /// # #[cfg(feature = "metrics-rs-025")] use metrics_util_021 as metrics_util;
    /// # use std::sync::{Arc, Mutex};
    /// # use metrique_writer::{Entry, GlobalEntrySink};
    /// # use metrique_writer::sink::{BackgroundQueue, BackgroundQueueBuilder};
    /// # use metrique_writer::sink::{describe_sink_metrics, global_entry_sink};
    /// # use metrique_writer::{AnyEntrySink, AttachGlobalEntrySink};
    /// # use metrics_util::debugging::DebugValue;
    /// # let recorder = Arc::new(metrics_util::debugging::DebuggingRecorder::new());
    /// # let recorder_clone = recorder.clone();
    /// # let output: Arc<Mutex<metrique_writer_core::test_stream::TestStream>> = Default::default();
    /// # let stream = Arc::clone(&output);
    ///
    /// global_entry_sink! { ServiceMetrics }
    ///
    /// #[derive(Entry)]
    /// struct MyMetrics {
    ///      value: usize
    /// }
    ///
    /// metrics::with_local_recorder(&recorder, || describe_sink_metrics::<dyn metrics::Recorder>());
    ///
    /// let _handle = ServiceMetrics::attach(BackgroundQueueBuilder::new()
    ///     .metrics_recorder_local::<dyn metrics::Recorder, _>(recorder)
    ///     .build(stream));
    ///
    /// let metric_base = MyMetrics { value: 0 };
    /// let mut metric = ServiceMetrics::append_on_drop(metric_base);
    /// # drop(metric);
    /// # futures::executor::block_on(ServiceMetrics::sink().flush_async());
    /// # assert_eq!(output.lock().unwrap().values, vec![0]);
    /// # assert!(recorder_clone.snapshotter().snapshot().into_vec().iter().any(|(k, u, d, v)| {
    /// #     k.key().name() == "metrique_metrics_emitted" && *v == DebugValue::Counter(1) &&
    /// #     u.is_some() && d.is_some()
    /// # }))
    /// ```
    #[cfg(feature = "metrics-rs")]
    #[allow(private_bounds)]
    pub fn metrics_recorder_local<V: LocalRecorderVersion<R> + ?Sized, R>(
        mut self,
        recorder: R,
    ) -> Self {
        self.observer = Some(Box::new(BackgroundQueueMetricsRsObserver(V::recorder(
            recorder,
        ))));
        self
    }

    /// Dimension used for the tracing span and queue metrics emitted. Defaults to the thread name.
    pub fn metric_name(mut self, name: impl Into<String>) -> Self {
        let name = name.into();
        assert!(!name.is_empty());
        self.metric_name = Some(name);
        self
    }

    /// Sets approximately how frequently the writer is flushed.
    ///
    /// Defaults to every second.
    ///
    /// The writer will always be subject to periodic flushing, even if no data is being written. This prevents entries
    /// from sitting in a file buffer for a long time and potentially being counted against the wrong time period.
    ///
    /// Setting a smaller interval will ensure the output closely tracks the entries already appended, but typically
    /// comes at a higher IO cost.
    ///
    /// The interval can't be greater than a minute, as that is very likely to cause entries to be counted against the
    /// wrong time period.
    pub fn flush_interval(mut self, flush_interval: Duration) -> Self {
        assert!(
            Duration::ZERO < flush_interval && flush_interval < Duration::from_secs(60),
            "flush_interval must be in the range (0, 1 minute), not {flush_interval:?}"
        );
        self.flush_interval = flush_interval;
        self
    }

    /// Sets how long the background thread will try to drain remaining metric entries once starting to shut down.
    ///
    /// Defaults to 30 seconds.
    ///
    /// A longer timeout will give the thread more time to drain entries, which is especially helpful when there is a
    /// a high throughput or a low IO throughput. The downside is this will cause service shutdown to take longer. Some
    /// process managers may kill a service that doesn't quicky shut down after receiving a termination signal.
    pub fn shutdown_timeout(mut self, shutdown_timeout: Duration) -> Self {
        assert!(
            shutdown_timeout > Duration::ZERO,
            "shutdown_timeout must not be zero"
        );
        self.shutdown_timeout = shutdown_timeout;
        self
    }

    /// Build a [`BackgroundQueue`] for writing metric entries of type `T` to the given stream.
    ///
    /// Returns both the queue and a [`BackgroundQueueJoinHandle`] that can be used to cleanly flush all remaining
    /// queue entries during service shutdown.
    ///
    /// This is the right mode for when all of the metric entries for the output stream can be described by a single
    /// type. Note that an enum can be used to allow for multiple kinds of entries even within the single type
    /// restriction! If a more flexible queue is needed, use [`BackgroundQueueBuilder::build_boxed`] instead.
    pub fn build<T: Entry + Send + 'static>(
        self,
        stream: impl EntryIoStream + Send + 'static,
    ) -> (BackgroundQueue<T>, BackgroundQueueJoinHandle) {
        let (inner, handle) = self.do_build(stream);
        (BackgroundQueue(inner), handle)
    }

    /// Build a background [`BoxEntrySink`] for writing metric entries of *any* type that impls [`Entry`].
    ///
    /// This uses dynamic dispatch and will allocate the entries on the heap. If the type of the entries is already
    /// known or can fit inside an enum of cases, prefer [`BackgroundQueueBuilder::build`] instead.
    pub fn build_boxed(
        self,
        stream: impl EntryIoStream + Send + 'static,
    ) -> (BoxEntrySink, BackgroundQueueJoinHandle) {
        let (queue, handle) = self.build(stream);
        (BoxEntrySink::new(queue), handle)
    }

    fn do_build<S: EntryIoStream + Send + 'static, E: Entry + Send + 'static>(
        self,
        stream: S,
    ) -> (Arc<Inner<E>>, BackgroundQueueJoinHandle) {
        let parker = Parker::default();
        let unparker = parker.unparker().clone();
        let (flush_queue_sender, flush_queue_receiver) = mpsc::channel();
        let inner = Arc::new(Inner {
            name: self.metric_name.unwrap_or_else(|| self.thread_name.clone()),
            queue: ArrayQueue::new(self.capacity),
            unparker: unparker.clone(),
            flush_queue_sender,
            observer: self.observer,
        });
        let shutdown_signal = Arc::new(AtomicBool::new(false));

        let receiver = Receiver {
            metrics_emitted: 0,
            metric_validation_errors: 0,
            metric_io_errors: 0,
            stream,
            inner: Arc::clone(&inner),
            flush_interval: self.flush_interval,
            shutdown_timeout: self.shutdown_timeout,
            shutdown_signal: Arc::clone(&shutdown_signal),
            parker,
        };

        let handle = thread::Builder::new()
            .name(self.thread_name)
            .spawn(move || receiver.run(flush_queue_receiver))
            .unwrap();

        (
            inner,
            BackgroundQueueJoinHandle {
                handle: Some(handle),
                shutdown_signal,
                unparker,
            },
        )
    }
}

/// An [`EntrySink`] implementation for entries of type `T`.
///
/// Entries are appended to a shared queue that's drained by a background thread. See [`BackgroundQueueBuilder::build`].
/// Cloning is cheap and still appends to the same shared queue.
///
/// Emits [`tracing`] errors periodically if a [`IoStreamError`] occurs, but doesn't stop writing.
pub struct BackgroundQueue<T>(Arc<Inner<T>>);

impl<T: Entry + Send + 'static> BackgroundQueue<T> {
    /// Create a new background queue using the [`BackgroundQueueBuilder`] defaults.
    pub fn new(stream: impl EntryIoStream + Send + 'static) -> (Self, BackgroundQueueJoinHandle) {
        BackgroundQueueBuilder::new().build(stream)
    }
}
struct FlushSignal {
    // drop the sender to signal that the message has been flushed
    #[allow(unused)]
    channel: tokio::sync::oneshot::Sender<()>,
}

struct Inner<E> {
    name: String,
    // Note we use crossbeam's ArrayQueue rather than std::sync::mpsc because we want ring buffer behavior. That is, the
    // oldest entries should be dropped when the queue is full.
    queue: ArrayQueue<E>,
    // queue for flush wakers. This is not the fast-path so it does not use a ring buffer
    flush_queue_sender: mpsc::Sender<FlushSignal>,
    // The unparker allows appending threads to cheaply wake up the background writing thread
    unparker: Unparker,
    // lifecycle observer
    observer: Option<Box<dyn BackgroundQueueObserver>>,
}

/// Guard handle that, when dropped, will shut down the background queue (making it drop all further entries),
/// then block until all already appended entries are written to the output stream.
///
/// This ensures that all metric entries are written from the buffered background queue during service shutdown.
#[must_use = "dropping this will shut down the background queue, making it drop all entries"]
pub struct BackgroundQueueJoinHandle {
    handle: Option<thread::JoinHandle<()>>,
    shutdown_signal: Arc<AtomicBool>,
    unparker: Unparker,
}

impl<T> Clone for BackgroundQueue<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: Entry + Send + 'static> EntrySink<T> for BackgroundQueue<T> {
    fn append(&self, entry: T) {
        self.0.push(entry)
    }

    fn flush_async(&self) -> FlushWait {
        self.0.flush_async()
    }
}

impl BackgroundQueueJoinHandle {
    /// Drop the handle but also let the background thread keep running until no [`BackgroundQueue`]s exist.
    pub fn forget(mut self) {
        self.handle = None;
    }

    /// Alias for `drop(handle)`. Causes the background thread to try to flush all remaining queued entries and then
    /// stop. Will try to flush for a maximum of 5 minutes before giving up.
    pub fn shut_down(self) {}
}

impl Drop for BackgroundQueueJoinHandle {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            self.shutdown_signal.store(true, Ordering::Relaxed);
            self.unparker.unpark();
            tracing::info!("awaiting background metrics queue shutdown");
            handle.join().unwrap();
            tracing::info!("background metrics queue shut down");
        }
    }
}

impl<E> Inner<E> {
    fn push(&self, entry: E) {
        // force_push causes the oldest entry to be dropped if the queue is full. We want this since the more recent
        // metrics are more valuable when describing the state of the service!
        if self.queue.force_push(entry).is_some() {
            if let Some(observer) = self.observer.as_ref() {
                observer.on_event(&self.name, BackgroundQueueEvent::QueueOverflow);
            }
            rate_limited!(
                Duration::from_secs(1),
                tracing::error!(
                    "background metric queue has fallen behind, metrics will be missing"
                )
            );
        }
        // Note that we're not enormously concerned about the ordering guarantees between the queue push and the unpark
        // signal. That's because the writer thread will at most wait for flush_interval before waking itself up.
        self.unparker.unpark();
    }

    fn flush_async(&self) -> FlushWait {
        let (channel, receiver) = tokio::sync::oneshot::channel();
        self.flush_queue_sender.send(FlushSignal { channel }).ok();
        self.unparker.unpark();
        FlushWait::from_future(async move {
            let _ = receiver.await;
        })
    }
}

// Background thread struct that receives entries from the shared queue.
struct Receiver<S, E> {
    metrics_emitted: u64,
    metric_validation_errors: u64,
    metric_io_errors: u64,
    stream: S,
    inner: Arc<Inner<E>>,
    flush_interval: Duration,
    shutdown_timeout: Duration,
    shutdown_signal: Arc<AtomicBool>,
    // Utility to notice wakeup events when an appender thread has appended something to the queue.
    parker: Parker,
}

// A struct for tracking the waking of flush wakers
//
// Safety invariant:
// S1. If an entry has been pushed into the queue, and a waker has been afterwards pushed
// into the flush_queue, then the entry will have been popped from the queue and flush
// called before the waker will wake.
// S2. [busy-loop freedom] if will_progress_on_drained_queue is true, then calling handle_waiting_wakers
// with DrainResult::Drained will make progress by "counting against" a waker sent to flush_queue_receiver,
// avoiding busy-loops [unless someone is putting entries into flush_queue_receiver infinitely often].
// Liveness invariant:
// L1. If handle_waiting_wakers is called, and then either will_progress_on_drained_queue returns false, or
// handle_waiting_wakers is called sufficiently many (the bound is `queue_capacity`) times [calling with
// DrainResult::HitDeadline and entry_count == 0 doesn't happen in the real world and does not count], then all wakers
// that were sent before the first call to handle_waiting_wakers have been woken.
//
// WakerTracker does not access the queue directly but rather uses queue_capacity to ensure the invariants,
// instead you have these conditions:
// P1. if status == DrainResult::Drained, then the queue has been empty at least once since the last
// call to handle_waiting_wakers.
// P2. `queue_capacity` is the number of entries that once they
// are processed, it's guaranteed that all entries currently in the queue have been
//  processed. We use the queue's capacity, since it is guaranteed that all entries
// currently in the queue have been popped queue after capacity entries have been
// popped (.len() would work here as well, but len of a queue is a non-standard function).

struct WakerTracker {
    waiting_wakers: Vec<FlushSignal>,
    entries_before_wake: usize,
    flush_queue_receiver: mpsc::Receiver<FlushSignal>,
}

impl WakerTracker {
    fn new(flush_queue_receiver: mpsc::Receiver<FlushSignal>) -> Self {
        WakerTracker {
            waiting_wakers: vec![],
            entries_before_wake: 0,
            flush_queue_receiver,
        }
    }

    /// Handle waiting wakers (for flush signalling) for processing (status, count) entries
    ///
    /// If there are wakers that need to be waken, this will flush the stream and wake them up.
    ///
    //
    // The "liveness" goal I am trying to maintain is to ensure that wakers will be woken
    // finishes after a bounded number of pops, and .capacity() is a bounded
    // number of pops.
    fn handle_waiting_wakers(
        &mut self,
        queue_capacity: usize,
        flush_stream: impl FnOnce(),
        status: DrainResult,
        entry_count: usize,
    ) {
        if !self.waiting_wakers.is_empty() {
            self.entries_before_wake = self.entries_before_wake.saturating_sub(entry_count);
            // if all entries in the queue have been flushed, or the queue is empty, wake the wakers.
            if self.entries_before_wake == 0 || status == DrainResult::Drained {
                tracing::debug!("flushing metrics stream");
                flush_stream();
                self.entries_before_wake = 0;
                self.waiting_wakers.clear();
            }
        }
        // We can get to this `if` either if there are no wakers initially, or if the wakers
        // have just been woken up.
        if self.waiting_wakers.is_empty() {
            while let Ok(entry) = self.flush_queue_receiver.try_recv() {
                // move all flush wakers from the receiver to the queue
                self.waiting_wakers.push(entry);
            }

            if !self.waiting_wakers.is_empty() {
                self.entries_before_wake = queue_capacity;
            }
        }
    }

    // If this returns true, then calling handle_waiting_wakers with a drained queue will make progress,
    // so it does not make sense to sleep [also, "will make progress" means that this won't cause
    // a busy wait]
    //
    // this function's result can't change concurrently [i.e. except by calling handle_waiting_wakers]
    fn will_progress_on_drained_queue(&mut self) -> bool {
        !self.waiting_wakers.is_empty()
    }
}

impl<S: EntryIoStream, E: Entry> Receiver<S, E> {
    fn run(mut self, flush_queue_receiver: mpsc::Receiver<FlushSignal>) {
        let span = tracing::span!(tracing::Level::TRACE, "metrics background queue", sink=?self.inner.name);
        let _enter = span.enter();
        let mut waker_tracker = WakerTracker::new(flush_queue_receiver);

        loop {
            let next_flush = Instant::now() + self.flush_interval;
            let loop_start: Instant = Instant::now();
            let mut idle_duration = Duration::ZERO;
            loop {
                let (status, entry_count) = self.drain_until_deadline(next_flush);

                waker_tracker.handle_waiting_wakers(
                    self.inner.queue.capacity(),
                    || self.flush_stream(),
                    status,
                    entry_count,
                );

                match next_loop_action(
                    status,
                    self.shutdown_signal.load(Ordering::Relaxed),
                    waker_tracker.will_progress_on_drained_queue(),
                ) {
                    LoopAction::Flush => break, // hit deadline or shut down; flush stream
                    LoopAction::Continue => {} // waker tracker can still make progress; re-check now
                    LoopAction::Park => {
                        let park_start = Instant::now();
                        self.parker.park_deadline(next_flush);
                        if self.inner.observer.is_some() {
                            idle_duration += park_start.elapsed();
                        }
                    }
                }

                // If we did make it to the next flush deadline, flush, else someone woke us up and we'll continue
                // writing.
                if deadline_reached(Instant::now(), next_flush) {
                    break;
                }
            }

            self.flush_stream();
            if let Some(observer) = &self.inner.observer {
                let queue_len = self.inner.queue.len().try_into().unwrap_or(u32::MAX);
                let total_duration = loop_start.elapsed();
                let idle_percent: u32 = idle_duration
                    .as_micros()
                    .saturating_mul(100)
                    .checked_div(total_duration.as_micros())
                    .unwrap_or(100)
                    .try_into()
                    .unwrap_or(100);
                observer.on_event(
                    &self.inner.name,
                    BackgroundQueueEvent::FlushComplete {
                        idle_percent,
                        queue_len,
                    },
                );
            }
            if self.shutdown_signal.load(Ordering::Relaxed) {
                tracing::info!("caught shutdown signal, shutting down background metrics queue");
                return self.shut_down();
            }
            if Arc::get_mut(&mut self.inner).is_some() {
                tracing::info!("no appenders left, shutting down background metrics queue");
                return self.shut_down();
            }
        }
        // Wakers will wake up when we exit from this function
    }

    fn drain_until_deadline(&mut self, deadline: Instant) -> (DrainResult, usize) {
        // Most write() activites consume < 1us. We don't need to recheck the timeline after every write to still keep
        // a reasonably accurate flush interval. Instead, we'll check the clock every 32 entries if we're still seeing
        // entries remaining in the queue.
        let mut count = 0usize;
        while let Some(entry) = self.inner.queue.pop() {
            self.consume(entry);

            count += 1;
            if count.is_multiple_of(32) && deadline_reached(Instant::now(), deadline) {
                return (DrainResult::HitDeadline, count);
            }
        }

        (DrainResult::Drained, count)
    }

    fn report_validation_error(&mut self, err: ValidationError) {
        if tracing::Dispatch::default().is::<tracing::subscriber::NoSubscriber>() {
            // HACK: it is an unfortunately common mistake where people set up a background
            // queue but no tracing subscriber. This can lead to a problem where the customer
            // sees no output and has no idea why. Put some report in the log stream so that
            // the customer at least sees *something*.
            //
            // Don't print more detailed message to avoid complaints about infoleak risks.
            //
            // intentionally not having "bad characters" here to make it easy for formats to emit
            match self.stream.report_error(
                "metric entry could not be formatted correctly, call tracing_subscriber::fmt::init to see more detailed information"
            ) {
                Ok(()) => self.metrics_emitted += 1,
                Err(IoStreamError::Io(_)) => self.metric_io_errors += 1,
                Err(IoStreamError::Validation(_)) => {}
            }
        } else {
            tracing::error!(?err, "metric entry couldn't be formatted correctly")
        }
    }

    fn consume(&mut self, entry: E) {
        match self.stream.next(&entry) {
            Ok(()) => {
                self.metrics_emitted += 1;
            }
            Err(IoStreamError::Validation(err)) => {
                self.metric_validation_errors += 1;
                rate_limited!(Duration::from_secs(1), self.report_validation_error(err))
            }
            Err(IoStreamError::Io(err)) => {
                self.metric_io_errors += 1;
                rate_limited!(
                    Duration::from_secs(1),
                    tracing::error!(?err, "couldn't append to metric stream")
                )
            }
        }
    }

    fn flush_stream(&mut self) {
        if let Err(err) = self.stream.flush() {
            self.metric_io_errors += 1;
            rate_limited!(
                Duration::from_secs(1),
                tracing::warn!(?err, "couldn't flush metric stream")
            )
        }

        if let Some(observer) = &self.inner.observer {
            // intentionally route through the observer here, so if a new global recorder is
            // installed after the background queue is created, [most] metrics won't be lost
            //
            // this is a bit racy because the first flush can always be lost, but life's life
            observer.on_event(
                &self.inner.name,
                BackgroundQueueEvent::MetricsEmitted {
                    count: std::mem::take(&mut self.metrics_emitted),
                },
            );
            observer.on_event(
                &self.inner.name,
                BackgroundQueueEvent::IoErrors {
                    count: std::mem::take(&mut self.metric_io_errors),
                },
            );
            observer.on_event(
                &self.inner.name,
                BackgroundQueueEvent::ValidationErrors {
                    count: std::mem::take(&mut self.metric_validation_errors),
                },
            );
        }
    }

    fn shut_down(mut self) {
        let deadline = Instant::now() + self.shutdown_timeout;
        let (status, _count) = self.drain_until_deadline(deadline);
        if status == DrainResult::HitDeadline {
            tracing::warn!("unable to drain metrics queue while shutting down");
        }
        self.flush_stream();
        drop(self.stream); // Close the file before we report we're done!
        tracing::info!("background metric log writing has shut down");
    }
}

/// Does describe_metrics for this global recorder, which makes your units visible.
/// Call it with a recorder type, to allow it to autodetect your metrics.rs version
///
/// This function should be called once per metric recorder, since some metric
/// recorders are not idempotent in describe. The recorders in [metrique_metricsrs] are
/// however idempotent with describes, so when using that feel free to call this function
/// multiple times.
///
/// [metrique_metricsrs]: https://docs.rs/metrique_metricsrs
///
#[cfg_attr(feature = "metrics-rs", doc = "```no_run")]
#[cfg_attr(not(feature = "metrics-rs"), doc = "```ignore")]
/// # #[cfg(feature = "metrics-rs-024")] use metrics_024 as metrics;
/// # #[cfg(feature = "metrics-rs-025")] use metrics_025 as metrics;
/// metrique_writer::sink::describe_sink_metrics::<dyn metrics::Recorder>();
/// ```
#[allow(private_bounds)]
pub fn describe_sink_metrics<V: GlobalRecorderVersion + ?Sized>() {
    V::describe(BACKGROUND_QUEUE_METRICS);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DrainResult {
    Drained,     // no entries left in the queue
    HitDeadline, // some entries left, but we're now past the deadline
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoopAction {
    /// Break out of the inner loop to flush the stream.
    Flush,
    /// Park until the next flush deadline (or an unpark), then re-check.
    Park,
    /// Skip parking -- the waker tracker can still make progress -- and re-check immediately.
    Continue,
}

/// Pure decision logic for `Receiver::run`'s inner loop,
/// kept separate from the loop itself for testing purposes.
fn next_loop_action(
    status: DrainResult,
    shutdown_requested: bool,
    can_progress_on_drained_queue: bool,
) -> LoopAction {
    if status == DrainResult::HitDeadline || shutdown_requested {
        LoopAction::Flush
    } else if can_progress_on_drained_queue {
        LoopAction::Continue
    } else {
        LoopAction::Park
    }
}

#[cfg(test)]
#[allow(deprecated)]
mod tests {
    #[cfg(not(all(shuttle, feature = "_shuttle")))]
    use std::sync::Barrier;
    use std::{
        future::Future,
        pin::Pin,
        sync::Mutex,
        task::{Poll, Wake},
    };

    use crate::{EntrySink, ValidationError};
    use metrique_writer_core::test_stream::{TestEntry, TestStream};

    use super::*;
    #[cfg(feature = "metrics-rs")]
    use crate::metrics_rs::{self as metrics, util as metrics_util};

    #[cfg(not(all(shuttle, feature = "_shuttle")))]
    #[test]
    fn waker_tracker_wakes_within_capacity_on_mid_drain_hit_deadline() {
        let (tx, rx) = std::sync::mpsc::channel::<FlushSignal>();
        let (flush_tx, mut flush_rx) = tokio::sync::oneshot::channel::<()>();
        tx.send(FlushSignal { channel: flush_tx }).unwrap();

        let mut tracker = WakerTracker::new(rx);
        let flushed = std::cell::Cell::new(0u32);
        let capacity = 10usize;
        let mark_flushed = || flushed.set(flushed.get() + 1);

        // First call: `waiting_wakers` starts empty, so this call only
        // *discovers* the waker (via the second `if` block) and sets
        // entries_before_wake = capacity; this call's own entry_count isn't
        // subtracted against it (that only starts from the next call).
        tracker.handle_waiting_wakers(capacity, mark_flushed, DrainResult::HitDeadline, 4);
        assert_eq!(flushed.get(), 0, "not enough entries processed yet to wake");

        // Second call: entries_before_wake = 10 - 4 = 6.
        tracker.handle_waiting_wakers(capacity, mark_flushed, DrainResult::HitDeadline, 4);
        assert_eq!(flushed.get(), 0, "still under capacity");

        // Third call: entries_before_wake = 6 - 4 = 2, still not 0.
        tracker.handle_waiting_wakers(capacity, mark_flushed, DrainResult::HitDeadline, 4);
        assert_eq!(flushed.get(), 0, "still under capacity");

        // Fourth call: 2.saturating_sub(4) = 0 -- must wake now, even though
        // status is HitDeadline (not Drained) on every single call here.
        tracker.handle_waiting_wakers(capacity, mark_flushed, DrainResult::HitDeadline, 4);
        assert_eq!(
            flushed.get(),
            1,
            "must wake within `capacity` entries processed, even under continuous HitDeadline"
        );
        assert!(
            flush_rx.try_recv().is_err(),
            "the waker's oneshot sender must have been dropped (woken)"
        );
    }

    /// Exhaustive table over every combination of `next_loop_action`'s three inputs.
    #[test]
    fn next_loop_action_table() {
        for shutdown_requested in [false, true] {
            for can_progress in [false, true] {
                assert_eq!(
                    next_loop_action(DrainResult::HitDeadline, shutdown_requested, can_progress),
                    LoopAction::Flush,
                    "HitDeadline must always flush, regardless of shutdown_requested={shutdown_requested} \
                     or can_progress_on_drained_queue={can_progress}"
                );
            }
        }

        assert_eq!(
            next_loop_action(DrainResult::Drained, true, false),
            LoopAction::Flush,
            "shutdown requested must flush even with nothing left to drain"
        );
        assert_eq!(
            next_loop_action(DrainResult::Drained, true, true),
            LoopAction::Flush,
            "shutdown requested must flush even if the waker tracker could still progress"
        );
        assert_eq!(
            next_loop_action(DrainResult::Drained, false, true),
            LoopAction::Continue,
            "no deadline, no shutdown, waker tracker can progress -- re-check immediately"
        );
        assert_eq!(
            next_loop_action(DrainResult::Drained, false, false),
            LoopAction::Park,
            "no deadline, no shutdown, nothing to make progress on -- park"
        );
    }

    // unfortunately, this needs to be a macro because we can't write a fn
    // generic over both BackgroundQueue and the boxed BackgroundQueue
    macro_rules! test_all_queues {
        (|$builder:ident| $with_builder:expr, |$output:ident, $queue:ident, $handle:ident| $test:expr) => {
            let $builder = BackgroundQueueBuilder::new().flush_interval(Duration::from_micros(1));
            let builder = $with_builder;
            let $output: Arc<Mutex<TestStream>> = Default::default();
            let ($queue, $handle) = builder.build(Arc::clone(&$output));
            $test;

            let $builder = BackgroundQueueBuilder::new().flush_interval(Duration::from_micros(1));
            let builder = $with_builder;
            let $output: Arc<Mutex<TestStream>> = Default::default();
            let ($queue, $handle) = builder.build_boxed(Arc::clone(&$output));
            $test;
        };
    }

    #[test]
    fn writes_all_entries_in_fifo_for_single_thread() {
        test_all_queues! {
            |builder| builder.capacity(1_000),
            |output, queue, handle| {
                for i in 0..1_000 {
                    queue.append(TestEntry(i));
                }
                handle.shut_down();
                assert_eq!(output.lock().unwrap().values, (0..1_000).collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn drops_older_entries_when_full() {
        test_all_queues! {
            |builder| builder.capacity(10),
            |output, queue, handle| {
                // hold lock so writer can't make progress
                {
                    let _locked = output.lock().unwrap();
                    for i in 0..20 {
                        queue.append(TestEntry(i));
                    }
                }
                // lock released, should drain now
                handle.shut_down();

                // note we can't directly check output == 10..20 because the background queue can pick up one entry in
                // the range 0..10 before getting blocked on the mutex. It must contain all of 10..20, though.
                let output = output.lock().unwrap();
                assert!((10..=11).contains(&output.values.len()));
                assert!((10..20).all(|i| output.values.contains(&i)));
            }
        }
    }

    #[test]
    fn writes_all_entries_from_multiple_threads() {
        test_all_queues! {
            |builder| builder.capacity(1_000),
            |output, queue, handle| {
                std::thread::scope(|scope| {
                    for t in 0..100 {
                        let queue = queue.clone();
                        scope.spawn(move || {
                            for i in 0..10 {
                                queue.append(TestEntry(t*10 + i));
                            }
                        });
                    }
                });
                handle.shut_down();
                let values = &mut output.lock().unwrap().values;
                values.sort();
                assert_eq!(*values, (0..1_000).collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn allows_stream_errors() {
        test_all_queues! {
            |builder| builder.capacity(1_000),
            |output, queue, handle| {
                output.lock().unwrap().error = Some(IoStreamError::Validation(ValidationError::invalid("some problem")));
                for i in 0..1_000 {
                    queue.append(TestEntry(i));
                }
                handle.shut_down();
                let output = output.lock().unwrap();
                assert_eq!(output.values, (0..1_000).collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn shut_down_stops_new_entries_from_being_appended() {
        test_all_queues! {
            |builder| builder.capacity(1_000),
            |output, queue, handle| {
                for i in 0..500 {
                    queue.append(TestEntry(i));
                }
                handle.shut_down();
                for i in 500..1_000 {
                    queue.append(TestEntry(i));
                }

                let output = output.lock().unwrap();
                assert_eq!(output.values, (0..500).collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn forget_doesnt_stop_new_entries_from_being_appended() {
        test_all_queues! {
            |builder| builder.capacity(1_000),
            |output, queue, handle| {
                for i in 0..500 {
                    queue.append(TestEntry(i));
                }
                handle.forget();
                for i in 500..1_000 {
                    queue.append(TestEntry(i));
                }

                // may now need to wait for a while since we don't have the shut_down() sync point
                let start = Instant::now();
                loop {
                    if output.lock().unwrap().values == (0..1_000).collect::<Vec<_>>() {
                        break;
                    }
                    std::thread::sleep(Duration::from_micros(1));

                    if start.elapsed() > Duration::from_secs(60) {
                        panic!("didn't finish writing");
                    }
                }
            }
        }
    }

    #[cfg(not(all(shuttle, feature = "_shuttle")))]
    #[test]
    fn auto_shutdown_when_no_appenders_left() {
        test_all_queues! {
            |builder| builder.capacity(100).flush_interval(Duration::from_millis(5)),
            |_output, queue, handle| {
                queue.append(TestEntry(0));
                drop(queue);

                let start = Instant::now();
                let auto_shut_down = loop {
                    if handle.handle.as_ref().unwrap().is_finished() {
                        break true;
                    }
                    if start.elapsed() > Duration::from_secs(3) {
                        break false;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                };

                // Clean up regardless of the outcome above, so this test never
                // leaks the background thread past its own lifetime.
                handle.shut_down();

                assert!(
                    auto_shut_down,
                    "background thread never auto-shut-down after all queues were dropped"
                );
            }
        }
    }

    #[cfg(not(all(shuttle, feature = "_shuttle")))]
    #[test]
    fn holding_a_queue_clone_blocks_auto_shutdown() {
        test_all_queues! {
            |builder| builder.capacity(100).flush_interval(Duration::from_millis(5)),
            |_output, queue, handle| {
                queue.append(TestEntry(0));
                let kept_alive = queue.clone();
                drop(queue);

                // give the background thread several flush cycles' worth of time to (incorrectly) shut down
                std::thread::sleep(Duration::from_millis(200));
                assert!(
                    !handle.handle.as_ref().unwrap().is_finished(),
                    "background thread exited even though a BackgroundQueue clone is still held"
                );

                drop(kept_alive);
                handle.shut_down();
            }
        }
    }

    #[cfg(not(all(shuttle, feature = "_shuttle")))]
    #[test]
    fn concurrent_clone_and_drop_do_not_race_auto_shutdown() {
        test_all_queues! {
            |builder| builder.capacity(100).flush_interval(Duration::from_millis(2)),
            |_output, queue, handle| {
                const ITERATIONS: usize = 200;
                const THREADS: usize = 8;

                queue.append(TestEntry(0));

                for i in 0..ITERATIONS {
                    // held by this thread for the whole iteration: guarantees the queue
                    // must NOT auto-shut-down at any point during the race below
                    let keep_alive = queue.clone();
                    let barrier = Arc::new(Barrier::new(THREADS + 1));

                    std::thread::scope(|scope| {
                        for _ in 0..THREADS {
                            let queue = queue.clone();
                            let barrier = Arc::clone(&barrier);
                            scope.spawn(move || {
                                barrier.wait();
                                for _ in 0..50 {
                                    drop(queue.clone());
                                }
                            });
                        }
                        barrier.wait();
                    });

                    assert!(
                        !handle.handle.as_ref().unwrap().is_finished(),
                        "background thread auto-shut-down while a clone was still held (iteration {i})"
                    );
                    drop(keep_alive);
                }

                // now really drop the last clone and confirm the thread eventually exits
                drop(queue);
                let start = Instant::now();
                loop {
                    if handle.handle.as_ref().unwrap().is_finished() {
                        break;
                    }
                    assert!(
                        start.elapsed() < Duration::from_secs(3),
                        "background thread never auto-shut-down after all queues were dropped"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                handle.shut_down();
            }
        }
    }

    #[test]
    fn flushes_periodically_even_when_not_writing() {
        test_all_queues! {
            |builder| builder.capacity(100),
            |output, queue, _handle| {
                // flushes after some data written
                queue.append(TestEntry(0));
                let flushes = output.lock().unwrap().flushes;
                let start = Instant::now();
                loop {
                    if output.lock().unwrap().flushes > flushes {
                        break;
                    }
                    std::thread::sleep(Duration::from_micros(1));

                    if start.elapsed() > Duration::from_secs(60) {
                        panic!("never flushed");
                    }
                }

                // flushes even when nothing written recently
                let flushes = output.lock().unwrap().flushes;
                let start = Instant::now();
                loop {
                    if output.lock().unwrap().flushes > flushes {
                        break;
                    }
                    std::thread::sleep(Duration::from_micros(1));

                    if start.elapsed() > Duration::from_secs(60) {
                        panic!("never flushed");
                    }
                }
            }
        }
    }

    #[test]
    fn flushes_periodically_when_writing() {
        test_all_queues! {
            |builder| builder.capacity(100),
            |output, queue, _handle| {
                let start = Instant::now();
                // flushes after some data written
                let _fuel_guard = output.lock().unwrap().set_up_fuel(0);

                loop {
                    queue.append(TestEntry(0));
                    queue.append(TestEntry(1));
                    output.lock().unwrap().fuel.as_ref().unwrap().fetch_add(1, Ordering::SeqCst);

                    if output.lock().unwrap().flushes > 10 {
                        break;
                    }
                    std::thread::sleep(Duration::from_micros(1));

                    if start.elapsed() > Duration::from_secs(60) {
                        panic!("only flushed {} times", output.lock().unwrap().flushes);
                    }
                }
            }
        }
    }

    // Implement a simple waker to avoid taking a dependency on tokio rt
    #[derive(Default)]
    struct SimpleWaker(AtomicBool);

    impl SimpleWaker {
        fn is_awake(&self) -> bool {
            self.0.swap(false, Ordering::SeqCst)
        }
    }

    impl Wake for SimpleWaker {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn flush_simple() {
        // this test also tests the metric recorder, since I'll rather not duplicate it
        #[cfg(feature = "metrics-rs")]
        let mut recorder = None;
        test_all_queues! {
            |builder| (|builder: BackgroundQueueBuilder| {
                #[allow(unused_mut)]
                let mut builder = builder.capacity(10);
                #[cfg(feature = "metrics-rs")]
                {
                    recorder = Some(Arc::new(metrics_util::debugging::DebuggingRecorder::new()));
                    metrics::with_local_recorder(recorder.as_ref().unwrap(), || describe_sink_metrics::<dyn metrics::Recorder>());
                    builder = builder.metrics_recorder_local::<dyn metrics::Recorder, _>(recorder.clone().unwrap()).metric_name("my_queue");
                }
                builder
            })(builder),
            |output, queue, handle| {
                // flushes after some data written
                let _fuel_guard = output.lock().unwrap().set_up_fuel(0);
                queue.append(TestEntry(1));
                queue.append(TestEntry(2));
                queue.append(TestEntry(10));
                // no values can be flushed since no fuel was provided
                assert_eq!(output.lock().unwrap().values_flushed, 0);
                let mut flush = EntrySink::<TestEntry>::flush_async(&queue);
                let waker = Arc::new(SimpleWaker::default());
                let waker2 = waker.clone().into();
                let mut cx = std::task::Context::from_waker(&waker2);
                waker.wake_by_ref();
                let start = Instant::now();
                loop {
                    std::thread::sleep(Duration::from_micros(1));
                    output.lock().unwrap().fuel.as_ref().unwrap().fetch_add(1, Ordering::SeqCst);

                    if start.elapsed() > Duration::from_secs(60) {
                        panic!("never flushed");
                    }

                    if waker.is_awake() {
                        if let Poll::Ready(()) = Pin::new(&mut flush).poll(&mut cx) {
                            break
                        }
                    }
                }
                assert!(output.lock().unwrap().flushes > 0);
                assert!(output.lock().unwrap().values_flushed > 0);
                assert_eq!(output.lock().unwrap().values, vec![1u64, 2, 10]);
                handle.shut_down();
                #[cfg(feature = "metrics-rs")]
                {
                    use metrics_util::MetricKind::*;
                    use metrics_util::debugging::DebugValue;
                    use metrics::Unit;
                    let snapshot = recorder.as_ref().unwrap().snapshotter().snapshot().into_hashmap();
                    let key = |kind, name: &'static str| {
                        metrics_util::CompositeKey::new(kind, metrics::Key::from_static_parts(name, const { &[metrics::Label::from_static_parts("sink", "my_queue")] }))
                    };
                    assert_eq!(
                        snapshot[&key(Counter, "metrique_metrics_emitted")],
                        (Some(Unit::Count), Some(metrics::SharedString::from("Number of metrics emitted from this queue")), DebugValue::Counter(3)),
                    );
                    assert_eq!(
                        snapshot[&key(Counter, "metrique_io_errors")],
                        (Some(Unit::Count), Some(metrics::SharedString::from("Number of IO errors when emitting from this queue")), DebugValue::Counter(0)),
                    );
                    assert_eq!(
                        snapshot[&key(Counter, "metrique_validation_errors")],
                        (Some(Unit::Count), Some(metrics::SharedString::from("Number of metric validation errors when emitting from this queue")), DebugValue::Counter(0)),
                    );
                    assert!(!snapshot.contains_key(&key(Counter, "metrique_queue_overflows")));
                    let (idle_percent_unit, idle_percent_desc, idle_percent_hist) = &snapshot[&key(Histogram, "metrique_idle_percent")];
                    assert_eq!(*idle_percent_unit, Some(Unit::Percent));
                    assert!(idle_percent_desc.is_some());
                    match idle_percent_hist {
                        DebugValue::Histogram(hist) => {
                            assert!(hist.len() > 0);
                            assert!(hist.iter().all(|v| v.0 >= 0.0 && v.0 <= 100.0));
                        }
                        bad => panic!("bad value {:?}", bad),
                    }

                    let (queue_length_unit, queue_length_desc, queue_length_hist) = &snapshot[&key(Histogram, "metrique_queue_len")];
                    assert_eq!(*queue_length_unit, Some(Unit::Count));
                    assert!(queue_length_desc.is_some());
                    match queue_length_hist {
                        DebugValue::Histogram(hist) => {
                            assert!(hist.len() > 0);
                            assert!(hist.iter().all(|v| v.0 >= 0.0));
                        }
                        bad => panic!("bad value {:?}", bad),
                    }
                }
            }
        }
    }

    #[test]
    fn flush_never_empty() {
        #[cfg(feature = "metrics-rs")]
        let mut recorder = None;
        const QUEUE_SIZE: usize = 100;
        test_all_queues! {
            |builder| (|builder: BackgroundQueueBuilder| {
                #[allow(unused_mut)]
                let mut builder = builder.capacity(QUEUE_SIZE);
                #[cfg(feature = "metrics-rs")]
                {
                    recorder = Some(Arc::new(metrics_util::debugging::DebuggingRecorder::new()));
                    builder = builder.metrics_recorder_local::<dyn metrics::Recorder, _>(recorder.clone().unwrap()).metric_name("my_queue");
                }
                builder
            })(builder),
            |output, queue, handle| {
                // flushes after some data written
                let fuel_guard = output.lock().unwrap().set_up_fuel(0);
                queue.append(TestEntry(1));
                queue.append(TestEntry(2));
                queue.append(TestEntry(3));
                queue.append(TestEntry(4));
                queue.append(TestEntry(5));
                // no values can be flushed since no fuel was provided
                assert_eq!(output.lock().unwrap().values_flushed, 0);
                let mut flush = EntrySink::<TestEntry>::flush_async(&queue);
                let waker = Arc::new(SimpleWaker::default());
                let waker2 = waker.clone().into();
                let mut cx = std::task::Context::from_waker(&waker2);
                waker.wake_by_ref();
                let start = Instant::now();
                let mut i = 0;
                let mut other_flush = None;
                let check_metrics = || {
                    #[cfg(feature = "metrics-rs")]
                    {
                        use metrics_util::MetricKind::Histogram;
                        // in theory the queue reaches the size of QUEUE_SIZE in all cases, but I am a little bit afraid
                        // of race conditions that make it not monitorined at its largest causing flakiness.
                        let mut have_queue_size_at_least_half = false;
                        let snapshot = recorder.as_ref().unwrap().snapshotter().snapshot().into_hashmap();
                        let key = |kind, name: &'static str| {
                            metrics_util::CompositeKey::new(kind, metrics::Key::from_static_parts(name, const { &[metrics::Label::from_static_parts("sink", "my_queue")] }))
                        };
                        // [avoid flakiness due to missing metrics because of tests]
                        let (_, _, metrics_util::debugging::DebugValue::Histogram(queue_len)) = &snapshot[&key(Histogram, "metrique_queue_len")] else {
                            panic!("bad queue len")
                        };
                        if queue_len.iter().any(|q| q.0 > ((QUEUE_SIZE as f64) / 2.0)) {
                            have_queue_size_at_least_half = true;
                        }
                        for entry in queue_len {
                            if !(entry.0 <= QUEUE_SIZE as f64) {
                                panic!("queue len contains over-long entry {entry}");
                            }
                        }
                        // entries will be lost, since this test overfills the queue
                        let (_unit, _descr, lost_count) = &snapshot[&key(metrics_util::MetricKind::Counter, "metrique_queue_overflows")];
                        match lost_count {
                            metrics_util::debugging::DebugValue::Counter(c) if *c > 0 => {},
                            _ => panic!("bad lost count {lost_count:?}"),
                        };
                        have_queue_size_at_least_half
                    }
                    #[cfg(not(feature = "metrics-rs"))]
                    true
                };
                loop {
                    std::thread::sleep(Duration::from_micros(100));

                    // add more entries than fuel to ensure the queue never empties, but flush
                    // must finish.
                    //
                    // but, don't put more than 10 entries in the queue unless the initial
                    // inputs have been written to avoid overflowing the queue.
                    if i < 10 || output.lock().unwrap().values.len() >= 5 {
                        output.lock().unwrap().fuel.as_ref().unwrap().fetch_add(1, Ordering::SeqCst);
                        queue.append(TestEntry(6));
                        queue.append(TestEntry(7));
                        i += 1;
                        if i == 2 {
                            other_flush = Some(EntrySink::<TestEntry>::flush_async(&queue));
                        }
                    }

                    if start.elapsed() > Duration::from_secs(60) {
                        panic!("never flushed");
                    }

                    if waker.is_awake() {
                        if let Poll::Ready(()) = Pin::new(&mut flush).poll(&mut cx) {
                            break
                        }
                    }
                }
                assert!(output.lock().unwrap().flushes > 0);
                assert!(output.lock().unwrap().values_flushed > 0);
                assert_eq!(&output.lock().unwrap().values[..5], [1u64, 2, 3, 4, 5]);

                let mut other_flush = other_flush.unwrap();
                waker.wake_by_ref();
                loop {
                    std::thread::sleep(Duration::from_micros(100));

                    // add more entries than fuel to ensure the queue never empties, but flush
                    // must finish.
                    output.lock().unwrap().fuel.as_ref().unwrap().fetch_add(1, Ordering::SeqCst);
                    queue.append(TestEntry(4));
                    queue.append(TestEntry(5));

                    if start.elapsed() > Duration::from_secs(60) {
                        panic!("never flushed");
                    }

                    if waker.is_awake() {
                        if let Poll::Ready(()) = Pin::new(&mut other_flush).poll(&mut cx) {
                            break
                        }
                    }
                }

                if !check_metrics() {
                    panic!("queue was never full somehow");
                }

                // add fuel to enable orderly shutdown
                drop(fuel_guard);
                handle.shut_down();
            }
        }
    }

    #[test]
    fn flush_without_waiting() {
        test_all_queues! {
            // weird closure to get the macro to work
            |builder| (|builder: BackgroundQueueBuilder| {
                let mut builder = builder.capacity(10);
                builder.flush_interval = Duration::from_secs(100_000);
                builder
            })(builder),
            |output, queue, handle| {
                queue.append(TestEntry(1));
                // this sleep makes the flush run while the background queue is parked, which is the race this test targets.
                // since the goal is to trigger a race rather than to avoid triggering it, I'm fine with a sleep.
                std::thread::sleep(std::time::Duration::from_millis(10));
                let mut flush = EntrySink::<TestEntry>::flush_async(&queue);
                let waker = Arc::new(SimpleWaker::default());
                let waker2 = waker.clone().into();
                let mut cx = std::task::Context::from_waker(&waker2);
                waker.wake_by_ref();
                let start = Instant::now();
                loop {
                    std::thread::sleep(Duration::from_micros(1));

                    if start.elapsed() > Duration::from_secs(60) {
                        panic!("never flushed");
                    }

                    if waker.is_awake() {
                        if let Poll::Ready(()) = Pin::new(&mut flush).poll(&mut cx) {
                            break
                        }
                    }
                }
                assert!(output.lock().unwrap().flushes > 0);
                assert_eq!(output.lock().unwrap().values, vec![1u64]);

                handle.shut_down();
            }
        }
    }

    #[derive(Default)]
    struct RecordedEvents {
        overflows: u64,
        emitted: u64,
        io_errors: u64,
        validation_errors: u64,
        flush_completes: u64,
        last_queue: Option<String>,
    }

    #[derive(Default, Clone)]
    struct TestObserver(Arc<Mutex<RecordedEvents>>);

    impl BackgroundQueueObserver for TestObserver {
        fn on_event(&self, queue: &str, event: BackgroundQueueEvent) {
            let mut e = self.0.lock().unwrap();
            match event {
                BackgroundQueueEvent::QueueOverflow => {
                    e.overflows += 1;
                    e.last_queue = Some(queue.to_owned());
                }
                BackgroundQueueEvent::MetricsEmitted { count } => {
                    e.emitted += count;
                    e.last_queue = Some(queue.to_owned());
                }
                BackgroundQueueEvent::IoErrors { count } => e.io_errors += count,
                BackgroundQueueEvent::ValidationErrors { count } => e.validation_errors += count,
                BackgroundQueueEvent::FlushComplete { .. } => e.flush_completes += 1,
            }
        }
    }

    #[test]
    fn custom_observer_receives_events() {
        let events = TestObserver::default();
        let (queue, handle) = BackgroundQueueBuilder::new()
            .capacity(1_000)
            .metric_name("my_queue")
            .observer(events.clone())
            .build::<TestEntry>(Arc::new(Mutex::new(TestStream::default())));
        for i in 0..5 {
            queue.append(TestEntry(i));
        }
        handle.shut_down();

        let recorded = events.0.lock().unwrap();
        assert_eq!(recorded.emitted, 5);
        assert_eq!(recorded.io_errors, 0);
        assert_eq!(recorded.validation_errors, 0);
        assert_eq!(recorded.overflows, 0);
        assert!(recorded.flush_completes > 0);
        assert_eq!(recorded.last_queue.as_deref(), Some("my_queue"));
    }

    #[test]
    fn custom_observer_records_overflows() {
        let events = TestObserver::default();
        let output: Arc<Mutex<TestStream>> = Default::default();
        let (queue, handle) = BackgroundQueueBuilder::new()
            .capacity(4)
            .metric_name("my_queue")
            .observer(events.clone())
            .build::<TestEntry>(Arc::clone(&output));
        {
            // hold the output lock so the writer can't drain
            let _locked = output.lock().unwrap();
            for i in 0..20 {
                queue.append(TestEntry(i));
            }
        }
        handle.shut_down();

        assert!(events.0.lock().unwrap().overflows > 0);
    }
}

// Shuttle interleaving tests for the background queue. `mod tests` above
// covers push/pop/flush/overflow with real threads, but only samples a
// handful of interleavings -- it can't prove the `WakerTracker`
// liveness/safety invariants hold under *every* schedule the way Shuttle can.
//
// Separate module, not an extension of `mod tests`, because Shuttle doesn't
// model wall-clock time and can't usefully explore the real-time behavior
// those tests exercise (periodic flush, `forget()` without a sync point).
//
// The long `flush_interval` used below keeps the *real* periodic-flush
// deadline from tripping during a fast in-process iteration, but
// `deadline_reached` (see `shuttle_primitives`) also ORs in a random
// chance regardless of real elapsed time, so a mid-drain `HitDeadline` is
// still reachable here.
#[cfg(all(test, shuttle, feature = "_shuttle"))]
mod shuttle_tests {
    use std::sync::{Arc, Mutex};

    use metrique_writer_core::test_stream::{TestEntry, TestStream};

    use crate::EntrySink;

    use super::{BackgroundQueueBuilder, BackgroundQueueEvent, BackgroundQueueObserver, Duration};
    use metrique_writer_core::shuttle_test;

    /// The longest interval the builder allows (see `flush_interval`'s
    /// `assert!`), and far longer than any of these tests can possibly run.
    /// The real periodic-flush deadline (`Instant`-based, see
    /// `Receiver::run`) should therefore never fire during a single, fast,
    /// in-process shuttle iteration. `Parker::park_deadline` in
    /// `shuttle_primitives` degrades to an unbounded park under shuttle
    /// (shuttle doesn't model time), so this keeps these tests focused on
    /// push/pop/wake correctness, not real-time flush cadence -- that's
    /// already covered by `mod tests` above.
    fn flush_interval() -> Duration {
        Duration::from_secs(59)
    }

    // `futures::executor::block_on`'s real thread park/unpark on wake
    // is invisible to shuttle and can deadlock the exploration. Shuttle's own
    // `block_on` polls and yields to its scheduler on `Pending` instead of
    // really blocking, using shuttle's own waker under the hood.
    use shuttle::future::block_on;

    shuttle_test! {
        num_iters = 2_000, depth = 3;
        /// Round-trip / no-loss: entries pushed concurrently from several threads
        /// are all eventually observed by the stream, for every interleaving
        /// shuttle explores (capacity is far above what's pushed, so eviction
        /// never enters into it -- that's covered separately below).
        fn round_trip_no_loss() {
            const THREADS: u64 = 3;
            const PER_THREAD: u64 = 3;

            let output: Arc<Mutex<TestStream>> = Default::default();
            let (queue, handle) = BackgroundQueueBuilder::new()
                .capacity(1_000)
                .flush_interval(flush_interval())
                .build(Arc::clone(&output));

            let threads: Vec<_> = (0..THREADS)
                .map(|t| {
                    let queue = queue.clone();
                    shuttle::thread::spawn(move || {
                        for i in 0..PER_THREAD {
                            queue.append(TestEntry(t * PER_THREAD + i));
                        }
                    })
                })
                .collect();
            for t in threads {
                t.join().unwrap();
            }

            // Shuts down and blocks until the background thread has fully
            // drained the queue and joined -- so reading `output` afterwards
            // races with nothing.
            handle.shut_down();

            let mut values = output.lock().unwrap().values.clone();
            values.sort();
            assert_eq!(values, (0..(THREADS * PER_THREAD)).collect::<Vec<_>>());
        }
    }

    shuttle_test! {
        num_iters = 2_000, depth = 3;
        /// `WakerTracker` liveness (L1) + safety (S1): a `flush_async()` call
        /// always eventually resolves (L1), and by the time it does, every entry
        /// pushed on this thread *before* the call must already be visible in
        /// the stream (S1) -- the tracker must never wake a waiter before
        /// draining the pushes that preceded it. An unrelated second thread
        /// pushes concurrently and unjoined, to give the scheduler more
        /// interleavings between the two producers and the flush waker.
        fn flush_waits_for_prior_pushes() {
            let output: Arc<Mutex<TestStream>> = Default::default();
            let (queue, handle) = BackgroundQueueBuilder::new()
                .capacity(1_000)
                .flush_interval(flush_interval())
                .build(Arc::clone(&output));

            let other = {
                let queue = queue.clone();
                shuttle::thread::spawn(move || {
                    for i in 100..103 {
                        queue.append(TestEntry(i));
                    }
                })
            };

            for i in 0..3 {
                queue.append(TestEntry(i));
            }
            block_on(EntrySink::<TestEntry>::flush_async(&queue));

            let values = output.lock().unwrap().values.clone();
            for i in 0..3 {
                assert!(
                    values.contains(&i),
                    "flush_async() resolved without observing entry {i} pushed before it"
                );
            }

            other.join().unwrap();
            handle.shut_down();
        }
    }

    shuttle_test! {
        num_iters = 2_000, depth = 3;
        /// `flush_async()` must still observe every entry pushed
        /// on the same thread before it, even if the receiver hits its
        /// deadline mid-drain along the way.
        fn flush_waits_for_prior_pushes_even_across_hit_deadline() {
            const PER_THREAD: u64 = 20;

            let output: Arc<Mutex<TestStream>> = Default::default();
            let (queue, handle) = BackgroundQueueBuilder::new()
                .capacity(1_000)
                .flush_interval(flush_interval())
                .build(Arc::clone(&output));

            let other = {
                let queue = queue.clone();
                shuttle::thread::spawn(move || {
                    for i in 0..PER_THREAD {
                        queue.append(TestEntry(i));
                    }
                })
            };

            for i in PER_THREAD..(PER_THREAD * 2) {
                queue.append(TestEntry(i));
            }
            block_on(EntrySink::<TestEntry>::flush_async(&queue));

            let values = output.lock().unwrap().values.clone();
            for i in PER_THREAD..(PER_THREAD * 2) {
                assert!(
                    values.contains(&i),
                    "flush_async() resolved without observing entry {i} pushed before it, \
                     even though the receiver may have hit its deadline mid-drain"
                );
            }

            other.join().unwrap();
            handle.shut_down();
        }
    }

    shuttle_test! {
        num_iters = 2_000, depth = 3;
        /// Overflow accounting: every pushed entry has exactly one fate --
        /// either it's evicted by a later `force_push` before the receiver
        /// pops it (counted as a `QueueOverflow` event), or it's popped and
        /// observed by the stream. That conservation law
        /// (`overflows + observed == pushed`) holds no matter how the
        /// receiver's drains happen to interleave with the pushes below, so
        /// unlike an exact overflow count, it doesn't need to force a specific
        /// schedule to assert on.
        ///
        /// (Deliberately not using `drops_older_entries_when_full`'s trick of
        /// holding the stream's lock across the pushes to force a blocked
        /// receiver: that lock is a real, non-shuttle `Mutex`, and holding it
        /// across `queue.append()` -- which itself touches shuttle-instrumented
        /// primitives -- risks shuttle suspending this thread mid-critical-section,
        /// which could deadlock the whole exploration if the receiver thread then
        /// tries to lock the same real `Mutex`.)
        fn overflow_accounting() {
            #[derive(Default, Clone)]
            struct CountingObserver(Arc<Mutex<u64>>);
            impl BackgroundQueueObserver for CountingObserver {
                fn on_event(&self, _queue: &str, event: BackgroundQueueEvent) {
                    if let BackgroundQueueEvent::QueueOverflow = event {
                        *self.0.lock().unwrap() += 1;
                    }
                }
            }

            const CAPACITY: usize = 2;
            const PUSHED: u64 = 8;

            let overflows = CountingObserver::default();
            let output: Arc<Mutex<TestStream>> = Default::default();
            let (queue, handle) = BackgroundQueueBuilder::new()
                .capacity(CAPACITY)
                .flush_interval(flush_interval())
                .observer(overflows.clone())
                .build::<TestEntry>(Arc::clone(&output));

            for i in 0..PUSHED {
                queue.append(TestEntry(i));
            }
            handle.shut_down();

            let observed = output.lock().unwrap().values.len() as u64;
            assert_eq!(
                *overflows.0.lock().unwrap() + observed,
                PUSHED,
                "every pushed entry must be either evicted-and-counted or observed, never both/neither"
            );
        }
    }

    shuttle_test! {
        num_iters = 2_000, depth = 3;
        /// Same conservation invariant as `overflow_accounting`, but pushed from
        /// several concurrent threads instead of a single-threaded loop, so the
        /// eviction race in `force_push` (checking `len() >= capacity` then
        /// evicting then pushing) is actually contended by multiple producers,
        /// not just raced against the receiver's pops.
        fn overflow_accounting_concurrent_producers() {
            #[derive(Default, Clone)]
            struct CountingObserver(Arc<Mutex<u64>>);
            impl BackgroundQueueObserver for CountingObserver {
                fn on_event(&self, _queue: &str, event: BackgroundQueueEvent) {
                    if let BackgroundQueueEvent::QueueOverflow = event {
                        *self.0.lock().unwrap() += 1;
                    }
                }
            }

            const CAPACITY: usize = 2;
            const THREADS: u64 = 2;
            const PER_THREAD: u64 = 3;
            const PUSHED: u64 = THREADS * PER_THREAD;

            let overflows = CountingObserver::default();
            let output: Arc<Mutex<TestStream>> = Default::default();
            let (queue, handle) = BackgroundQueueBuilder::new()
                .capacity(CAPACITY)
                .flush_interval(flush_interval())
                .observer(overflows.clone())
                .build::<TestEntry>(Arc::clone(&output));

            let threads: Vec<_> = (0..THREADS)
                .map(|t| {
                    let queue = queue.clone();
                    shuttle::thread::spawn(move || {
                        for i in 0..PER_THREAD {
                            queue.append(TestEntry(t * PER_THREAD + i));
                        }
                    })
                })
                .collect();
            for t in threads {
                t.join().unwrap();
            }

            handle.shut_down();

            let observed = output.lock().unwrap().values.len() as u64;
            assert_eq!(
                *overflows.0.lock().unwrap() + observed,
                PUSHED,
                "every pushed entry must be either evicted-and-counted or observed, never both/neither, \
                 even when pushes race each other across producer threads"
            );
        }
    }

    shuttle_test! {
        num_iters = 2_000, depth = 3;
        /// A concurrent `append()` racing `handle`'s drop (which flips
        /// `shutdown_signal` and blocks joining the background thread). Losing
        /// the entry is documented, acceptable behavior here (see
        /// `BackgroundQueueJoinHandle`'s doc comment).
        fn concurrent_append_racing_shutdown_never_panics_or_hangs() {
            let output: Arc<Mutex<TestStream>> = Default::default();
            let (queue, handle) = BackgroundQueueBuilder::new()
                .capacity(1_000)
                .flush_interval(flush_interval())
                .build(Arc::clone(&output));

            let appender = {
                let queue = queue.clone();
                shuttle::thread::spawn(move || {
                    queue.append(TestEntry(0));
                })
            };

            handle.shut_down();
            appender.join().unwrap();
        }
    }
}
