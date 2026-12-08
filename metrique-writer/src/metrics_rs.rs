// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

//! The `metrics` crate of the selected metrics.rs version.
//!
//! Private: if it were public, `metrics` items would get a second public path, which changes
//! how rustc names types in diagnostics (and the `metrique` UI test snapshots).
//!
//! Code in this crate uses `metrics` through this module instead of naming `metrics_024` or
//! `metrics_025`, so it is written once for every supported version. If a future version changes an
//! API we use, add a shim with the same name here: a local item takes precedence over the glob
//! re-exports below.
//!
//! This is also the one place in this crate that checks which version features are enabled.
//! `metrique-metricsrs` has its own copy of this module, and forwards its version features to this
//! crate, so these checks also catch the two crates being built against different versions.

#[cfg(all(feature = "metrics-rs-024", feature = "metrics-rs-025"))]
compile_error!(
    "the `metrics-rs-024` and `metrics-rs-025` features are mutually exclusive. Enable only one. \
     To find which dependency enables the other, run `cargo tree -e features -i metrique-writer`."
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

/// The `metrics_util` crate of the selected metrics.rs version, for unit tests.
#[cfg(test)]
pub(crate) mod util {
    #[cfg(feature = "metrics-rs-024")]
    pub(crate) use metrics_util_020::*;
    #[cfg(all(feature = "metrics-rs-025", not(feature = "metrics-rs-024")))]
    pub(crate) use metrics_util_021::*;
}
