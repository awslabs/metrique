# RFC: Recording panics as metrics

> Status: RFC, docs only. No code has been written yet.
>
> Applies to: `metrique-util`

This RFC proposes a `panic-metrics` feature for `metrique-util`. It turns a
panic into a metrics entry and writes that entry to the sink the application
already uses. An application can let the feature set the panic hook, or call
it from a hook it owns. It does not decide what the process does after a panic.

## Why this feature and What this feature does

By default, Rust prints a panic to stderr and nothing else. A service that wants
visibility on panics has to turn each one into a metric. There are two things to
get right. First, the metric has to be written to the sink and flushed from
inside the panic hook. After the hook returns, the thread unwinds or the process
aborts, and a sink that has not been flushed by then can lose the entry. Second,
the flush must have a time limit. If the sink is slow or stuck, the panicking
thread would otherwise wait forever and never finish.

This feature gives the application a `PanicRecorder`. The recorder builds a
`PanicMetrics` entry from the panic, appends it to the sink, and waits for the
sink to flush, up to a time limit. The application can call the recorder from
its own panic hook, or ask the recorder to install a hook that does it.

## Terminology

This RFC introduces these new items.

- `PanicRecorder`: records panics as metrics. It holds the sink and the
  settings. It has two ways to run: `record`, which an application calls from
  its own panic hook, and `install`, which sets a hook that does this and then
  calls the previous hook.
- `PanicRecorderBuilder`: builds a `PanicRecorder`. It sets the sink, the flush
  time limit, whether to keep the panic message, and the fixed fields of the
  entry.
- `PanicRecorderError`: the error `PanicRecorderBuilder::build` returns when it
  cannot make a recorder, such as when no sink was set.
- `PanicMetrics`: a metrics struct for one panic. This is what ends up in the
  sink.
- `PanicMessage`: an enum that sets whether the panic message is recorded, and
  how many characters of it are kept.

## Using this feature

The shortest form uses `ServiceMetrics`, the global sink that metrique provides,
with the default settings.

```rust
use metrique_util::panic_metrics::PanicRecorder;

PanicRecorder::default().install();
```

The sink is looked up when a panic happens, so this can run before or after
`ServiceMetrics` is attached. When a panic happens, the recorder calls
`try_sink` on the global. If nothing is attached, it drops the entry and logs a
warning through `tracing`.

To use a different sink, build a recorder with the sink your application already writes its other
metrics to, then call `install`. The recorder sets a panic hook that records the
panic (via `record`) and then chains the hook that was set before it.

```rust
use metrique_util::panic_metrics::PanicRecorder;

PanicRecorder::builder()
    .sink(my_sink.boxed())
    .build()?
    .install();
```

If your application attaches its sink to a different global, use
`.global_sink::<MyGlobal>()` instead of `.sink(..)`. The sink is looked up
when a panic happens, so the recorder can be built before or after the sink is
attached.

If your application sets its own panic hook, call `record` from it instead of
`install`. You choose the order against your other work.

```rust
let recorder = PanicRecorder::builder().sink(my_sink.boxed()).build()?;

let previous = std::panic::take_hook();
std::panic::set_hook(Box::new(move |info| {
    recorder.record(info);
    previous(info);
}));
```

## How a panic becomes an entry

```
panic!()
   |
   v
the panic hook (set by `install`, or your own)
   |-- recorder.record(info)
   |      |-- build a PanicMetrics entry from the hook info
   |      |-- append the entry to the sink
   |      |-- wait for the flush, up to the flush timeout
   |-- the previous panic hook, or your other work
   v
the hook returns, then Rust unwinds the panicking thread's stack
(or, with `panic = "abort"`, ends the process)
```

When a panic happens, Rust calls the function registered with `std::panic::set_hook`. 
It gives that function one argument, a [`PanicHookInfo`](https://doc.rust-lang.org/std/panic/struct.PanicHookInfo.html)
from the standard library. It holds where the panic happened and its message.
This is the `info` in the examples above, and `record` reads the entry's fields
from it.

The panic hook runs on the thread that panicked, so `record` runs there too. If the sink is slow or stuck, that thread waits at most the flush timeout.

With `panic = "abort"`, the hook still runs before the process aborts, so the
entry can be written. The flush must finish inside the hook, because nothing
runs afterward.

## What is in the entry

`PanicMetrics` is a metrics struct. It is marked `#[metrics]`, so metrique
can turn it into an entry and write it to a sink like any other.

`PanicCount` is the metric. Every other field is a property, so it can be
searched in logs without adding metric cardinality. This holds in any format.

In EMF, the entry also has one dimension, by default `Operation` with the value
`Panic`. Both the name and the value can be changed with
`PanicRecorderBuilder::dimension`. A dimension is a field whose name is also
listed under `Dimensions`, as in the example below. Other formats ignore the
dimension and write `Operation` as a plain property.

The fields in v1 are `PanicCount` (always 1), `Location` (file, line, column),
`Thread` (the thread name, if it has one) and `Message` (the panic message,
cut to a maximum length). Only the panic message is recorded. There is no
backtrace in v1.

An entry written as EMF looks like this:

```json
{
  "_aws": {
    "CloudWatchMetrics": [
      {
        "Namespace": "MyService",
        "Dimensions": [["Operation"]],
        "Metrics": [{ "Name": "PanicCount" }]
      }
    ],
    "Timestamp": 1797281675979
  },
  "PanicCount": 1,
  "Operation": "Panic",
  "Location": "src/main.rs:10:5",
  "Thread": "main",
  "Message": "boom"
}
```

The dimension is set as entry configuration at run time, and it does not need
the `emf` feature. With a format other than EMF, the entry has the same fields
and the dimension setting is ignored.

## Adding your own fields

There are two ways to add fields to the panic entry.

For fields that are the same on every panic, such as the deployment stage, use
`static_field` on the builder. The field is written on every entry as a
property.

```rust
PanicRecorder::builder()
    .sink(my_sink.boxed())
    .static_field("Stage", "prod")
    .build()?
    .install();
```

For fields that depend on the application's own types, build the entry yourself.
`PanicMetrics` can be flattened into your own metrics struct with
`#[metrics(flatten)]`, like any other metrics struct. Your struct then owns the
entry, and you append it to the sink as usual. `PanicMetrics::from_hook_info`
fills in the fields from the panic.

```rust
#[metrics(rename_all = "PascalCase")]
struct MyPanicMetrics {
    request_kind: &'static str,
    #[metrics(flatten)]
    panic: PanicMetrics,
}
```

## Flush timeouts

`record` starts the flush with the sink's `flush_async`, and waits for it on a
helper thread, up to the time limit. The helper thread waits on the future with
a small blocking wait built on the standard library (`std::task::Wake` and
`std::thread::park`), so this needs no async runtime and also works on a tokio
worker thread. The helper thread is
started with `std::thread::Builder::spawn`, which returns an error instead of
panicking. If it cannot start, `record` skips the wait.

If the sink does not flush within the time limit, the panicking thread stops
waiting and carries on. The entry may be lost. When this happens the recorder
logs a warning through `tracing`, so that lost panic entries are visible.

## Enabling the feature

Enable the `panic-metrics` feature on `metrique-util`:

```toml
[dependencies]
metrique-util = { version = "...", features = ["panic-metrics"] }
```

The feature pulls in `metrique` with its `service-metrics` feature, for
`ServiceMetrics` in `PanicRecorder::default()`, and `tracing`, for the warnings.
Both are already optional dependencies of `metrique-util`. The flush wait uses
only the standard library.

## Proposed API

```rust
/// Records panics as metrics entries on a sink.
///
/// Build one with `PanicRecorder::builder()`.
pub struct PanicRecorder { /* private fields */ }

impl Default for PanicRecorder {
    /// A recorder that writes to the global `ServiceMetrics` sink, with the
    /// default settings. It never fails. When a panic happens it calls
    /// `ServiceMetrics::try_sink`, and drops the entry with a `tracing` warning
    /// if no sink is attached.
    fn default() -> Self;
}

impl PanicRecorder {
    /// Start building a recorder. Set a sink with `sink` or `global_sink`, change
    /// any other settings, then call `build`.
    pub fn builder() -> PanicRecorderBuilder;

    /// Record one panic: build an entry from `info`, append it to the sink, and
    /// wait for the sink to flush, up to the flush timeout.
    /// Call this from your own panic hook.
    pub fn record(&self, info: &PanicHookInfo<'_>);

    /// Set a panic hook that calls `record`, then calls the hook that was set
    /// before this one. Call it once, early in `main`. Each call adds another
    /// hook, so calling it twice records each panic twice.
    pub fn install(self);
}

/// Settings for a `PanicRecorder`.
///
/// Defaults: wait up to 2 seconds for the flush, keep the first 512 characters
/// of the panic message, and use the dimension `Operation` with the value
/// `Panic`. A sink is required.
pub struct PanicRecorderBuilder { /* private */ }

impl PanicRecorderBuilder {
    /// The sink to write panic entries to. Use the sink your application
    /// already writes its other metrics to.
    pub fn sink(self, sink: BoxEntrySink) -> Self;

    /// Use a global sink, such as `ServiceMetrics`. The recorder calls
    /// `G::try_sink` when a panic happens, and drops the entry with a `tracing`
    /// warning if no sink is attached.
    pub fn global_sink<G: AttachGlobalEntrySink>(self) -> Self;

    /// How long the panicking thread waits for the sink to flush.
    /// Default 2 seconds. `Duration::ZERO` does not wait.
    pub fn flush_timeout(self, timeout: Duration) -> Self;

    /// Whether the panic message is recorded, and how much of it.
    /// This is only the message passed to `panic!`, not a backtrace.
    /// Default `PanicMessage::include_chars(512)`.
    pub fn message_capture(self, message: PanicMessage) -> Self;

    /// The entry's one dimension, with this name and value.
    /// Default `("Operation", "Panic")`.
    pub fn dimension(self, name: impl Into<String>, value: impl Into<String>) -> Self;

    /// A property written on every entry, with a fixed value that is chosen
    /// when the recorder is built. Use it for values such as the deployment stage.
    pub fn static_field(self, name: impl Into<String>, value: impl Into<String>) -> Self;

    /// Finish building. Returns an error if no sink was set, so the caller can
    /// handle it at startup. A `global_sink` counts as set, even if nothing is
    /// attached to it yet.
    pub fn build(self) -> Result<PanicRecorder, PanicRecorderError>;
}

/// Why a `PanicRecorder` could not be built.
#[non_exhaustive]
pub enum PanicRecorderError {
    /// No sink was set. Call `sink` or `global_sink` on the builder.
    MissingSink,
}

/// Whether to record the panic message.
///
/// A message can quote the data being processed, so applications that handle
/// sensitive data can leave it out.
#[non_exhaustive]
pub enum PanicMessage { /* Include { max_chars }, Omit */ }
impl PanicMessage {
    /// Record the panic message, cut to at most `max_chars` characters.
    pub fn include_chars(max_chars: usize) -> Self;

    /// Leave the panic message out of the entry.
    pub fn omit() -> Self;
}

/// The metrics entry for one panic.
///
/// Fields: `PanicCount` (always 1), `Location` (file, line and column),
/// `Thread` (the thread name, if it has one) and `Message` (the panic message).
/// The recorder's dimension and fixed fields are added to every entry.
#[metrics(rename_all = "PascalCase")]
pub struct PanicMetrics { /* the dimension and static fields are carried as entry configuration */ }
impl PanicMetrics {
    /// Build the entry for one panic from the hook's `info`, using the settings
    /// of `recorder`. Use this to flatten the entry into your own metrics struct.
    pub fn from_hook_info(info: &PanicHookInfo<'_>, recorder: &PanicRecorder) -> Self;
}
```

`PanicMessage` follows the workspace guidance for public enums: it is
`#[non_exhaustive]` and built through constructors, so new settings can be added
later without breaking callers.

## Why there is both `record` and `install`

Most applications want one call, so `install` sets the hook and chains to the
previous one. This avoids the easy mistakes: forgetting to call the previous
hook, or calling it before the entry is written.

Some applications already own their panic hook and want to choose the order, or
to do other work in it. For them, `record` is the same recording without the
hook. `install` is `record` plus `take_hook` and `set_hook`, so the two cannot
differ in what they write.

`install` takes `self` and returns nothing. The standard library cannot remove a
hook once another has been set after it, so v1 has no handle with enable and
disable calls. An application that needs to stop reporting can use `record` from
its own hook.

## Left for later

These were considered and left out of v1 to keep the first version small. Each
can be added without changing the API above.

- More fields: thread id, process id, panic ordinal, whether the panic came from
  the application or a dependency, and the panic payload kind.
- A `TaskMeta` struct for runtime-specific fields such as the tokio task id,
  behind a `panic-metrics-tokio` feature, so they are grouped and need not live
  on `PanicMetrics` directly.
- Backtrace capture, with a size cap.
- A rate limit and a grouping fingerprint for panic loops.
- Integrations with tower.
- Test helpers for capturing panic entries.

Panics that stop the process without calling the hook are not covered, such as
stack overflows, out-of-memory kills, and errors returned from `main`.
