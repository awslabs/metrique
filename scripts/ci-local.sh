#!/bin/bash
set -e

echo "=== Running Local CI Checks ==="

# `--all-features` can't be used: the metrics.rs version features are mutually exclusive.
# Instead, cargo-hack builds each package with all of its features and one metrics.rs version.
command -v cargo-hack >/dev/null || { echo "FAILED: cargo-hack is required (cargo install cargo-hack)"; exit 1; }
read -ra METRICS_VERSIONS <<< "$(scripts/features-with-metrics.sh --versions)"
ALIASES="metrics-rs,metrics_rs_024,background_queue,tracing_subscriber_03"

# Format check
echo "→ Checking formatting..."
cargo +nightly fmt --all -- --check || { echo "FAILED: cargo +nightly fmt --all -- --check"; exit 1; }

# Clippy
echo "→ Running clippy..."
for version in "${METRICS_VERSIONS[@]}"; do
    cargo hack clippy --workspace --ignore-unknown-features --features "$(scripts/features-with-metrics.sh "$version")" -- -D warnings \
        || { echo "FAILED: clippy with all features and $version"; exit 1; }
done

# Security audit
echo "→ Running security audit..."
cargo audit || { echo "FAILED: cargo audit"; exit 1; }

# Shuttle-based concurrency tests (separate invocation: needs --cfg shuttle,
# which isn't part of the normal build/test matrix below).
echo "→ Running shuttle tests..."
./scripts/test-shuttle.sh || { echo "FAILED: ./scripts/test-shuttle.sh"; exit 1; }

# Feature combinations the matrix below doesn't build
echo "→ Checking feature combinations..."
cargo hack check --workspace --each-feature --exclude-all-features --exclude-features "$ALIASES" \
    || { echo "FAILED: cargo hack check --each-feature"; exit 1; }
cargo hack check -p metrique -p metrique-writer -p metrique-metricsrs --feature-powerset --depth 2 \
    --exclude-all-features --mutually-exclusive-features "$(IFS=,; echo "${METRICS_VERSIONS[*]}")" --exclude-features "$ALIASES" \
    || { echo "FAILED: cargo hack check --feature-powerset"; exit 1; }

# Build and test matrix
for toolchain in 1.91.1 stable nightly; do
    for set in "${METRICS_VERSIONS[@]}" "--no-default-features" ""; do
        if [[ "$set" == metrics* ]]; then
            label="all features, $set"
            features=$(scripts/features-with-metrics.sh "$set")
            cargo_cmd=(cargo "+$toolchain" hack)
            flags=(--workspace --ignore-unknown-features --features "$features")
        else
            label="${set:-default features}"
            cargo_cmd=(cargo "+$toolchain")
            flags=($set)
        fi
        echo "→ Building with $toolchain, $label..."

        if [ "$toolchain" != "stable" ]; then
            rm -fv Cargo.lock
        fi

        if [[ "$set" == metrics* ]]; then
            # cargo-hack runs `cargo test` (unit and doc tests) once per package
            RUSTFLAGS="--cfg tokio_unstable" "${cargo_cmd[@]}" test --quiet "${flags[@]}" || { echo "FAILED: tests with $toolchain, $label"; exit 1; }
        else
            RUSTFLAGS="--cfg tokio_unstable" "${cargo_cmd[@]}" nextest run "${flags[@]}" || { echo "FAILED: cargo +$toolchain nextest run $set"; exit 1; }
            RUSTFLAGS="--cfg tokio_unstable" "${cargo_cmd[@]}" test --doc --quiet "${flags[@]}" || { echo "Doctests failed: cargo +$toolchain test --doc --quiet $set"; exit 1; }
        fi

        if [ "$toolchain" == "nightly" ] && [[ "$set" == metrics* ]]; then
            echo "→ Building docs with nightly..."
            RUSTFLAGS="--cfg tokio_unstable" RUSTDOCFLAGS="-D warnings --cfg docsrs" "${cargo_cmd[@]}" doc --quiet --no-deps "${flags[@]}" -Zunstable-options -Zrustdoc-scrape-examples || { echo "FAILED: doc build, $label"; exit 1; }
        fi
    done
done

echo "✓ All CI checks passed!"
