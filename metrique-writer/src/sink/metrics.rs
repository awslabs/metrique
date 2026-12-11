// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

#[cfg(all(feature = "background-queue", feature = "metrics-rs-024"))]
use super::observer::{BackgroundQueueEvent, BackgroundQueueObserver};
#[cfg(feature = "metrics-rs-024")]
use super::observer::{FlushImmediatelyEvent, FlushImmediatelyObserver};

/// Defines callbacks for recording metrics
///
/// This trait is unstable and not exposed since its definition might change to
/// allow being generic over different `metrics.rs` versions.
///
/// Concrete metric recorders should implement the [metrics::Recorder] trait
/// (for a supported version of `metrics.rs`),
///
/// [metrics::Recorder]: metrics_024::Recorder
#[cfg(feature = "metrics-rs-024")]
pub trait MetricRecorder: Send + Sync {
    /// Records a histogram entry. metric is used to define the metric, sink to define the sink, value the histogram value
    fn record_histogram(&self, metric: &'static str, sink: &str, value: u32);
    /// Increments a histogram entry. metric is used to define the metric, sink to define the sink, value the histogram value
    fn increment_counter(&self, metric: &'static str, sink: &str, value: u64);
    /// Sets a gauge entry. metric is used to define the metric, sink to define the sink, value the histogram value
    fn set_gauge(&self, metric: &'static str, sink: &str, value: f64);
    /// Increments a gauge entry. metric is used to define the metric, sink to define the sink, value the histogram value
    fn increment_gauge(&self, metric: &'static str, sink: &str, value: f64);
    /// Decrements a gauge entry. metric is used to define the metric, sink to define the sink, value the histogram value
    fn decrement_gauge(&self, metric: &'static str, sink: &str, value: f64);
}

pub(crate) trait GlobalRecorderVersion {
    #[cfg(feature = "metrics-rs-024")]
    fn recorder() -> impl MetricRecorder + 'static;
    fn describe(metrics: &[DescribedMetric]);
}

/// Describes a metrics.rs unit in a non-exhaustive fashion
#[non_exhaustive]
#[derive(Copy, Clone, Debug)]
pub enum MetricsRsUnit {
    Percent,
    Count,
    Millisecond,
    Microsecond,
}

/// Describes a metrics.rs metric type in a non-exhaustive fashion
#[non_exhaustive]
#[derive(Copy, Clone, Debug)]
pub enum MetricsRsType {
    Gauge,
    Counter,
    Histogram,
}

#[derive(Copy, Clone, Debug)]
#[non_exhaustive]
pub struct DescribedMetric {
    pub name: &'static str,
    pub unit: MetricsRsUnit,
    pub r#type: MetricsRsType,
    pub description: &'static str,
}

#[cfg(feature = "metrics-rs-024")]
pub trait LocalRecorderVersion<R> {
    fn recorder(recorder: R) -> impl MetricRecorder + 'static;
}

#[cfg(any(feature = "metrics-rs-024", feature = "metrics-rs-025"))]
macro_rules! impl_metrics_bridge {
    ($metrics:ident, $global:ident, $local:ident) => {
        /// Implements MetricRecorder for a global metrics.rs recorder
        #[derive(Debug, Copy, Clone)]
        struct $global;

        impl MetricRecorder for $global {
            fn record_histogram(&self, metric: &'static str, sink: &str, value: u32) {
                $metrics::histogram!(metric, "sink" => sink.to_owned()).record(value);
            }

            fn increment_counter(&self, metric: &'static str, sink: &str, value: u64) {
                $metrics::counter!(metric, "sink" => sink.to_owned()).increment(value);
            }

            fn set_gauge(&self, metric: &'static str, sink: &str, value: f64) {
                $metrics::gauge!(metric, "sink" => sink.to_owned()).set(value);
            }

            fn increment_gauge(&self, metric: &'static str, sink: &str, value: f64) {
                $metrics::gauge!(metric, "sink" => sink.to_owned()).increment(value);
            }

            fn decrement_gauge(&self, metric: &'static str, sink: &str, value: f64) {
                $metrics::gauge!(metric, "sink" => sink.to_owned()).decrement(value);
            }
        }

        /// Implements MetricRecorder for a local metrics.rs recorder
        #[derive(Debug, Copy, Clone)]
        struct $local<R>(R);

        impl<R: $metrics::Recorder + Send + Sync> MetricRecorder for $local<R> {
            fn record_histogram(&self, metric: &'static str, sink: &str, value: u32) {
                self.0
                    .register_histogram(
                        &$metrics::Key::from_parts(
                            metric,
                            vec![$metrics::Label::new("sink", sink.to_owned())],
                        ),
                        &$metrics::Metadata::new(
                            module_path!(),
                            $metrics::Level::INFO,
                            Some(module_path!()),
                        ),
                    )
                    .record(value);
            }

            fn increment_counter(&self, metric: &'static str, sink: &str, value: u64) {
                self.0
                    .register_counter(
                        &$metrics::Key::from_parts(
                            metric,
                            vec![$metrics::Label::new("sink", sink.to_owned())],
                        ),
                        &$metrics::Metadata::new(
                            module_path!(),
                            $metrics::Level::INFO,
                            Some(module_path!()),
                        ),
                    )
                    .increment(value);
            }

            fn set_gauge(&self, metric: &'static str, sink: &str, value: f64) {
                self.0
                    .register_gauge(
                        &$metrics::Key::from_parts(
                            metric,
                            vec![$metrics::Label::new("sink", sink.to_owned())],
                        ),
                        &$metrics::Metadata::new(
                            module_path!(),
                            $metrics::Level::INFO,
                            Some(module_path!()),
                        ),
                    )
                    .set(value);
            }

            fn increment_gauge(&self, metric: &'static str, sink: &str, value: f64) {
                self.0
                    .register_gauge(
                        &$metrics::Key::from_parts(
                            metric,
                            vec![$metrics::Label::new("sink", sink.to_owned())],
                        ),
                        &$metrics::Metadata::new(
                            module_path!(),
                            $metrics::Level::INFO,
                            Some(module_path!()),
                        ),
                    )
                    .increment(value);
            }

            fn decrement_gauge(&self, metric: &'static str, sink: &str, value: f64) {
                self.0
                    .register_gauge(
                        &$metrics::Key::from_parts(
                            metric,
                            vec![$metrics::Label::new("sink", sink.to_owned())],
                        ),
                        &$metrics::Metadata::new(
                            module_path!(),
                            $metrics::Level::INFO,
                            Some(module_path!()),
                        ),
                    )
                    .decrement(value);
            }
        }

        impl GlobalRecorderVersion for dyn $metrics::Recorder {
            fn describe(metrics: &[DescribedMetric]) {
                for metric in metrics {
                    let unit = match metric.unit {
                        MetricsRsUnit::Count => $metrics::Unit::Count,
                        MetricsRsUnit::Percent => $metrics::Unit::Percent,
                        MetricsRsUnit::Millisecond => $metrics::Unit::Milliseconds,
                        MetricsRsUnit::Microsecond => $metrics::Unit::Microseconds,
                    };
                    match metric.r#type {
                        MetricsRsType::Counter => {
                            $metrics::describe_counter!(metric.name, unit, metric.description)
                        }
                        MetricsRsType::Gauge => {
                            $metrics::describe_gauge!(metric.name, unit, metric.description)
                        }
                        MetricsRsType::Histogram => {
                            $metrics::describe_histogram!(metric.name, unit, metric.description)
                        }
                    }
                }
            }

            fn recorder() -> impl MetricRecorder {
                $global
            }
        }

        impl<R> LocalRecorderVersion<R> for dyn $metrics::Recorder
        where
            R: $metrics::Recorder + Send + Sync + 'static,
        {
            fn recorder(recorder: R) -> impl MetricRecorder + 'static {
                $local(recorder)
            }
        }
    };
}

#[cfg(feature = "metrics-rs-024")]
impl_metrics_bridge!(
    metrics_024,
    GlobalMetricsRs024Bridge,
    LocalMetricsRs024Bridge
);
#[cfg(feature = "metrics-rs-025")]
impl_metrics_bridge!(
    metrics_025,
    GlobalMetricsRs025Bridge,
    LocalMetricsRs025Bridge
);

/// Adapts a [`MetricRecorder`] to the [`BackgroundQueueObserver`] trait by mapping
/// each event to the built-in `metrique_*` counter/histogram on the recorder.
#[cfg(all(feature = "background-queue", feature = "metrics-rs-024"))]
pub(crate) struct BackgroundQueueMetricsRsObserver<R: MetricRecorder>(pub(crate) R);

#[cfg(all(feature = "background-queue", feature = "metrics-rs-024"))]
impl<R: MetricRecorder> BackgroundQueueObserver for BackgroundQueueMetricsRsObserver<R> {
    // Match exhaustively (no wildcard): adding a `BackgroundQueueEvent` variant is a
    // non-breaking change for external observers but a compile error here until the
    // built-in recorder maps it.
    fn on_event(&self, queue: &str, event: BackgroundQueueEvent) {
        match event {
            BackgroundQueueEvent::QueueOverflow => {
                self.0
                    .increment_counter("metrique_queue_overflows", queue, 1);
            }
            BackgroundQueueEvent::MetricsEmitted { count } => {
                self.0
                    .increment_counter("metrique_metrics_emitted", queue, count);
            }
            BackgroundQueueEvent::IoErrors { count } => {
                self.0.increment_counter("metrique_io_errors", queue, count);
            }
            BackgroundQueueEvent::ValidationErrors { count } => {
                self.0
                    .increment_counter("metrique_validation_errors", queue, count);
            }
            BackgroundQueueEvent::FlushComplete {
                idle_percent,
                queue_len,
            } => {
                self.0
                    .record_histogram("metrique_idle_percent", queue, idle_percent);
                self.0
                    .record_histogram("metrique_queue_len", queue, queue_len);
            }
        }
    }
}

/// Adapts a [`MetricRecorder`] to the [`FlushImmediatelyObserver`] trait by mapping
/// each event to the built-in `metrique_*` counter/histogram on the recorder.
#[cfg(feature = "metrics-rs-024")]
pub(crate) struct FlushImmediatelyMetricsRsObserver<R: MetricRecorder>(pub(crate) R);

#[cfg(feature = "metrics-rs-024")]
impl<R: MetricRecorder> FlushImmediatelyObserver for FlushImmediatelyMetricsRsObserver<R> {
    // Match exhaustively (no wildcard): adding a `FlushImmediatelyEvent` variant is a
    // non-breaking change for external observers but a compile error here until the
    // built-in recorder maps it.
    fn on_event(&self, sink: &str, event: FlushImmediatelyEvent) {
        match event {
            FlushImmediatelyEvent::IoErrors { count } => {
                self.0.increment_counter("metrique_io_errors", sink, count);
            }
            FlushImmediatelyEvent::ValidationErrors { count } => {
                self.0
                    .increment_counter("metrique_validation_errors", sink, count);
            }
            FlushImmediatelyEvent::FlushComplete { duration } => {
                self.0.record_histogram(
                    "metrique_flush_time_us",
                    sink,
                    duration.as_micros() as u32,
                );
            }
        }
    }
}
