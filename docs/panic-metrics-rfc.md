# RFC: Recording panics as metrics

> Status: RFC, docs only. No code has been written yet.
>
> Applies to: `metrique-util`

This RFC proposes a `panic-metrics` feature for `metrique-util`. It turns a
panic into a metrics entry and writes that entry to the sink the application
already uses for its other metrics. It does not install a panic hook, and it
does not decide what the process does after a panic. The application owns its
hook and calls this feature from it.

## Why this feature and What this feature does

By default, Rust prints a panic to stderr and nothing else. A service that wants
visibility on panics has to turn each one into a metric. There are two things to
get right. First, the metric has to be written to the sink and flushed from
inside the panic hook. After the hook returns, the thread unwinds or the process
aborts, and a sink that has not been flushed by then can lose the entry. Second,
the flush must have a time limit. If the sink is slow or stuck, the panicking
thread would otherwise wait forever and never finish.

This feature gives the application one function to call from its own panic
hook. The function builds a `PanicMetrics` entry from the panic, appends it to
the sink, and waits for the sink to flush, up to a time limit.

## Terminology

This RFC introduces these new items.

- `record_panic`: the function an application calls from its panic hook. It
  builds the entry for one panic, appends it to the sink, and waits for the
  flush.
- `PanicMetrics`: a metrics struct for one panic. This is what ends up in the
  sink.
- `PanicReport`: plain data about one panic, read from the panic hook info. It
  does not depend on metrique and is not written to a sink by itself.
- `PanicMetricsConfig`: the settings for recording panics, such as the flush
  time limit and whether to keep the panic message.
- `PanicMessage`: an enum that sets whether the panic message is recorded, and
  how many characters of it are kept.

## Using this feature

Call `record_panic` from your panic hook, and pass it the sink your application
already writes its other metrics to.

```rust
use metrique_util::panic_metrics::{record_panic, PanicMetricsConfig};

let sink = my_sink.boxed();
let config = PanicMetricsConfig::default();

let previous = std::panic::take_hook();
std::panic::set_hook(Box::new(move |info| {
    record_panic(&sink, info, &config);
    previous(info);
}));
```

If your application attaches its sink to a global such as `ServiceMetrics`, pass
`ServiceMetrics::sink_or_discard()` instead of `my_sink.boxed()`. It looks the
sink up when a panic happens, so the hook can be set before or after the sink is
attached.

## How a panic becomes an entry

```
panic!()
   |
   v
your panic hook
   |-- record_panic
   |      |-- build a PanicReport from the hook info
   |      |-- turn it into a PanicMetrics entry
   |      |-- append the entry to the sink
   |      |-- wait for the flush, up to the flush timeout
   |-- your other work, such as calling the previous hook
   v
the hook returns, then Rust unwinds the panicking thread's stack
(or, with `panic = "abort"`, ends the process)
```

The panic hook runs on the thread that panicked, so `record_panic` runs there
too. If the sink is slow or stuck, that thread waits at most the flush timeout.

With `panic = "abort"`, the hook still runs before the process aborts, so the
entry can be written. The flush must finish inside the hook, because nothing
runs afterward.

## What is in the entry

`PanicMetrics` is a metrics struct. It is marked `#[metrics]`, which means
metrique can turn it into an entry and write it to a sink like any other. `PanicReport` is the
plain data about one panic that the entry is built from. It has no `#[metrics]`
attribute and is not written anywhere by itself.

The entry has one dimension, `Operation`, with the value `Panic`. Every other
field is a property, so it can be searched in logs without adding metric
cardinality.

The fields in v1 are `PanicCount` (always 1), `Location` (file, line, column),
`Thread` (the thread name, if it has one) and `Message` (the panic message,
cut to a maximum length).

## Proposed API

```rust
/// Record one panic as a metrics entry on `sink`.
///
/// Builds a `PanicMetrics` entry from `info`, appends it to `sink`, and waits
/// for the sink to flush, up to the configured flush timeout.
/// Call this from a panic hook.
pub fn record_panic(sink: &BoxEntrySink, info: &PanicHookInfo<'_>, config: &PanicMetricsConfig);

/// Settings for recording panics.
///
/// `PanicMetricsConfig::default()` waits up to 2 seconds for the flush and keeps
/// the first 512 characters of the panic message. Change a setting with the
/// `with_*` methods.
#[derive(Clone)]
pub struct PanicMetricsConfig { /* private */ }

impl PanicMetricsConfig {
    /// How long the panicking thread waits for the sink to flush.
    /// Default 2 seconds. `Duration::ZERO` does not wait.
    pub fn with_flush_timeout(self, timeout: Duration) -> Self;

    /// Whether the panic message is recorded. Default `PanicMessage::include(512)`.
    pub fn with_message(self, message: PanicMessage) -> Self;
}

/// Whether to record the panic message.
///
/// A message can quote the data being processed, so applications that handle
/// sensitive data can leave it out.
#[non_exhaustive]
pub enum PanicMessage { /* Include { max_chars }, Omit */ }
impl PanicMessage {
    pub fn include(max_chars: usize) -> Self;
    pub fn omit() -> Self;
}

/// The plain data about one panic.
#[non_exhaustive]
pub struct PanicReport { /* location, message, thread name */ }
impl PanicReport {
    pub fn from_hook_info(info: &PanicHookInfo<'_>, config: &PanicMetricsConfig) -> Self;
}

/// One entry per panic.
#[metrics(rename_all = "PascalCase", emf::dimension_sets = [["Operation"]])]
pub struct PanicMetrics { /* PanicCount, Location, Thread, Message */ }
impl PanicMetrics {
    pub fn from_report(report: &PanicReport) -> Self;
}
```

`record_panic` is what most applications need. `PanicReport` and `PanicMetrics`
are public for applications that want to do more. For example, an application
can build a `PanicMetrics` itself and put it inside its own metrics struct, to
add fields such as the deployment stage, then append that struct to the sink.

`PanicMessage` follows the workspace guidance for public enums: it is
`#[non_exhaustive]` and built through constructors, so new settings can be added
later without breaking callers.

## Why metrique-util does not install the panic hook

A process has one panic hook, and it belongs to the application. Setting it from
a library means the library decides the order against every other hook, and many
applications already set one. Keeping `set_hook` in the application leaves that
order, and any other work done in the hook, in the application's hands.

An installing function also has to offer more API. The standard library cannot
remove a hook once another has been set after it. A library that installs the
hook would need its own handle, enable and disable calls, and rules for chaining
to the previous hook. That is a lifecycle API to design, review and keep stable,
and it adds nothing to recording the metric.

The part that is easy to get wrong is the recording itself: building the entry,
appending it, and flushing within a time limit. That part is in `record_panic`.
The call to `set_hook` is a few lines of standard Rust.

## Left for later

These were considered and left out of v1 to keep the first version small. Each
can be added without changing the API above.

- A function that installs the hook and chains to the previous one.
- More fields: thread id, process id, panic ordinal, whether the panic came from
  the application or a dependency, and the panic payload kind.
- A `TaskMeta` struct for runtime-specific fields such as the tokio task id,
  behind a `panic-metrics-tokio` feature, so they are grouped and need not live
  on `PanicReport` directly.
- Backtrace capture, with a size cap.
- A rate limit and a grouping fingerprint for panic loops.
- Integrations with `tracing` and tower.
- Test helpers for capturing panic reports.

Panics that stop the process without calling the hook are not covered, such as
stack overflows, out-of-memory kills, and errors returned from `main`.
