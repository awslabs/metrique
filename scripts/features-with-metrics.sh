#!/bin/bash
# Feature lists for building with one metrics.rs version.
#
# `--all-features` can't be used in this workspace because the metrics.rs version features
# (`metrics-rs-024`, `metrics-rs-025`, ...) are mutually exclusive. This script finds them by
# name, so a new version needs no change here.
#
#   scripts/features-with-metrics.sh metrics-rs-025
#       Every feature defined by a workspace package except the metrics.rs version features, their
#       deprecated aliases (`metrics_rs_024`) and the internal `metrics-rs` feature, plus the given
#       version, comma-separated. Use it with cargo-hack, which runs each package separately and
#       applies only the features that package defines:
#
#         cargo hack test --workspace --ignore-unknown-features \
#             --features "$(scripts/features-with-metrics.sh metrics-rs-025)"
#
#   scripts/features-with-metrics.sh --qualified metrics-rs-025
#       The same, as `package/feature` entries for a single `cargo` invocation over the whole
#       workspace. That only works with `metrics-rs-025`: a workspace-wide build unifies
#       dev-dependencies, and metrique-writer-format-emf's tests enable `metrics-rs-025`.
#
#   scripts/features-with-metrics.sh --versions
#       The metrics.rs version features, space-separated (e.g. `metrics-rs-024 metrics-rs-025`).
set -euo pipefail

# Version features are `metrics-rs-0NN`; `metrics_rs_0NN` are deprecated aliases and `metrics-rs`
# is enabled by every version feature.
VERSION_RE='^metrics-rs-0[0-9]+$'
METRICS_RE='^metrics[-_]rs([-_]0[0-9]+)?$'

usage() {
    echo "usage: $0 [--qualified] <metrics-rs-0NN> | --versions" >&2
    exit 2
}

metadata() {
    cargo metadata --no-deps --format-version 1
}

qualified=false
case "${1:-}" in
    --versions)
        [[ $# -eq 1 ]] || usage
        metadata | jq -r --arg re "$VERSION_RE" \
            '[.packages[].features | keys[] | select(test($re))] | unique | join(" ")'
        exit 0
        ;;
    --qualified)
        qualified=true
        shift
        ;;
esac
[[ $# -eq 1 ]] || usage
version=$1

metadata | jq -r --arg re "$METRICS_RE" --arg version_re "$VERSION_RE" --arg version "$version" \
    --argjson qualified "$qualified" '
    if ($version | test($version_re) | not)
       or ([.packages[].features | keys[]] | index($version) | not)
    then "unknown metrics.rs version feature: \($version)\n" | halt_error(1)
    else . end
    | [ .packages[]
        | .name as $pkg
        | .features | keys[]
        | select(. != "default" and ((test($re) | not) or . == $version))
        | if $qualified then "\($pkg)/\(.)" else . end
      ] | unique | join(",")'
