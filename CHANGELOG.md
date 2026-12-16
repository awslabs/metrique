# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- *(metrique-writer)* `IMMEDIATE_FLUSH_METRICS` is now re-exported from `metrique_writer::sink`, matching `BACKGROUND_QUEUE_METRICS`.
- *(metrique)*, *(metrique-writer)*, *(metrique-metricsrs)* Support for `metrics` 0.25 through a new `metrics-rs-025` feature ([#438](https://github.com/awslabs/metrique/issues/438)). It is mutually exclusive with `metrics-rs-024`: enabling both is a compile error. In `metrique-writer` and `metrique-metricsrs`, both enable a new `metrics-rs` feature, which is for internal use: enabling it without a version is a compile error. Pass `dyn metrics::Recorder` as the version witness as before. With 0.25, keys with a repeated label key compare equal when their labels differ only in order, following [metrics 0.25](https://github.com/metrics-rs/metrics/blob/metrics-v0.25.0/metrics/RELEASES.md#0250---2026-11-30).

### Changed

- *(metrique-writer)* `metrics-rs-024` is no longer a default feature ([#441](https://github.com/awslabs/metrique/issues/441)), so `metrics` 0.24 and `metrics-util` 0.20 are no longer always in the dependency graph. To call `BackgroundQueueBuilder::metrics_recorder_global` / `metrics_recorder_local`, `FlushImmediatelyBuilder::metrics_recorder_global` / `metrics_recorder_local`, `sink::describe_sink_metrics`, or `sink::describe_immediate_flush_metrics`, enable `metrics-rs-024` on `metrique-writer`.
- *(metrique)* `metrique` no longer enables `metrique-writer/metrics-rs-024`. To use the `metrics.rs` bridge through `metrique::writer::sink`, enable `metrique/metrics-rs-024`.
- *(metrique-aggregation)*, *(metrique-service-metrics)*, *(metrique-writer-format-emf)*, *(metrique-writer-format-json)*: these crates no longer enable `metrique-writer/metrics-rs-024`. If you call the bridge APIs listed above and were getting the feature through one of these crates, enable it on your own `metrique-writer` or `metrique` dependency.
- The minimum supported Rust version of every crate is now 1.91.1 (was 1.91.0), so the workspace can use `aws-smithy-json` 0.62.7, which fixes [RUSTSEC-2026-0661](https://rustsec.org/advisories/RUSTSEC-2026-0661).
- *(metrique)* `metrique/metrics-rs-024` now only configures `metrique-metricsrs` when `metrics-rs-bridge` is also enabled. Previously it compiled `metrique-metricsrs` without exporting it.
- *(metrique-writer)* `metrics-rs-024` no longer pulls in `metrics-util` 0.20, which was only used by tests.
- *(metrique-metricsrs)* Enabling `metrics-rs-024` or `metrics-rs-025` now also enables the same feature on `metrique-writer`, so the two crates can't be built against different `metrics` versions.

### Fixed

- *(metrique-writer)* Building with `--no-default-features` no longer fails: `tracing` is now a regular dependency because `FlushImmediately` uses it without the `background-queue` feature.

## [0.1.34](https://github.com/awslabs/metrique/compare/metrique-v0.1.33...metrique-v0.1.34) - 2026-11-20

### Added

- *(metrique)* Ergonomic timing helpers (#399): `Stopwatch::time(|| ..)`, `Stopwatch::time_async(fut)` and `Stopwatch::add_duration(duration)` add the time a block took to a `Stopwatch` field; `fut.timed().await` (via `TimedFutureExt`) and `Timed::blocking(|| ..)` return a `Timed<T>` whose `split_time_to(&mut Option<Timer>)`, `record_to(&mut Stopwatch)` or `into_parts()` park the frozen duration in a metric field and hand back the output; `Timer::from_duration` builds an already-stopped `Timer`. `timed_with_timesource` / `Timed::blocking_with_timesource` use an explicit `TimeSource`, and `Timed<Result<_, _>>` can route the duration by outcome with `split_time_to_if_ok`, `split_time_to_result` and `record_to_if_ok`.

- *(metrique-writer-format-json)* Render a value written through `ValueWriter::object` as a native nested JSON object (and a list of them as a JSON array) in `properties`, instead of a JSON-encoded string. This is plumbing for object-valued fields and is not yet reachable through `#[metrics]`: the derive macro does not emit object fields, so the only way to produce one today is to call `ValueWriter::object` directly against `metrique-writer-core`. For such callers the object subtree is native JSON (recoverable in one `JSON.parse`); a `None` or otherwise-empty member is omitted (no `"Key":null`); an all-empty object renders `{}` and an empty array `[]`; objects are not metrics (per-member units/dimensions/flags are ignored and members are not scaled by the sampling multiplicity); and boxed output matches unboxed byte-for-byte.

  Before (string fallback) vs. after (native), for the same object field:

  ```json
  { "properties": { "Endpoint": "{\"Host\":\"example.com\",\"Port\":443}" } }
  { "properties": { "Endpoint": { "Host": "example.com", "Port": 443 } } }
  ```

- *(metrique-writer-format-emf)* Render a value written through `ValueWriter::object` as a native nested object (and a list of them as an array) in the EMF properties section, instead of a JSON-encoded string. Like the JSON format, this is plumbing for object-valued fields with no `#[metrics]` opt-in yet, so it is only reachable by calling `ValueWriter::object` directly. Because objects are not metrics, the object body renders as plain JSON — byte-identical to the JSON format, via the shared core encoder — rather than EMF's metric conventions: a `Repeated` member is `{"total":…,"count":…}` (not a mean), a NaN member is `null` (not dropped), and an infinite member clamps to `±f64::MAX`. The object field lands in the properties section and is never declared as a CloudWatch metric; a `None`/empty member is omitted; an all-empty object renders `{}` and an empty array `[]`; an object field named like a declared dimension is rejected ("can't use object in dimension field"); and boxed output matches unboxed byte-for-byte.

- *(metrique)* Render a value written through `ValueWriter::object` as a native nested object (and a list of them as a JSON array) in `LocalFormat`'s pretty, JSON, and markdown-table output styles, instead of a JSON-encoded string. Like the JSON and EMF formats, this is plumbing for object-valued fields with no `#[metrics]` opt-in yet, so it is only reachable by calling `ValueWriter::object` directly. The object body is captured as a `serde_json::Value`, so its members print in normalized sorted-key order — matching `LocalFormat`'s existing deterministic key sorting — rather than declaration order; this is a debug/development format, not a wire format. A `None`/empty member is omitted; an all-empty object renders `{}` and an empty array `[]`; scalar-list rendering (comma-joined) is unchanged; and boxed output matches unboxed byte-for-byte.

- *(metrique-otel)* A value written through `ValueWriter::object` (such as a `format = AsObject` field), or a list of them, is not attached to the entry's metrics as an attribute. OTel records each distinct set of attributes as a separate timeseries, so an object attribute would create a new timeseries per distinct value on every metric in the entry. The field is dropped and the rest of the entry is recorded; the sink does not report object fields as validation errors. The drop is silent by default (`ObjectFieldPolicy::drop_field()`); `OtelSinkBuilder::with_object_field_policy(ObjectFieldPolicy::drop_field_and_warn())` adds a `warn` naming the field and the sink's scope, rate-limited to one per minute per sink (clones of a sink share the limit). A list is dropped when its declared element shape is an object (an empty list included); scalar lists attach as one comma-joined attribute. Upgrade `metrique-otel` together with `metrique-writer-core`: earlier `metrique-otel` releases accept the new core version but have no object handling, so they attach object fields as JSON-string attributes.

- Install MetricsPool for Cancellation ([#410](https://github.com/awslabs/metrique/pull/410))

- *(writer-core)* add nested object-value primitive and AsObject for… ([#409](https://github.com/awslabs/metrique/pull/409))

### Changed

- *(metrique-writer-core)* Under `--cfg metrique_require_explicit_impls`, `ValueWriter::object` has no default, so every `ValueWriter` impl must choose how it handles objects. Normal builds keep the JSON-string default. The cfg applies to the whole build graph, dependencies included, so before enabling it upgrade all metrique crates together and make sure any third-party `ValueWriter` impls define `object`.
- *(metrique-writer-core)* `write_json_object` is now generic over a new `RewindBuf` trait (append plus `len`/`truncate`, the operations member rollback needs) rather than taking `&mut String`, so a format can render an object body directly into its own buffer type instead of going through a raw `&mut String`. `String` implements `RewindBuf`, so existing callers are unaffected.

### Fixed

- *(metrique-aggregation)* `ExponentialAggregationStrategy` and `AtomicExponentialAggregationStrategy` (the defaults for `Histogram` and `SharedHistogram`) now skip NaN observations, as `SortAndMerge` does. A NaN was recorded in the top bucket and emitted as a value of about 1.77e16. ([#433](https://github.com/awslabs/metrique/pull/433))
- make dev-dependencies that point back up the graph path-only ([#407](https://github.com/awslabs/metrique/pull/407))

### Other

- check dependency floors and raise floors that were too low ([#406](https://github.com/awslabs/metrique/pull/406))
- Preserve entry metadata in dimension wrappers ([#403](https://github.com/awslabs/metrique/pull/403))

## [0.1.33](https://github.com/awslabs/metrique/compare/metrique-v0.1.32...metrique-v0.1.33) - 2026-10-01

### Fixed

- Internal `metrique-*` dependencies now require the version they were released with instead of `0.1`. `metrique-macro` 0.1.23 and `metrique-writer-macro` 0.1.11 use `metrique_core::case_convert`, added in `metrique-core` 0.1.23, but accepted `metrique-core` 0.1.22, so lockfiles that updated the macro crates without `metrique-core` failed to compile with ``unresolved import `metrique_core::case_convert` ``. If you hit this on 0.1.32, run `cargo update -p metrique-core` ([#404](https://github.com/awslabs/metrique/pull/404))

## [0.1.32](https://github.com/awslabs/metrique/compare/metrique-v0.1.31...metrique-v0.1.32) - 2026-10-01

### Added

- *(metrique-util)* `MetricsPool` (feature: `metrics-pool`), used as the type of a `#[metrics(flatten)]` field to collect metrics from producers that cannot name the parent metrics type — middleware, libraries, and SDK interceptors — and flattens them into the parent's single emitted entry. Producers append through a cloneable `MetricsPoolHandle`, either passed explicitly like any other sink or discovered with `MetricsPool::current()` inside a `with_metrics_pool` scope. Pools retain the latest 128 child entries by default, with configurable capacity, oldest-child eviction, overflow counting, and rate-limited warnings. Child timestamps and `EntryConfig` are suppressed by default; producers can explicitly opt in with `MetricsPoolHandle::forward_entry_metadata()`. Because a scope follows one future's polls, spawned work does not inherit it: wrap the spawned future with `propagate_current` or capture a handle at the spawn site to contribute from detached work. See [`docs/metrics-pool-rfc.md`](docs/metrics-pool-rfc.md) ([#397](https://github.com/awslabs/metrique/pull/397))

  ```rust
  #[metrics(rename_all = "PascalCase")]
  struct RequestMetrics {
      operation: &'static str,
      #[metrics(flatten)]
      pool: MetricsPool,
  }

  // A producer that cannot name `RequestMetrics` contributes to the same entry:
  pool_handle.with_prefix(["sdk", "s3"]).append(AttemptMetrics { retry_count: 2 });
  ```

- *(metrique-macro)* `#[metrics(closeable_entry)]` gives the generated closed entry type an identity `CloseValue` impl, so an already-closed entry can be used as a closing field of another `#[metrics]` struct without `#[metrics(no_close)]`. Opt-in, because adding the impl is a breaking change; intended to become the default in a future major version ([#382](https://github.com/awslabs/metrique/issues/382), [#383](https://github.com/awslabs/metrique/pull/383))

- *(metrique-util)* add TaskTiming field for per-request task metrics ([#316](https://github.com/awslabs/metrique/pull/316))

### Fixed

- *(metrique-macro)* reject unknown #[aggregate(...)] flags instead of silently accepting typos ([#389](https://github.com/awslabs/metrique/pull/389))
- *(metrique-writer-core)* boxed entries (the global-sink / `BoxEntrySink` path) now forward list elements with their real type instead of stringifying them. A `Vec<u64>` field emits `[1,2,3]` through a boxed sink, matching the unboxed path, rather than `["1","2","3"]`; descriptor-aware sinks now receive the elements. ([#349](https://github.com/awslabs/metrique/issues/349), [#390](https://github.com/awslabs/metrique/pull/390))
- *(metrique-aggregation)* `MutexSink` now implements `FlushableSink`. A `KeyedAggregator` behind a `MutexSink` previously had no flush path, so it accumulated entries and never emitted them. ([#380](https://github.com/awslabs/metrique/pull/380))

### Other

- expose generated metrics types example ([#393](https://github.com/awslabs/metrique/pull/393))
- add periodic background task metrics example ([#395](https://github.com/awslabs/metrique/pull/395))
- Warn when append-on-drop guards are unused ([#375](https://github.com/awslabs/metrique/pull/375))
- Additional test coverage for rename_all renaming ([#381](https://github.com/awslabs/metrique/pull/381))
- *(deps)* bump syn to 3.0.2 ([#344](https://github.com/awslabs/metrique/pull/344))
- Improve subfield_owned diagnostics with a marker type ([#369](https://github.com/awslabs/metrique/pull/369))
- Strongly own case conversion code ([#385](https://github.com/awslabs/metrique/pull/385))
- *(writer-core)* share JSON scalar encoder ([#398](https://github.com/awslabs/metrique/pull/398))

## [0.1.31](https://github.com/awslabs/metrique/compare/metrique-v0.1.30...metrique-v0.1.31) - 2026-08-24

### Added

- `AppendAndCloseOnDrop` now avoids allocations unless required ([#362](https://github.com/awslabs/metrique/pull/362))
- `AppendAndCloseOnDrop::discard()`: drop without emitting, consistent with `TimerGuard::discard()`.
- *(metrique-writer)* add in-memory MakeWriter for pull-based delivery ([#368](https://github.com/awslabs/metrique/pull/368))
- *(metrique-writer)* re-export SampleGroup from the sample module ([#373](https://github.com/awslabs/metrique/pull/373))

### Changed

- `AppendAndCloseOnDrop` no longer allocates on construction. Heap allocation is deferred until `flush_guard()` or `force_flush_guard()` is called. For the common case (no guards, no handles), construction is zero-allocation.

### Fixed

- *(metrique-writer-core)* resolve AttachHandle::drop panic on concurrent shutdown registration ([#361](https://github.com/awslabs/metrique/pull/361))

### Other

- Preserve exact prefixes on enum tag names ([#370](https://github.com/awslabs/metrique/pull/370))

## [0.1.30](https://github.com/awslabs/metrique/compare/metrique-v0.1.29...metrique-v0.1.30) - 2026-08-12

### Added

- *(metrique-writer-core)* add metric quantization ([#363](https://github.com/awslabs/metrique/pull/363))

### Fixed

- *(metrique-writer)* auto-shutdown BackgroundQueue when all clones drop ([#356](https://github.com/awslabs/metrique/pull/356))

### Other

- add Shuttle-based concurrency tests ([#338](https://github.com/awslabs/metrique/pull/338))

## [0.1.29](https://github.com/awslabs/metrique/compare/metrique-v0.1.28...metrique-v0.1.29) - 2026-07-27

### Fixed

- forward ValueWriter::values() through value wrapper writers ([#346](https://github.com/awslabs/metrique/pull/346))
- Yield descriptor segments in Entry::write order for flattened entries ([#347](https://github.com/awslabs/metrique/pull/347))

## [0.1.28](https://github.com/awslabs/metrique/compare/metrique-v0.1.27...metrique-v0.1.28) - 2026-07-20

### Other

- Fix cross-crate E0119 for entry-mode #[aggregate] ([#339](https://github.com/awslabs/metrique/pull/339))

## [0.1.27](https://github.com/awslabs/metrique/compare/metrique-v0.1.26...metrique-v0.1.27) - 2026-07-08

### Added

- Add convenience API for FlushImmediately setup ([#333](https://github.com/awslabs/metrique/pull/333))
- Entry descriptors ([#289](https://github.com/awslabs/metrique/pull/289))
- *(value)* support `Arc<str>` in metric structs ([#318](https://github.com/awslabs/metrique/pull/318))
- Support folding sysinfo metrics into other structs ([#301](https://github.com/awslabs/metrique/pull/301))
- allow non-default MergeConfig in KeyedAggregator ([#310](https://github.com/awslabs/metrique/pull/310))

### Changed

- MSRV raised from 1.89 to 1.91 (required for `const TypeId::of`).

### Fixed

- *(cloudwatch)* use proper SdkError pattern matching for ResourceAlreadyExistsException ([#315](https://github.com/awslabs/metrique/pull/315))
- *(metrique-aggregation)* `#[aggregate]` now propagates the parent's `rename_all` to the generated key struct. Previously key fields (dimensions) kept their Rust field names even when `rename_all` was set on the parent.

### Other

- [metrique-writer-core + metrique-macro] Resolve FieldShape and Unit from Value trait ([#331](https://github.com/awslabs/metrique/pull/331))
- adopt ci-pass aggregator pattern for GitHub Actions ([#330](https://github.com/awslabs/metrique/pull/330))
- Add SCREAMING_SNAKE_CASE support to metrique-macro NameStyle ([#329](https://github.com/awslabs/metrique/pull/329))
- Support folding RuntimeMetrics (tokio-metrics) into other structs  ([#293](https://github.com/awslabs/metrique/pull/293))

## [0.1.26](https://github.com/awslabs/metrique/compare/metrique-v0.1.25...metrique-v0.1.26) - 2026-06-09

### Added

- **`metrique-otel`**: New crate for OpenTelemetry integration. Records metrique entries directly onto an OTel `SdkMeterProvider` with OTLP/gRPC export. Use `flags(...)` to select OTel instrument kinds; non-OTel sinks ignore the flags, so the same struct works in mixed topologies. ([#291](https://github.com/awslabs/metrique/pull/291))

  ```rust
  use metrique_otel::OtelSink;
  use metrique_otel::flags::Counter;

  #[aggregate]
  #[metrics(rename_all = "PascalCase")]
  struct RequestMetrics {
      #[aggregate(key)]
      operation: String,
      #[aggregate(strategy = Sum)]
      #[metrics(flags(Counter))]
      request_count: u64,
      #[aggregate(strategy = Histogram<Duration>)]
      #[metrics(unit = Millisecond)]
      latency: Duration,
  }
  ```

- *(metrique-util)* System metrics bridge via `sysinfo` (feature: `sysinfo-bridge`). Periodically samples CPU, memory, swap, load average, uptime, and current-process metrics. Opt-in disk, network, and thermal metrics via builder methods. ([#283](https://github.com/awslabs/metrique/pull/283))

  ```rust
  use metrique_util::{AttachGlobalEntrySinkSysinfoExt, SysinfoMetricsConfig};

  ServiceMetrics::subscribe_sysinfo_metrics(
      SysinfoMetricsConfig::default()
          .with_interval(Duration::from_secs(30))
          .with_name_style(MetricNameStyle::KebabCase)
          .with_disks()
          .with_networks(),
  );
  ```

- *(macro)* `#[metrics(flags(...))]` field attribute for per-field `ForceFlag` without wrapping the type. Multiple flags can be combined on a single field. ([#290](https://github.com/awslabs/metrique/pull/290))

  ```rust
  use metrique::emf::flags::{HighStorageResolution, NoMetric};

  #[metrics(rename_all = "PascalCase")]
  struct Metrics {
      #[metrics(flags(HighStorageResolution))]
      latency: u64,
      #[metrics(flags(NoMetric))]
      debug_count: u64,
  }
  ```

- Observer hooks for `BackgroundQueue` and `FlushImmediately` sinks. Backend-agnostic trait replaces the deprecated internal `MetricRecorder` approach—any closure of the right shape is an observer. ([#296](https://github.com/awslabs/metrique/pull/296))

  ```rust
  use metrique_writer::sink::{BackgroundQueueBuilder, BackgroundQueueEvent};

  let queue = BackgroundQueueBuilder::new().observer(move |_queue: &str, event| {
      if let BackgroundQueueEvent::QueueOverflow { .. } = event {
          overflow_counter.fetch_add(1, Ordering::Relaxed);
      }
  });
  ```

- **`metrique-writer-cloudwatch`**: New crate providing a CloudWatch Logs `PutLogEvents` (EMF) `EntryIoStream` backend. Channel-based async architecture with bounded backpressure, respects CW Logs limits (1MB payload, 10k events), graceful shutdown, and auto-creates log group/stream on startup. ([#302](https://github.com/awslabs/metrique/pull/302))

### Changed

- *(metrique-writer-cloudwatch)* **Breaking:** Gate default Tokio runtime behind `tokio_runtime` feature. `TaskSpawner::tokio()` now requires the feature; the spawner no longer returns a `JoinHandle` but spawns-and-detaches instead. ([#305](https://github.com/awslabs/metrique/pull/305))

### Fixed

- *(metrique-writer-cloudwatch)* Avoid legacy AWS client stack that was pulling in old rustls/hyper dependencies causing critical vulnerability findings ([#306](https://github.com/awslabs/metrique/pull/306))
- Deterministically sort keys in snapshot test ([#303](https://github.com/awslabs/metrique/pull/303))

### Other

- Add [`_guide::extending`](https://docs.rs/metrique/latest/metrique/_guide/extending/) documentation covering the closing model, core traits, and copy-paste recipes for custom accumulators, value wrappers, and manual `Entry` impls ([#297](https://github.com/awslabs/metrique/pull/297))
- Clean up `GlobalEntrySink` description ([#292](https://github.com/awslabs/metrique/pull/292))
- Fix race condition in worker tests ([#285](https://github.com/awslabs/metrique/pull/285))
- Make worker sink exit cleanly ([#284](https://github.com/awslabs/metrique/pull/284))
- *(metrique-util)* Mention pending-sink in README ([#279](https://github.com/awslabs/metrique/pull/279))

## [0.1.25](https://github.com/awslabs/metrique/compare/metrique-v0.1.24...metrique-v0.1.25) - 2026-04-20

### Added

- `pending_sink` in `metrique-util` (feature: `pending-sink`): deferred sink attachment with bounded buffering. ([#275](https://github.com/awslabs/metrique/pull/275))
  - Emit metrics immediately during startup while the real sink initializes asynchronously.
  - Entries buffer in a lock-free ring buffer; oldest dropped when full.
  - `resolver.resolve(real_sink)` drains the buffer and switches to direct forwarding.

  ```rust
  use metrique_util::pending_sink;

  // Create a pending sink that buffers up to 1024 entries.
  let (sink, resolver) = pending_sink::new(1024);

  // Attach immediately so metrics start buffering during startup.
  let _handle = ServiceMetrics::attach((sink, ()));

  // Later, once the real sink is ready (after async init, credential
  // exchange, etc.):
  resolver.resolve(real_sink);
  // Buffered entries drain into the real sink; future appends go direct.
  ```

### Other

- Fix audit ([#276](https://github.com/awslabs/metrique/pull/276))
- reframe terminology to lead with "wide events" ([#273](https://github.com/awslabs/metrique/pull/273))
- use workspace dependencies for inter-crate deps ([#271](https://github.com/awslabs/metrique/pull/271))

## [0.1.24](https://github.com/awslabs/metrique/compare/metrique-v0.1.23...metrique-v0.1.24) - 2026-04-13

### Added

- Tokio runtime metrics integration via `metrique-util` (feature: `tokio-metrics-bridge`). Spawns a background reporter that periodically appends `RuntimeMetrics` snapshots (worker utilization, park counts, queue depths, poll durations, etc.) to the attached sink. The reporter is automatically aborted when the attach handle drops. ([#256](https://github.com/awslabs/metrique/pull/256))

  ```rust
  use metrique_util::{AttachGlobalEntrySinkTokioMetricsExt, TokioRuntimeMetricsConfig};

  let _handle = ServiceMetrics::attach_to_stream(
      Emf::all_validations("MyApp".to_string(), vec![vec![]])
          .output_to(std::io::stderr()),
  );

  let config = TokioRuntimeMetricsConfig::default()
      .with_interval(Duration::from_secs(30))
      .with_name_style(MetricNameStyle::KebabCase);
  ServiceMetrics::subscribe_tokio_runtime_metrics(config);
  ```

- `Vec<V: Value>` and `[V: Value]` now implement `Value`, so vector fields emit as native JSON arrays in EMF and comma-joined strings in other formats. Elements that write nothing (e.g. `None` in `Vec<Option<String>>`) are skipped automatically. ([#266](https://github.com/awslabs/metrique/pull/266))

  ```rust
  #[metrics(rename_all = "PascalCase")]
  struct RequestMetrics {
      plugins: Vec<String>,
      request_count: u32,
  }
  // EMF output: {"Plugins": ["auth", "cache"], "RequestCount": 5}
  // Default:   Plugins=auth,cache
  ```

- `OwnedCounterGuard`: an owned variant of `CounterGuard` that holds an `Arc<Counter>` instead of a reference, allowing it to be moved across async boundaries or stored in structs without lifetime constraints. Returned by `Counter::increment_owned`. ([#265](https://github.com/awslabs/metrique/pull/265))

  ```rust
  use std::sync::Arc;
  use metrique::Counter;

  let counter = Arc::new(Counter::new(0));
  let (guard, count) = counter.increment_owned(); // +1 now, -1 on drop
  // guard can be stored in a response body wrapper, moved into a spawned task, etc.
  tokio::spawn(async move {
      do_work().await;
      drop(guard); // decrements when the task completes
  });
  ```

### Fixed

- Convert broken reference-style links to inline links in README ([#262](https://github.com/awslabs/metrique/pull/262))

## [0.1.23](https://github.com/awslabs/metrique/compare/metrique-v0.1.22...metrique-v0.1.23) - 2026-04-01

### Added

- Graceful no-op when no sink is attached ([#251](https://github.com/awslabs/metrique/pull/251))

### Fixed

- *(metrics)* Make metrics macro inside macro_rules more hygiene-safe and cfg-aware ([#259](https://github.com/awslabs/metrique/pull/259))
- *(metrics)* Derive debug through metrics macro ([#257](https://github.com/awslabs/metrique/pull/257))
- *(doc)* Make `*.md` links work on crates.io/github also ([#254](https://github.com/awslabs/metrique/pull/254))

### Other

- Add RenderQueue sink ([#253](https://github.com/awslabs/metrique/pull/253))

## [0.1.22](https://github.com/awslabs/metrique/compare/metrique-v0.1.21...metrique-v0.1.22) - 2026-03-17

### Fixed

- *(doc)* Fix docs.rs build failure for `metrique` crate ([#245](https://github.com/awslabs/metrique/pull/245))

## [0.1.21](https://github.com/awslabs/metrique/compare/metrique-v0.1.20...metrique-v0.1.21) - 2026-03-17

### Added

- `metrique-util` crate with `State<T>` (feature: `state`): atomically swappable shared value with snapshot-on-first-read semantics ([#235](https://github.com/awslabs/metrique/pull/235))

  ```rust
  let shared = State::new(AppConfig::default());
  shared.store(Arc::new(new_config)); // background task swaps in new config
  let request = shared.clone();       // each request clones a handle
  let config = request.snapshot();    // first snapshot() pins the value
  ```

- `Counter::increment_scoped`: returns a guard that decrements on drop, for tracking in-flight work ([#235](https://github.com/awslabs/metrique/pull/235))

  ```rust
  static IN_FLIGHT: Counter = Counter::new(0);
  let _guard = IN_FLIGHT.increment_scoped(); // +1 now, -1 on drop
  ```

- `Counter::new` is now `const fn`, enabling `static Counter` declarations ([#235](https://github.com/awslabs/metrique/pull/235))
- `CloseValue` impl for `CounterGuard` and `OnceLock<T>` ([#235](https://github.com/awslabs/metrique/pull/235))
- Pure JSON output format via `metrique::json::Json` ([#224](https://github.com/awslabs/metrique/pull/224))

  ```rust
  let _handle = ServiceMetrics::attach_to_stream(
      Json::new().output_to_makewriter(|| std::io::stdout().lock()),
  );
  // {"timestamp":...,"metrics":{...},"properties":{...}}
  ```

- `skip_validate_dimensions_exist` setter on `EmfBuilder` ([#223](https://github.com/awslabs/metrique/pull/223))

### Fixed

- EMF produced trailing commas when distribution ends with skipped observation ([#222](https://github.com/awslabs/metrique/pull/222))

### Other

- Add [`_guide`](https://docs.rs/metrique/latest/metrique/_guide/) module with cookbook, concurrency, sinks, sampling, testing ([#219](https://github.com/awslabs/metrique/pull/219), [#232](https://github.com/awslabs/metrique/pull/232))
- *(examples)* add global-state example combining `State`, `Counter::increment_scoped`, and `OnceLock` ([#235](https://github.com/awslabs/metrique/pull/235))
- *(examples)* use metrique::ServiceMetrics instead of global_entry_sink! ([#241](https://github.com/awslabs/metrique/pull/241))
- Add metrique json feature and formatter re-export ([#242](https://github.com/awslabs/metrique/pull/242))

## [0.1.20](https://github.com/awslabs/metrique/compare/metrique-v0.1.19...metrique-v0.1.20) - 2026-03-04

### Added

- add LocalFormat for human-readable local development metrics ([#213](https://github.com/awslabs/metrique/pull/213))

### Other

- Add example for global up/down counter ([#207](https://github.com/awslabs/metrique/pull/207))

## [0.1.19](https://github.com/awslabs/metrique/compare/metrique-v0.1.18...metrique-v0.1.19) - 2026-02-18

### Added

- Add runtime-wide time source override for tokio ([#206](https://github.com/awslabs/metrique/pull/206))

- Histogram fields can now be aggregated across structs using `#[aggregate(strategy = Histogram<T>)]`. This enables merging latency distributions from multiple sources (e.g. fan-out shards) into a single combined distribution. ([#204](https://github.com/awslabs/metrique/pull/204))

## [0.1.18](https://github.com/awslabs/metrique/compare/metrique-v0.1.17...metrique-v0.1.18) - 2026-02-14

### Other

- Add Debug derive to SetEntryDimensions ([#202](https://github.com/awslabs/metrique/pull/202))

## [0.1.17](https://github.com/awslabs/metrique/compare/metrique-v0.1.16...metrique-v0.1.17) - 2026-02-07

### Fixed

- Fix issues with `#[derive(Debug)]` on metrics entries ([#200](https://github.com/awslabs/metrique/pull/200))

## [0.1.16](https://github.com/awslabs/metrique/compare/metrique-v0.1.15...metrique-v0.1.16) - 2026-02-01

### Added

- impl Debug for Slot, SlotGuard, and AppendAndCloseOnDrop ([#194](https://github.com/awslabs/metrique/pull/194))

- Add `set_test_sink_on_current_tokio_runtime` to simplify testing with Tokio ([#193](https://github.com/awslabs/metrique/pull/193))

### Other

## [0.1.15](https://github.com/awslabs/metrique/compare/metrique-v0.1.14...metrique-v0.1.15) - 2026-01-16

### Fixes 

- Fix docs.rs build, add docs.rs build check script and CI job ([#188](https://github.com/awslabs/metrique/pull/188))

## [0.1.14](https://github.com/awslabs/metrique/compare/metrique-v0.1.13...metrique-v0.1.14) - 2026-01-15

### Added

- Add support for `#[aggregate]` and aggregation ([#158](https://github.com/awslabs/metrique/pull/158)). This is a major new feature—you can find lots of docs and examples in the `metrique-aggregation` package. `#[aggregate]` allows you to take your existing unit-of-work metrics and aggregate them, potentially across multiple different sets of dimensions.

```rust
#[aggregate]
#[metrics]
struct BackendCall {
    #[aggregate(strategy = Sum)]
    requests_made: usize,

    #[aggregate(strategy = Histogram<Duration>)]
    #[metrics(unit = Millisecond)]
    latency: Duration,

    #[aggregate(strategy = Sum)]
    errors: u64,
}
```

### Other

- Enable rustdoc-scrape-examples for docs.rs ([#181](https://github.com/awslabs/metrique/pull/181))
- remove vestigial test sink .as_u64() / add_f64() calls ([#171](https://github.com/awslabs/metrique/pull/171))

## [0.1.13](https://github.com/awslabs/metrique/compare/metrique-v0.1.12...metrique-v0.1.13) - 2026-01-10

### Added

- Add support for lifetimes with `#[metrics]` ([#169](https://github.com/awslabs/metrique/pull/169))

- Add support for entry enums ([#156](https://github.com/awslabs/metrique/pull/156))

Entry enum example:
```rust
#[metrics(tag(name = "Operation"), subfield)]
enum OperationMetrics {
    Read(#[metrics(flatten)] ReadMetrics),
    Delete {
        key_count: usize,
    },
}

#[metrics(rename_all = "PascalCase")]
struct MyMetrics {
  operation: MyOperationMetrics,
  success: bool, // this could be an enum too, if you wanted detailed success/failure metrics!
  request_id: String,
}

#[metrics(subfield)]
struct ReadMetrics {
  files_read: usize
}

// you would normally compose this gradually, and append on drop
let a_metric = RequestMetrics {
  success: true,
  request_id: "my_request".to_string(),
  operation: OperationMetrics::Delete { key_count: 5 }
};
// Values: { "RequestId": "my_request", "Operation": "Delete" }
// Metrics: { "Success": 1, "KeyCount": 5 }
```

- [more information on entry enums](https://docs.rs/metrique/latest/metrique/unit_of_work/attr.metrics.html#enums)
- [longer-form entry enum example](metrique/examples/enums.rs)



## [0.1.12](https://github.com/awslabs/metrique/compare/metrique-v0.1.11...metrique-v0.1.12) - 2026-01-06

### Added

- [**breaking**] Add MetricMap wrapper for better error messages in test_util ([#157](https://github.com/awslabs/metrique/pull/157)). The change is technically a breaking change since it alters the type of a public API, however, it is 
  very unlikely to break actual code.

### Fixed

- Add scaling factor to ExponentialAggregationStrategy. This improves storage resolution for durations <1ms and numeric values <1. ([#148](https://github.com/awslabs/metrique/pull/148))

### Other

- [macros] Reorganization, CloseValue diagnostic improvement ([#162](https://github.com/awslabs/metrique/pull/162))
- *(docs)* clarify that you can also bring your own format with the Format trait ([#98](https://github.com/awslabs/metrique/pull/98))

## [0.1.11](https://github.com/awslabs/metrique/compare/metrique-v0.1.10...metrique-v0.1.11) - 2025-12-19

### Breaking Changes

- forbid `.` in non-exact prefixes ([#138](https://github.com/awslabs/metrique/pull/138))
- forbid root-level prefixes that do not end with a delimiter ([#138](https://github.com/awslabs/metrique/pull/138))

## [0.1.10](https://github.com/awslabs/metrique/compare/metrique-v0.1.9...metrique-v0.1.10) - 2025-12-15

### Added

- generate docs for guard and handle types ([#134](https://github.com/awslabs/metrique/pull/134))

### Other

- Update MSRV to 1.89, darling to 0.23 ([#135](https://github.com/awslabs/metrique/pull/135))
- Add support for sampling, improve docs ([#133](https://github.com/awslabs/metrique/pull/133))
- add examples for WithDimensions, clean up metrics docs ([#132](https://github.com/awslabs/metrique/pull/132))

## [0.1.9](https://github.com/arielb1/metrique-fork/compare/metrique-v0.1.8...metrique-v0.1.9) - 2025-12-04

### Added

- show useful error information on validation error with no tracing ([#129](https://github.com/awslabs/metrique/pull/129))

## [0.1.8](https://github.com/awslabs/metrique/compare/metrique-v0.1.7...metrique-v0.1.8) - 2025-11-23

### Other

- support older versions of Tokio (from Tokio 1.38) ([#126](https://github.com/awslabs/metrique/pull/126))
- declare MSRV for all crates ([#126](https://github.com/awslabs/metrique/pull/126))

## [0.1.7](https://github.com/awslabs/metrique/compare/metrique-v0.1.6...metrique-v0.1.7) - 2025-11-12

### Added

- implement `#[metrics(explicit_prefix)]` which is not inflected ([#122](https://github.com/awslabs/metrique/pull/122))

### Fixed

- Timer::stop should be idempotent ([#115](https://github.com/awslabs/metrique/pull/115))
- add track_caller to GlobalEntrySink::sink ([#123](https://github.com/awslabs/metrique/pull/123))

### Other

- improve documentation (several PRs)
- replace doc_auto_cfg with doc_cfg ([#111](https://github.com/awslabs/metrique/pull/111))

### Breaking changes

- reserve `ForceFlushGuard: !Unpin` ([#119](https://github.com/awslabs/metrique/pull/119))

## [0.1.6](https://github.com/awslabs/metrique/compare/metrique-v0.1.5...metrique-v0.1.6) - 2025-09-19

### Added

- *(emf)* allow selecting a log group name ([#107](https://github.com/awslabs/metrique/pull/107))
- *(test-util)* derive Clone and Debug for TestEntrySink ([#92](https://github.com/awslabs/metrique/pull/92))

### Fixed

- *(docs)* properly set global dimension in emf module docs ([#97](https://github.com/awslabs/metrique/pull/97))

### Other

- Add "why" section to the README ([#101](https://github.com/awslabs/metrique/pull/101))
- *(macro)* minor field description enhancement ([#96](https://github.com/awslabs/metrique/pull/96))

## `metrique-service-metrics` - [0.1.5](https://github.com/awslabs/metrique/compare/metrique-service-metrics-v0.1.4...metrique-service-metrics-v0.1.5) - 2025-08-25

### Fixes
- allow `metrique::writer::Entry` to work without a metrique-writer import
- make `metrique/test-util` depend on `metrique-metricsrs/test-util`

## `metrique-core` - [0.1.5](https://github.com/arielb1/metrique-fork/compare/metrique-core-v0.1.4...metrique-core-v0.1.5) - 2025-08-20

### Added
- Added DevNullSink ([#85](https://github.com/awslabs/metrique/commit/c5d6c19ac4d48a80523ea34c015b1baf9d762714)),
  which is an EntrySink that drops all entries.

### Breaking Changes
- moved `metrique_writer::metrics` to `metrique_metricsrs` / `metrique::metrics_rs` ([#88](https://github.com/awslabs/metrique/pull/88))
- Changed the `metrics` API to support multiple metrics.rs versions. You will need to pass
  `dyn metrics::Recorder` type parameters to enable detecting the right metrics.rs version - see
  the function docs for more details. ([#86](https://github.com/awslabs/metrique/commit/057ad73fb7a2f0989c9fd74c55b9596611ba05a0)).
- Changed `FlushWait` to be `Send + Sync`, which will break if you called `FlushWait::from_future`
  with a future that is not `Send + Sync`.

### Other
- updated the following local packages: metrique-writer-core

## `metrique` - 0.1.4

### Added
- Add support for prefixes to flattened fields ([#65](https://github.com/awslabs/metrique/pull/65)). This enables patterns like:
  ```rust
  #[metrics]
  struct RequestMetrics {
      #[metrics(flatten, prefix = "a_")]
      operation_a: OperationMetrics,
      #[metrics(flatten, prefix = "b_")]
      operation_b: OperationMetrics,
  }

- `metrique` now re-exports `metrique-writer` behind the `metrique::writer` module. This removes the need to add a separate dependency on `metrique_writer`. ([#76](https://github.com/awslabs/metrique/pull/76))
- Added an `emit` method on `Instrumented`

## `metrique-writer` - [0.1.4](https://github.com/awslabs/metrique/compare/metrique-writer-v0.1.3...metrique-writer-v0.1.4) - 2025-08-13

### Other
- Reexport metrique_writer from metrique ([#76](https://github.com/awslabs/metrique/pull/76))
- Make metrique-writer enable metrique-writer-core test-util ([#80](https://github.com/awslabs/metrique/pull/80))
- add docsrs cfg and clean docs ([#73](https://github.com/awslabs/metrique/pull/73))

## `metrique-writer-macro` - [0.1.1](https://github.com/awslabs/metrique/compare/metrique-writer-macro-v0.1.0...metrique-writer-macro-v0.1.1) - 2025-08-13

### Other
- Reexport metrique_writer from metrique ([#76](https://github.com/awslabs/metrique/pull/76))
- add docsrs cfg and clean docs ([#73](https://github.com/awslabs/metrique/pull/73))

## `metrique-macro` - [0.1.2](https://github.com/awslabs/metrique/compare/metrique-macro-v0.1.1...metrique-macro-v0.1.2) - 2025-08-13

### Other
- Reexport metrique_writer from metrique ([#76](https://github.com/awslabs/metrique/pull/76))
- Add support for prefixes to flattened fields ([#65](https://github.com/awslabs/metrique/pull/65))
- add docsrs cfg and clean docs ([#73](https://github.com/awslabs/metrique/pull/73))

## `metrique-core` - [0.1.4](https://github.com/awslabs/metrique/compare/metrique-core-v0.1.3...metrique-core-v0.1.4) - 2025-08-13

### Other
- Reexport metrique_writer from metrique ([#76](https://github.com/awslabs/metrique/pull/76))
- Add support for prefixes to flattened fields ([#65](https://github.com/awslabs/metrique/pull/65))
- add docsrs cfg and clean docs ([#73](https://github.com/awslabs/metrique/pull/73))

## `metrique-writer-core` - [0.1.4](https://github.com/awslabs/metrique/compare/metrique-writer-core-v0.1.3...metrique-writer-core-v0.1.4) - 2025-08-13

### Fixed
- try to fix rustdoc ([#78](https://github.com/awslabs/metrique/pull/78))

### Other
- Reexport metrique_writer from metrique ([#76](https://github.com/awslabs/metrique/pull/76))
- add docsrs cfg and clean docs ([#73](https://github.com/awslabs/metrique/pull/73))

## [0.1.3](https://github.com/awslabs/metrique/compare/metrique-core-v0.1.2...metrique-core-v0.1.3) - 2025-08-12

### Added

- Added global `metrique::ServiceMetrics` entry sink

### Breaking Fixes

- mark ThreadLocalTestSinkGuard as !Send + !Sync

## [0.1.2](https://github.com/arielb1/metrique-fork/compare/metrique-core-v0.1.1...metrique-core-v0.1.2) - 2025-08-06

### Added

- update the reporters for metrics.rs to accept `AnyEntrySink` as well as `impl EntryIoStream`

### Fixes

- fixed a bug in the macro-generated doctests of `global_entry_sink`

## [0.1.1](https://github.com/awslabs/metrique/compare/metrique-writer-core-v0.1.0...metrique-writer-core-v0.1.1) - 2025-08-05

### Added

- allow `WithDimensions` and `ForceFlag` support for entries
- breaking change: clean up `CloseValue`/`CloseValueRef`. If you previously implemented `CloseValueRef`, you should now implement `CloseValue for &'_ T`
- separate `#[metrics(no_close)]` from `#[metrics(flatten_entry)]`.
  The old `#[metrics(flatten_entry)]` is now `#[metrics(flatten_entry, no_close)]`.
- allow using `ForceFlag` for `CloseValue`. This allows setting things like `emf::HighResolution<Value>`
- support `#[metrics(value)]` and `#[metrics(value(string))]`. These reduce one of the main reasons to implement `CloseValue` directly: using a enum as a string value in your metric:
    ```rust
    #[metric(value(string))]
    enum ActionType {
      Create,
      Update,
      Delete
    }
    ```
