#!/usr/bin/env bash
set -e

# `--all-features` can't be used: the metrics.rs version features are mutually exclusive.
# A single workspace-wide build can only use metrics-rs-025 (see the script).

RUSTDOCFLAGS="--cfg docsrs" cargo +nightly doc --no-deps --workspace \
    --features "$(scripts/features-with-metrics.sh --qualified metrics-rs-025)" \
    -Zunstable-options -Zrustdoc-scrape-examples --open
