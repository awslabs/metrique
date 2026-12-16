// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

#![deny(missing_docs)]
// The README examples need a metrics.rs version, so they only compile when one is selected.
#![cfg_attr(feature = "metrics-rs", doc = include_str!("../README.md"))]
#![cfg_attr(
    not(feature = "metrics-rs"),
    doc = "Enable `metrics-rs-024` or `metrics-rs-025` to use this crate."
)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(feature = "metrics-rs")]
mod metrics_rs;

pub(crate) mod accumulator;
pub mod capture;
mod generic;
pub mod lambda_reporter;
pub mod metrics_histogram;
mod reporter;
mod unit;

pub use accumulator::{MetricAccumulatorEntry, MetricRecorder, SharedRecorder};
pub use generic::{MetricsRsVersion, ParametricRecorder};
pub use reporter::{MetricReporter, MetricReporterBuilder};
