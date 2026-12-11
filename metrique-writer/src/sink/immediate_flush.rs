// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

use std::{marker::PhantomData, sync::Arc, time::Instant};

use metrique_writer_core::entry::BoxEntry;

use crate::{
    AnyEntrySink, BoxEntrySink, Entry, EntrySink,
    stream::{EntryIoStream, IoStreamError},
};

#[cfg(any(feature = "metrics-rs-024", feature = "metrics-rs-025"))]
use super::metrics::FlushImmediatelyMetricsRsObserver;
use super::{
    FlushWait,
    metrics::{DescribedMetric, GlobalRecorderVersion, MetricsRsType, MetricsRsUnit},
    observer::{FlushImmediatelyEvent, FlushImmediatelyObserver},
};

/// Builder for [`FlushImmediately`] and [`AnyFlushImmediately`].
#[derive(Default)]
pub struct FlushImmediatelyBuilder {
    metric_name: Option<String>,
    observer: Option<Box<dyn FlushImmediatelyObserver>>,
}

impl FlushImmediatelyBuilder {
    /// Create a new builder with default settings.
    pub fn new() -> Self {
        Self::default()
    }

    /// Dimension used for the tracing span and sink metrics emitted.
    pub fn metric_name(mut self, name: impl Into<String>) -> Self {
        let name = name.into();
        assert!(!name.is_empty());
        self.metric_name = Some(name);
        self
    }

    /// Send lifecycle events from the sink to a user-provided observer.
    ///
    /// Use this to capture per-flush timing from any observability backend, not just
    /// `metrics.rs`. See [`FlushImmediatelyObserver`] for the events available.
    ///
    /// # Example
    ///
    /// A closure is an observer, so recording the flush duration takes no boilerplate:
    ///
    /// ```
    /// # use std::sync::{Arc, atomic::{AtomicU64, Ordering}};
    /// # use metrique_writer::sink::{FlushImmediatelyBuilder, FlushImmediatelyEvent};
    /// let last_flush_micros = Arc::new(AtomicU64::new(0));
    /// let observed = Arc::clone(&last_flush_micros);
    /// let _builder = FlushImmediatelyBuilder::new().observer(move |_sink: &str, event: FlushImmediatelyEvent| {
    ///     if let FlushImmediatelyEvent::FlushComplete { duration, .. } = event {
    ///         observed.store(duration.as_micros() as u64, Ordering::Relaxed);
    ///     }
    /// });
    /// ```
    pub fn observer(mut self, observer: impl FlushImmediatelyObserver + 'static) -> Self {
        self.observer = Some(Box::new(observer));
        self
    }

    /// Send metrics to the global recorder. Pass `dyn metrics::Recorder` as a type parameter
    /// to allow it to autodetect the right metrics.rs version.
    ///
    /// All metrics are emitted with the dimension `sink` equal to the [Self::metric_name] config.
    ///
    /// The following metrics exist:
    /// 1. `metrique_flush_time_us` - histogram of flush operation times in microseconds
    /// 2. `metrique_io_errors` - counter of IO errors when emitting from this sink
    /// 3. `metrique_validation_errors` - counter of validation errors when emitting from this sink
    ///
    /// For example (assuming you already have a [`metrics::Recorder`] named `recorder`
    /// and an [`EntryIoStream`] named `stream`).
    ///
    /// [`metrics::Recorder`]: https://docs.rs/metrics/0.25/metrics/trait.Recorder.html
    /// ```
    /// # use metrics_024 as metrics;
    /// # use metrics_util_020 as metrics_util;
    /// # use std::sync::{Arc, Mutex};
    /// # use metrique_writer::{Entry, GlobalEntrySink};
    /// # use metrique_writer::sink::{AnyEntrySink, FlushImmediately, FlushImmediatelyBuilder};
    /// # use metrique_writer::sink::{describe_immediate_flush_metrics, global_entry_sink};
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
    /// describe_immediate_flush_metrics::<dyn metrics::Recorder>();
    ///
    /// let sink = FlushImmediatelyBuilder::new()
    ///     .metrics_recorder_global::<dyn metrics::Recorder>()
    ///     .build::<MyMetrics, _>(stream);
    ///
    /// ```
    #[cfg(any(feature = "metrics-rs-024", feature = "metrics-rs-025"))]
    #[allow(private_bounds)]
    pub fn metrics_recorder_global<V: super::metrics::GlobalRecorderVersion + ?Sized>(
        mut self,
    ) -> Self {
        self.observer = Some(Box::new(FlushImmediatelyMetricsRsObserver(V::recorder())));
        self
    }

    /// Send metrics to a local metrics recorder. Pass `dyn metrics::Recorder` as the first type parameter
    /// to allow it to autodetect the right metrics.rs version.
    ///
    /// All metrics are emitted with the dimension `sink` equal to the [Self::metric_name] config.
    ///
    /// The following metrics exist:
    /// 1. `metrique_flush_time_us` - histogram of flush operation times in microseconds
    /// 2. `metrique_io_errors` - counter of IO errors when emitting from this sink
    /// 3. `metrique_validation_errors` - counter of validation errors when emitting from this sink
    ///
    /// For example (assuming you already have a [`metrics::Recorder`] named `recorder`
    /// and an [`EntryIoStream`] named `stream`).
    ///
    /// [`metrics::Recorder`]: https://docs.rs/metrics/0.25/metrics/trait.Recorder.html
    /// ```
    /// # use metrics_024 as metrics;
    /// # use metrics_util_020 as metrics_util;
    /// # use std::sync::{Arc, Mutex};
    /// # use metrique_writer::{Entry, GlobalEntrySink};
    /// # use metrique_writer::sink::{AnyEntrySink, FlushImmediately, FlushImmediatelyBuilder};
    /// # use metrique_writer::sink::{describe_immediate_flush_metrics, global_entry_sink};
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
    /// // describe the metrics that the sink is going to emit so the recorder is aware of them
    /// metrics::with_local_recorder(&recorder, || describe_immediate_flush_metrics::<dyn metrics::Recorder>());
    /// let sink = FlushImmediatelyBuilder::new()
    ///     .metrics_recorder_local::<dyn metrics::Recorder, _>(recorder)
    ///     .build::<MyMetrics, _>(stream);
    /// ```
    #[cfg(any(feature = "metrics-rs-024", feature = "metrics-rs-025"))]
    pub fn metrics_recorder_local<V: super::metrics::LocalRecorderVersion<R> + ?Sized, R>(
        mut self,
        recorder: R,
    ) -> Self {
        self.observer = Some(Box::new(FlushImmediatelyMetricsRsObserver(V::recorder(
            recorder,
        ))));
        self
    }

    /// Build a [`FlushImmediately`] for writing metric entries of type `T` to the given stream.
    pub fn build<T: Entry, S: EntryIoStream>(self, stream: S) -> FlushImmediately<T, S> {
        FlushImmediately {
            stream: Arc::new(std::sync::Mutex::new(SinkState {
                stream,
                name: self
                    .metric_name
                    .unwrap_or_else(|| "immediate-flush".to_string()),
                observer: self.observer,
            })),
            _phantom: PhantomData,
        }
    }

    /// Build a boxed version of [`FlushImmediately`] for writing metric entries of *any* type that impls [`Entry`].
    ///
    /// This uses dynamic dispatch and will allocate the entries on the heap. If the type of the entries is already
    /// known or can fit inside an enum of cases, prefer [`FlushImmediatelyBuilder::build`] instead.
    pub fn build_boxed(self, stream: impl EntryIoStream + Send + Sync + 'static) -> BoxEntrySink {
        let sink = self.build::<BoxEntry, _>(stream);
        BoxEntrySink::new(sink)
    }

    /// Build an [`AnyFlushImmediately`] for writing metric entries of any type that impls [`Entry`].
    pub fn build_any<S: EntryIoStream>(self, stream: S) -> AnyFlushImmediately<S> {
        AnyFlushImmediately {
            stream: Arc::new(std::sync::Mutex::new(SinkState {
                stream,
                name: self
                    .metric_name
                    .unwrap_or_else(|| "immediate-flush".to_string()),
                observer: self.observer,
            })),
        }
    }
}

struct SinkState<S> {
    stream: S,
    name: String,
    observer: Option<Box<dyn FlushImmediatelyObserver>>,
}

impl<S: EntryIoStream> SinkState<S> {
    fn append<E: Entry>(&mut self, entry: &E) {
        match self.stream.next(entry) {
            Ok(()) => {}
            Err(IoStreamError::Validation(err)) => {
                tracing::error!(?err, "metric entry couldn't be formatted correctly");
                if let Some(observer) = &self.observer {
                    observer.on_event(
                        &self.name,
                        FlushImmediatelyEvent::ValidationErrors { count: 1 },
                    );
                }
            }
            Err(IoStreamError::Io(err)) => {
                tracing::error!(?err, "couldn't append to metric stream");
                if let Some(observer) = &self.observer {
                    observer.on_event(&self.name, FlushImmediatelyEvent::IoErrors { count: 1 });
                }
            }
        }

        // Flush after each write to ensure entries are written immediately
        self.flush();
    }

    fn flush(&mut self) {
        let start = Instant::now();

        if let Err(err) = self.stream.flush() {
            tracing::warn!(?err, "couldn't flush metric stream");
            if let Some(observer) = &self.observer {
                observer.on_event(&self.name, FlushImmediatelyEvent::IoErrors { count: 1 });
            }
        }

        if let Some(observer) = &self.observer {
            observer.on_event(
                &self.name,
                FlushImmediatelyEvent::FlushComplete {
                    duration: start.elapsed(),
                },
            );
        }
    }
}

/// A sink that immediately writes entries to the output stream without buffering.
///
/// Unlike [`BackgroundQueue`](super::BackgroundQueue), this sink doesn't use a background thread
/// or buffer entries. Instead, it immediately writes each entry to the output stream when
/// [`append`](EntrySink::append) is called. This makes it suitable for environments where
/// background threads are not desirable, such as AWS Lambda functions or other short-lived
/// execution environments.
///
/// # Performance Considerations
///
/// This sink is designed for simplicity and reliability, not high performance. Each call to
/// [`append`](EntrySink::append) will block while the entry is written to the output stream.
/// For high-throughput applications, consider using [`BackgroundQueue`](super::BackgroundQueue) instead.
///
/// # Example
///
/// ```
/// use metrique_writer::{
///     Entry, EntrySink,
///     format::{Format, FormatExt},
///     sink::FlushImmediately,
/// };
/// use metrique_writer_format_emf::Emf;
/// use std::io;
///
/// #[derive(Entry)]
/// struct MyMetrics {
///     value: u64,
/// }
///
/// // Create a `FlushImmediately` that writes to stdout (use locking to avoid tearing)
/// let sink = FlushImmediately::new(Emf::all_validations(
///     "MyApp".into(), vec![vec![]]
/// ).output_to_makewriter(|| io::stdout().lock()));
///
/// // Append metrics - this will write immediately to stdout
/// sink.append(MyMetrics { value: 42 });
/// ```
#[derive(Clone)]
pub struct FlushImmediately<T, S> {
    stream: Arc<std::sync::Mutex<SinkState<S>>>,
    _phantom: PhantomData<fn(T)>,
}

impl<T: Entry, S: EntryIoStream> FlushImmediately<T, S> {
    /// Create a `Entry` destination that immediately writes entries to the given stream.
    pub fn new(stream: S) -> Self {
        FlushImmediatelyBuilder::new().build(stream)
    }
}

impl<S: EntryIoStream + Send + Sync + 'static> FlushImmediately<BoxEntry, S> {
    /// Create a new [`FlushImmediately`] that outputs to a given stream,
    /// boxed within a [`BoxEntrySink`].
    pub fn new_boxed(stream: S) -> BoxEntrySink {
        FlushImmediatelyBuilder::new().build_boxed(stream)
    }
}

impl FlushImmediately<(), ()> {
    /// Create a new builder for configuring `FlushImmediately`
    pub fn builder() -> FlushImmediatelyBuilder {
        FlushImmediatelyBuilder::new()
    }
}

impl<T: Entry, S: EntryIoStream> EntrySink<T> for FlushImmediately<T, S> {
    fn append(&self, entry: T) {
        let mut state = self.stream.lock().unwrap();
        state.append(&entry);
    }

    fn flush_async(&self) -> FlushWait {
        // Since we flush after each append, this is a no-op
        FlushWait::ready()
    }
}

/// A [`FlushImmediately`] that can accept entries of any type that implements [`Entry`].
///
/// This uses dynamic dispatch and will allocate the entries on the heap. If the type of the entries is already
/// known, prefer [`FlushImmediately`] instead.
#[derive(Clone)]
pub struct AnyFlushImmediately<S> {
    stream: Arc<std::sync::Mutex<SinkState<S>>>,
}

impl<S: EntryIoStream> AnyFlushImmediately<S> {
    /// Create a new [`FlushImmediately`] that immediately writes entries to the given stream.
    pub fn new(stream: S) -> Self {
        FlushImmediatelyBuilder::new().build_any(stream)
    }

    /// Create a new builder for configuring [`FlushImmediately`].
    pub fn builder() -> FlushImmediatelyBuilder {
        FlushImmediatelyBuilder::new()
    }
}

impl<S: EntryIoStream> AnyEntrySink for AnyFlushImmediately<S> {
    fn append_any(&self, entry: impl Entry + Send + 'static) {
        let mut state = self.stream.lock().unwrap();
        state.append(&entry);
    }

    fn flush_async(&self) -> FlushWait {
        // Since we flush after each append, this is a no-op
        FlushWait::ready()
    }
}

/// Contains metadata for the FlushImmediately metrics emitted by this crate, for implementing
/// your custom describe function.
///
/// The following metrics exist:
/// 1. `metrique_flush_time_us` - histogram of flush operation times in microseconds.
/// 2. `metrique_io_errors` - counter of IO errors when emitting from this sink.
/// 3. `metrique_validation_errors` - counter of validation errors when emitting from this sink.
pub const IMMEDIATE_FLUSH_METRICS: &[DescribedMetric] = &[
    DescribedMetric {
        name: "metrique_flush_time_us",
        unit: MetricsRsUnit::Microsecond,
        r#type: MetricsRsType::Histogram,
        description: "Time spent flushing the immediate-flush sink",
    },
    DescribedMetric {
        name: "metrique_io_errors",
        unit: MetricsRsUnit::Count,
        r#type: MetricsRsType::Counter,
        description: "Number of IO errors when emitting from this sink",
    },
    DescribedMetric {
        name: "metrique_validation_errors",
        unit: MetricsRsUnit::Count,
        r#type: MetricsRsType::Counter,
        description: "Number of metric validation errors when emitting from this sink",
    },
];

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
#[cfg_attr(feature = "metrics-rs-024", doc = "```no_run")]
#[cfg_attr(not(feature = "metrics-rs-024"), doc = "```ignore")]
/// # use metrics_024 as metrics;
/// metrique_writer::sink::describe_immediate_flush_metrics::<dyn metrics::Recorder>();
/// ```
#[allow(private_bounds)]
pub fn describe_immediate_flush_metrics<V: GlobalRecorderVersion + ?Sized>() {
    V::describe(IMMEDIATE_FLUSH_METRICS);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ValidationError;
    use metrique_writer_core::test_stream::{TestEntry, TestStream};
    use std::sync::{Arc, Mutex};

    #[test]
    fn writes_entries_immediately() {
        let output: Arc<Mutex<TestStream>> = Default::default();
        let sink = FlushImmediately::<TestEntry, _>::new(Arc::clone(&output));

        sink.append(TestEntry(1));
        assert_eq!(output.lock().unwrap().values, vec![1]);

        sink.append(TestEntry(2));
        assert_eq!(output.lock().unwrap().values, vec![1, 2]);
    }

    #[test]
    fn flushes_after_each_write() {
        let output: Arc<Mutex<TestStream>> = Default::default();
        let sink = FlushImmediately::<TestEntry, _>::new(Arc::clone(&output));

        sink.append(TestEntry(1));
        assert_eq!(output.lock().unwrap().flushes, 1);

        sink.append(TestEntry(2));
        assert_eq!(output.lock().unwrap().flushes, 2);
    }

    #[test]
    fn handles_validation_errors() {
        let output: Arc<Mutex<TestStream>> = Default::default();
        output.lock().unwrap().error = Some(IoStreamError::Validation(ValidationError::invalid(
            "test error",
        )));
        let sink = FlushImmediately::<TestEntry, _>::new(Arc::clone(&output));

        // Should not panic
        sink.append(TestEntry(1));

        // Error should be consumed
        assert!(output.lock().unwrap().error.is_none());
    }

    #[test]
    fn handles_io_errors() {
        let output: Arc<Mutex<TestStream>> = Default::default();
        output.lock().unwrap().error = Some(IoStreamError::Io(std::io::Error::new(
            std::io::ErrorKind::Other,
            "test error",
        )));
        let sink = FlushImmediately::<TestEntry, _>::new(Arc::clone(&output));

        // Should not panic
        sink.append(TestEntry(1));

        // Error should be consumed
        assert!(output.lock().unwrap().error.is_none());
    }

    #[test]
    fn any_flush_immediately_works() {
        let output: Arc<Mutex<TestStream>> = Default::default();
        let sink = AnyFlushImmediately::new(Arc::clone(&output));

        sink.append_any(TestEntry(1));
        assert_eq!(output.lock().unwrap().values, vec![1]);

        sink.append_any(TestEntry(2));
        assert_eq!(output.lock().unwrap().values, vec![1, 2]);
        assert_eq!(output.lock().unwrap().flushes, 2);
    }

    #[test]
    fn flush_async_returns_ready_future() {
        let output: Arc<Mutex<TestStream>> = Default::default();
        let sink = FlushImmediately::<TestEntry, _>::new(Arc::clone(&output));

        let flush_future = sink.flush_async();

        // Use block_on to verify the future is already ready
        futures::executor::block_on(flush_future);
    }

    #[test]
    fn builder_works() {
        let output: Arc<Mutex<TestStream>> = Default::default();
        let sink = FlushImmediatelyBuilder::new()
            .metric_name("test-sink")
            .build::<TestEntry, _>(Arc::clone(&output));

        sink.append(TestEntry(1));
        assert_eq!(output.lock().unwrap().values, vec![1]);
    }

    #[test]
    fn builder_any_works() {
        let output: Arc<Mutex<TestStream>> = Default::default();
        let sink = FlushImmediatelyBuilder::new()
            .metric_name("test-sink")
            .build_any(Arc::clone(&output));

        sink.append_any(TestEntry(1));
        assert_eq!(output.lock().unwrap().values, vec![1]);
    }

    #[cfg(feature = "metrics-rs-024")]
    #[test]
    fn metrics_recorder_works() {
        use metrics_024::Recorder;
        use metrics_util_020::debugging::DebuggingRecorder;

        let output: Arc<Mutex<TestStream>> = Default::default();
        let debug_recorder = DebuggingRecorder::new();
        let snapshot = debug_recorder.snapshotter();

        let sink = FlushImmediatelyBuilder::new()
            .metric_name("test-sink")
            .metrics_recorder_local::<dyn Recorder, _>(debug_recorder)
            .build::<TestEntry, _>(Arc::clone(&output));

        sink.append(TestEntry(1));
        sink.append(TestEntry(2));
        let snapshot = snapshot.snapshot().into_vec();
        let (name, _, _, metrics_util_020::debugging::DebugValue::Histogram(value)) = &snapshot[0]
        else {
            panic!("unexpected metrics: {snapshot:#?}")
        };
        assert_eq!(value.len(), 2);
        assert_eq!(name.key().name(), "metrique_flush_time_us");
    }

    #[cfg(feature = "metrics-rs-025")]
    #[test]
    fn metrics_025_global_and_local_recorders() {
        use metrics_025::{Recorder, Unit};
        use metrics_util_021::debugging::{DebugValue, DebuggingRecorder};

        let output: Arc<Mutex<TestStream>> = Default::default();
        let recorder = DebuggingRecorder::new();
        let snapshot = recorder.snapshotter();

        metrics_025::with_local_recorder(&recorder, || {
            describe_immediate_flush_metrics::<dyn Recorder>();
            let sink = FlushImmediatelyBuilder::new()
                .metric_name("test-sink")
                .metrics_recorder_global::<dyn Recorder>()
                .build::<TestEntry, _>(Arc::clone(&output));
            sink.append(TestEntry(1));
        });

        let sink = FlushImmediatelyBuilder::new()
            .metric_name("test-sink")
            .metrics_recorder_local::<dyn Recorder, _>(recorder)
            .build::<TestEntry, _>(Arc::clone(&output));
        sink.append(TestEntry(2));
        assert_eq!(output.lock().unwrap().values, [1, 2]);

        let snapshot = snapshot.snapshot().into_vec();
        let (key, unit, _, value) = snapshot
            .iter()
            .find(|(key, _, _, _)| key.key().name() == "metrique_flush_time_us")
            .unwrap();
        assert_eq!(
            key.key()
                .labels()
                .map(|label| (label.key(), label.value()))
                .collect::<Vec<_>>(),
            [("sink", "test-sink")]
        );
        assert_eq!(*unit, Some(Unit::Microseconds));
        assert!(matches!(value, DebugValue::Histogram(samples) if samples.len() == 2));
    }

    #[derive(Default, Clone)]
    struct TestFlushObserver(Arc<Mutex<Vec<(String, FlushImmediatelyEvent)>>>);

    impl FlushImmediatelyObserver for TestFlushObserver {
        fn on_event(&self, sink: &str, event: FlushImmediatelyEvent) {
            self.0.lock().unwrap().push((sink.to_owned(), event));
        }
    }

    #[test]
    fn custom_observer_receives_flush_events() {
        let observer = TestFlushObserver::default();
        let output: Arc<Mutex<TestStream>> = Default::default();
        let sink = FlushImmediatelyBuilder::new()
            .metric_name("test-sink")
            .observer(observer.clone())
            .build::<TestEntry, _>(Arc::clone(&output));

        sink.append(TestEntry(1));
        sink.append(TestEntry(2));

        let events = observer.0.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|(name, _)| name == "test-sink"));
        assert!(
            events
                .iter()
                .all(|(_, event)| matches!(event, FlushImmediatelyEvent::FlushComplete { .. }))
        );
    }

    #[test]
    fn custom_observer_receives_validation_errors() {
        let observer = TestFlushObserver::default();
        let output: Arc<Mutex<TestStream>> = Default::default();
        output.lock().unwrap().error = Some(IoStreamError::Validation(ValidationError::invalid(
            "test error",
        )));
        let sink = FlushImmediatelyBuilder::new()
            .metric_name("test-sink")
            .observer(observer.clone())
            .build::<TestEntry, _>(Arc::clone(&output));

        sink.append(TestEntry(1));

        let events = observer.0.lock().unwrap();
        assert!(events.iter().any(|(_, event)| matches!(
            event,
            FlushImmediatelyEvent::ValidationErrors { count: 1 }
        )));
    }

    #[test]
    fn custom_observer_receives_io_errors() {
        let observer = TestFlushObserver::default();
        let output: Arc<Mutex<TestStream>> = Default::default();
        output.lock().unwrap().error = Some(IoStreamError::Io(std::io::Error::new(
            std::io::ErrorKind::Other,
            "test error",
        )));
        let sink = FlushImmediatelyBuilder::new()
            .metric_name("test-sink")
            .observer(observer.clone())
            .build::<TestEntry, _>(Arc::clone(&output));

        sink.append(TestEntry(1));

        let events = observer.0.lock().unwrap();
        assert!(
            events
                .iter()
                .any(|(_, event)| matches!(event, FlushImmediatelyEvent::IoErrors { count: 1 }))
        );
    }
}
