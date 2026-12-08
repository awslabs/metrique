// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

//! This module contains functions for capturing metrics, generally to be used in tests.

use std::{future::Future, marker::PhantomData};

use pin_project::pin_project;

use crate::{MetricAccumulatorEntry, MetricRecorder, MetricsRsVersion, ParametricRecorder};

/// Run `f`, capturing the metrics while it runs using a local recorder.
///
/// You must pass `dyn metrics::Recorder` as the first type parameter, to ensure
/// metrics are captured from the right metrics.rs version, for example:
///
#[cfg_attr(feature = "metrics-rs", doc = "```")]
#[cfg_attr(not(feature = "metrics-rs"), doc = "```ignore")]
/// # #[cfg(feature = "metrics-rs-024")] use metrics_024 as metrics;
/// # #[cfg(feature = "metrics-rs-025")] use metrics_025 as metrics;
/// use metrique_metricsrs::capture;
///
/// let (metrics, _) = capture::capture_metrics::<dyn metrics::Recorder, _, _>(|| {
///     metrics::counter!("foo").increment(9);
/// });
/// assert_eq!(metrics.counter_value("foo"), Some(9));
/// ```
pub fn capture_metrics<V: MetricsRsVersion + ?Sized, T, F: FnOnce() -> T>(
    f: F,
) -> (MetricAccumulatorEntry<V>, T)
where
    MetricRecorder<V>: ParametricRecorder<V>,
{
    let accumulator: MetricRecorder<V> = MetricRecorder::new();
    let res = accumulator.with_local_recorder(f);
    (accumulator.readout(), res)
}

/// Asynchrounously run `f`, capturing the metrics while it runs using a local recorder.
///
/// If `f` spawns subtasks, metrics from the subtasks will *not* be captured.
///
/// You must pass `dyn metrics::Recorder` as the first type parameter, to ensure
/// metrics are captured from the right metrics.rs version, for example:
///
#[cfg_attr(feature = "metrics-rs", doc = "```")]
#[cfg_attr(not(feature = "metrics-rs"), doc = "```ignore")]
/// # #[cfg(feature = "metrics-rs-024")] use metrics_024 as metrics;
/// # #[cfg(feature = "metrics-rs-025")] use metrics_025 as metrics;
/// use metrique_metricsrs::capture;
///
/// # futures::executor::block_on(async {
/// let (metrics, _) = capture::capture_metrics_async::<dyn metrics::Recorder, _, _>(async {
///     metrics::counter!("foo").increment(9);
/// }).await;
/// assert_eq!(metrics.counter_value("foo"), Some(9));
/// # });
/// ```
pub async fn capture_metrics_async<V: MetricsRsVersion + ?Sized, T, F: Future<Output = T>>(
    f: F,
) -> (MetricAccumulatorEntry<V>, T)
where
    MetricRecorder<V>: ParametricRecorder<V>,
{
    let accumulator = MetricRecorder::new();
    let res = LocalRecorderWrapper::new(accumulator.clone(), f).await;
    (accumulator.readout(), res)
}

/// Wraps a future to install a local recorder during the executor of said future.
#[pin_project]
pub struct LocalRecorderWrapper<V: MetricsRsVersion + ?Sized, R, F: Future> {
    marker: PhantomData<V>,
    recorder: R,
    #[pin]
    future: F,
}

impl<V: ?Sized, R, F: Future> Future for LocalRecorderWrapper<V, R, F>
where
    R: ParametricRecorder<V>,
    V: MetricsRsVersion,
{
    type Output = F::Output;

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        let this = self.project();
        this.recorder.with_local_recorder(|| this.future.poll(cx))
    }
}

impl<V: MetricsRsVersion + ?Sized, R, F: Future> LocalRecorderWrapper<V, R, F> {
    /// Create a new `LocalRecorderWrapper`
    pub fn new(recorder: R, future: F) -> Self {
        Self {
            marker: PhantomData,
            recorder,
            future,
        }
    }
}

#[cfg(all(test, feature = "metrics-rs"))]
mod test {
    use crate::metrics_rs as metrics;
    #[test]
    fn test_capture_metrics() {
        let (metrics, _) = super::capture_metrics::<dyn metrics::Recorder, _, _>(|| {
            metrics::counter!("foo").increment(9);
            metrics::counter!("foo").increment(3);
            metrics::gauge!("bar").set(5);
            metrics::histogram!("baz").record(100);
            metrics::histogram!("baz").record(101);
            metrics::histogram!("baz").record(1000);
        });
        assert_eq!(metrics.counter_value("foo"), Some(12));
        assert_eq!(metrics.counter_value("nothing"), None);
        assert_eq!(metrics.gauge_value("bar"), Some(5.0));
        assert_eq!(metrics.gauge_value("nothing"), None);
        // FIXME: use fuzzy matching for histogram?
        assert_eq!(metrics.histogram_value("baz"), vec![101, 101, 1007]);
        assert_eq!(metrics.histogram_value("nothing"), Vec::<u32>::new());
    }

    #[tokio::test]
    async fn test_capture_metrics_async() {
        let (metrics, _) =
            super::capture_metrics_async::<dyn metrics::Recorder, _, _>(async move {
                metrics::counter!("foo").increment(9);
                metrics::counter!("foo").increment(3);
                tokio::task::yield_now().await;
                metrics::gauge!("bar").set(5);
                metrics::histogram!("baz").record(100);
                metrics::histogram!("baz").record(101);
                metrics::histogram!("baz").record(1000);
            })
            .await;
        assert_eq!(metrics.counter_value("foo"), Some(12));
        assert_eq!(metrics.counter_value("nothing"), None);
        assert_eq!(metrics.gauge_value("bar"), Some(5.0));
        assert_eq!(metrics.gauge_value("nothing"), None);
        // FIXME: use fuzzy matching for histogram?
        assert_eq!(metrics.histogram_value("baz"), vec![101, 101, 1007]);
        assert_eq!(metrics.histogram_value("nothing"), Vec::<u32>::new());
    }
}
