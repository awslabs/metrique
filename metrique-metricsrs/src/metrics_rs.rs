// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

//! The `metrics` and `metrics_util` crates of the selected metrics.rs version.
//!
//! Private for the same reason as `metrique_writer`'s copy: a public re-export would give
//! `metrics` items a second public path, which changes how rustc names types in diagnostics.
//!
//! Code in this crate uses `metrics` and `metrics_util` through this module instead of naming
//! `metrics_024` or `metrics_025`, so it is written once for every supported version. If a future
//! version changes an API we use, add a shim with the same name here: a local item takes precedence
//! over the glob re-exports below. `metrique_writer::metrics_rs` does the same for that crate.
//!
//! This is also the one place in this crate that checks which version features are enabled. Each
//! version feature also enables the same feature on `metrique-writer`, whose checks catch the two
//! crates being built against different versions.

#[cfg(all(feature = "metrics-rs-024", feature = "metrics-rs-025"))]
compile_error!(
    "the `metrics-rs-024` and `metrics-rs-025` features are mutually exclusive. Enable only one. \
     To find which dependency enables the other, run \
     `cargo tree -e features -i metrique-metricsrs`."
);

#[cfg(not(any(feature = "metrics-rs-024", feature = "metrics-rs-025")))]
compile_error!(
    "the `metrics-rs` feature is enabled by `metrics-rs-024` or `metrics-rs-025`. Enable one of \
     those instead."
);

#[cfg(feature = "metrics-rs-024")]
pub(crate) use metrics_024::*;
// `not(...)` only stops the glob re-exports from conflicting when both features are enabled, so
// the `compile_error!` above is the only error reported.
#[cfg(all(feature = "metrics-rs-025", not(feature = "metrics-rs-024")))]
pub(crate) use metrics_025::*;

/// The `metrics_util` crate of the selected metrics.rs version.
pub(crate) mod util {
    #[cfg(feature = "metrics-rs-024")]
    pub(crate) use metrics_util_020::*;
    // See the `not(...)` comment above.
    #[cfg(all(feature = "metrics-rs-025", not(feature = "metrics-rs-024")))]
    pub(crate) use metrics_util_021::*;
}
