# RFC: Recording panics as metrics

> Status: implemented in `metrique-util` behind the `panic-metrics` feature.
>
> Applies to: `metrique-util`

This RFC proposes a `panic-metrics` feature for `metrique-util`. It turns a
panic into a metrics entry and writes that entry to the sink the application
already uses. The feature sets the panic hook, and an application with its own
hook wraps it. It does not decide what the process does after a panic.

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
  its own panic hook, and `install_global_panic_hook`, which sets a hook that does this and then
  calls the previous hook.
- `PanicRecorderBuilder`: builds a `PanicRecorder` for a given sink. It sets
  the flush time limit, whether to keep the panic message, the case style of
  the field names, and the fixed fields of the entry.
- `PanicRecorderError`: the error `static_field` and `dimension` return when a
  field name is empty, already used, or a built-in field name, and that
  `flush_timeout` returns when the timeout is zero with `panic = "abort"`.
- `PanicMetrics`: a metrics struct for one panic. This is what ends up in the
  sink.
- `PanicMessage`: an enum that sets whether the panic message is recorded, and
  how many characters of it are kept.

## Using this feature

Build a recorder with the sink your application already writes its other
metrics to, then call `install_global_panic_hook`. The recorder sets a panic hook that records the
panic (via `record`) and then chains the hook that was set before it. There is
no default sink, so the caller always names one.

```rust
use metrique_util::panic_metrics::PanicRecorder;

PanicRecorder::builder(my_sink.boxed())
    .build()
    .install_global_panic_hook();
```

To write to a global sink such as `ServiceMetrics`, start with
`PanicRecorder::lazy_builder(ServiceMetrics::try_sink)`. It wraps `try_sink`
in `BoxEntrySink::lazy`, which looks up the global each time an entry is
appended or flushed, so the recorder can be built before or after
`ServiceMetrics` is attached. If nothing is attached when a panic happens, the
entry is dropped. Applications do not need to know about `BoxEntrySink::lazy`.
This also steers them away from `PanicRecorder::builder(ServiceMetrics::sink())`,
which looks the sink up only once, when the recorder is built, and may panic if
nothing is attached yet.

```rust
use metrique::ServiceMetrics;
use metrique::writer::AttachGlobalEntrySink;
use metrique_util::panic_metrics::PanicRecorder;

PanicRecorder::lazy_builder(ServiceMetrics::try_sink)
    .build()
    .install_global_panic_hook();
```

If your application needs its own panic hook, call `install_global_panic_hook` first, then set
your hook and wrap the one `std::panic::take_hook` returns. That hook is the
recorder's: it records the panic, then calls the hook set before `install_global_panic_hook`.
Your wrapper decides whether its own work runs before or after it.

```rust
PanicRecorder::builder(my_sink.boxed()).build().install_global_panic_hook();

let recorder_hook = std::panic::take_hook();
std::panic::set_hook(Box::new(move |info| {
    // your work here, before or after
    recorder_hook(info);
}));
```

An application that does not want any earlier hook called can call `record`
from its own hook instead of `install_global_panic_hook`.

## How a panic becomes an entry

```
panic!()
   |
   v
the panic hook (set by `install_global_panic_hook`, or your own)
   |-- recorder.record(info)
   |      |-- build a PanicMetrics entry from the hook info
   |      |-- on a helper thread: append the entry, then flush the sink
   |      |-- wait for the helper thread, up to the flush timeout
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
searched in logs without adding metric cardinality. This holds in EMF, JSON and
`LocalFormat`. `metrique-otel` makes every string field an attribute, so there
each distinct value is a separate series.

In EMF, the entry also has one dimension, by default `Event` with the value
`Panic`. Both the name and the value can be changed with
`PanicRecorderBuilder::dimension`. The default is `Event` rather than
`Operation` because a panic is not an operation, and servers such as smithy-rs
already write the operation name under their own property. A dimension is a field whose name is also
listed under `Dimensions`, as in the example below. EMF adds it to each
dimension set the formatter is configured with, so `[["Service"]]` becomes
`[["Service", "Event"]]`. JSON and `LocalFormat` ignore the dimension and
write `Event` as a plain property. `metrique-otel` makes it an attribute, as
it does for every string field.

The fields in v1 are `PanicCount` (always 1), `Location` (file, line, column),
`Thread` (the thread name, if it has one) and `Message` (the panic message,
cut to a maximum length). Only the panic message is recorded. There is no
backtrace in v1. A panic whose payload is not a string, such as one from
`std::panic::panic_any`, has no `Message` field. These are the names with the
default name style, PascalCase. `PanicRecorderBuilder::name_style` sets another
style, and an entry that flattens `PanicMetrics` uses its own `rename_all`.
"Adding your own fields" covers field names in more detail.

An entry written as EMF looks like this:

```json
{
  "_aws": {
    "CloudWatchMetrics": [
      {
        "Namespace": "MyService",
        "Dimensions": [["Event"]],
        "Metrics": [{ "Name": "PanicCount" }]
      }
    ],
    "Timestamp": 1797281675979
  },
  "PanicCount": 1,
  "Event": "Panic",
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
property. `static_field` and `dimension` check the name when they are called,
and return an error if it is empty, already used by another field, or a
built-in field name. So only code that adds fields handles that error, and
`build` cannot fail.

```rust
PanicRecorder::builder(my_sink.boxed())
    .static_field("Stage", "prod")?
    .build()
    .install_global_panic_hook();
```

For fields that depend on the application's own types, build the entry yourself.
`PanicMetrics` can be flattened into your own metrics struct with
`#[metrics(flatten)]`, like any other metrics struct. `PanicMetrics::from_hook_info`
fills in the fields from the panic. This path bypasses `record`, so you write
your own panic hook, append the entry, and do your own flush and timeout. The
parent struct must not set `emf::dimension_sets`, because the panic entry
already sets its dimension. If you only need fixed fields, use `static_field`
with `install_global_panic_hook` instead, which needs no custom hook.

```rust
#[metrics(rename_all = "PascalCase")]
struct MyPanicMetrics {
    request_kind: &'static str,
    #[metrics(flatten)]
    panic: PanicMetrics,
}
```

The built-in fields are `panic_count`, `location`, `thread` and `message` in
Rust. `PanicMetrics` sets no `rename_all`, following metrique's guidance for
libraries, so their names are written in the case style of the entry. `record`
uses the recorder's name style, which `PanicRecorderBuilder::name_style` sets
and which is PascalCase by default. An entry that flattens `PanicMetrics` uses
its own `rename_all`, and a `prefix` in `#[metrics(flatten, prefix = "...")]`
is added to the built-in names. The tokio and sysinfo reporters in
metrique-util also take a `MetricNameStyle`, and they default to the Rust
names. The recorder defaults to PascalCase instead because its default
dimension, `Event`, is not renamed, so PascalCase keeps the default entry in
one style.

Names passed to `static_field` and `dimension` are written exactly as given.
The name style, `rename_all` and `prefix` only rename fields that the
`#[metrics]` macro sees at compile time, and these names are chosen at run
time. So write them in the case you want in the output, and include any prefix
in the name itself. `static_field` and `dimension` reject a name that matches
a built-in field name in any case style, ignoring case, `_` and `-`, so the
two cannot clash however the entry is renamed. The check does not depend on
the order of the builder calls or on the name style.

## Flush timeouts

`record` builds the entry on the panicking thread, then hands it to a helper
thread. The helper thread appends the entry, starts the flush with the sink's
`flush_async`, and waits for it. The panicking thread waits for the helper
thread, up to the time limit.

Appending on the helper thread matters for sinks that take a lock, such as
`FlushImmediately`. That lock is not re-entrant. If the thread that panicked
already holds it, appending from the panic hook would deadlock. On the helper
thread, the append waits for the lock instead, and the panicking thread still
stops waiting at the time limit.

The helper thread waits on the flush future with a small blocking wait built on
the standard library (`std::task::Wake` and `std::thread::park_timeout`), so
this needs no async runtime and also works on a tokio worker thread. The wait
stops at the same deadline, so a stuck flush does not leave the helper thread
waiting forever. An `append` or a `poll` that blocks is not interrupted, so a
sink whose append or flush never returns still holds the helper thread. The
helper thread is started with `std::thread::Builder::spawn`, which returns an
error instead of panicking. If it cannot start, the entry is not recorded and a
warning is logged.

If the sink does not flush within the time limit, the panicking thread stops
waiting and carries on, and the entry may be lost. The recorder logs a warning
through `tracing`, so that lost panic entries are visible. It logs a different
warning if the flush itself panics. A panic on the helper thread is not
recorded, so a failing sink cannot cause a loop.

The helper thread has no async runtime, so a sink whose flush needs one may not
finish in time. With a flush timeout of `Duration::ZERO`, the helper thread
appends the entry but does not flush, and the panicking thread does not wait,
so the entry is lost if the process exits first. Zero is only useful when the
process survives the panic. With `panic = "abort"` the process always ends when
the hook returns, so `flush_timeout` rejects a zero timeout (detected with
`cfg!(panic = "abort")`). The check runs when the timeout is set, so `build`
cannot fail. It cannot be a compile error, because the timeout is a value the
program chooses at run time, for example from its configuration.

Each thread has at most one helper thread for a given recorder at a time. The
helper frees its slot once its append and flush return. If a thread panics
again while its previous helper is still running, for example because the
sink's `append` or flush is stuck, the new panic is not recorded and a warning
is logged. This keeps a tight loop of panics on a thread from starting an
unbounded number of helper threads. The slot is also held for a moment after a
flush misses the time limit, until its helper thread exits, so when the sink
cannot flush in time, panics that follow each other closely on one thread may
not all be recorded. Each recorder has its own slot, so a stuck sink on one
recorder does not stop another recorder from recording.

## Enabling the feature

Enable the `panic-metrics` feature on `metrique-util`:

```toml
[dependencies]
metrique-util = { version = "...", features = ["panic-metrics"] }
```

The feature pulls in `metrique` and `tracing`, for the warnings. Both are
already optional dependencies of `metrique-util`. The flush wait uses only the
standard library.

## API

```rust
/// Records panics as metrics entries on a sink.
///
/// Build one with `PanicRecorder::builder(sink)`, then call `install_global_panic_hook`.
pub struct PanicRecorder { /* private fields */ }

impl PanicRecorder {
    /// Start building a recorder that writes to `sink`. Use the sink your
    /// other metrics go to. For a global sink such as `ServiceMetrics`, use
    /// `lazy_builder` instead.
    pub fn builder(sink: BoxEntrySink) -> PanicRecorderBuilder;

    /// Start building a recorder for a global sink, such as
    /// `PanicRecorder::lazy_builder(ServiceMetrics::try_sink)`. This is
    /// `builder` with the sink wrapped in `BoxEntrySink::lazy`, so the sink is
    /// looked up each time an entry is written or flushed.
    pub fn lazy_builder(
        try_sink: impl Fn() -> Option<BoxEntrySink> + Send + Sync + 'static,
    ) -> PanicRecorderBuilder;

    /// Record one panic: build an entry from `info`, then append and flush it
    /// on a helper thread, waiting up to the flush timeout. Prefer `install_global_panic_hook`.
    /// Call this from your own hook only if you do not want any earlier hook
    /// called.
    pub fn record(&self, info: &PanicHookInfo<'_>);

    /// Set a panic hook that calls `record`, then the hook that was set before
    /// it. Call once, early in `main`. Each call adds a hook, so two calls
    /// record each panic twice. To add your own hook, wrap this one afterwards.
    pub fn install_global_panic_hook(self);
}

/// Settings for a `PanicRecorder`.
///
/// Defaults: 2 second flush timeout, first 512 characters of the message,
/// dimension `Event=Panic`, PascalCase field names.
pub struct PanicRecorderBuilder { /* private */ }

impl PanicRecorderBuilder {
    /// How long the panicking thread waits for the sink to flush.
    /// Default 2 seconds. `Duration::ZERO` appends without flushing or waiting.
    /// Fails if the timeout is zero and the program is built with
    /// `panic = "abort"`.
    pub fn flush_timeout(self, timeout: Duration) -> Result<Self, PanicRecorderError>;

    /// Whether the panic message is recorded, and how much of it.
    /// This is only the message passed to `panic!`, not a backtrace.
    /// Default `PanicMessage::include_chars(512)`.
    pub fn message_capture(self, message: PanicMessage) -> Self;

    /// The case style of the built-in field names that `record` writes.
    /// Default `MetricNameStyle::PascalCase`. The dimension and static field
    /// names are written as given.
    pub fn name_style(self, style: MetricNameStyle) -> Self;

    /// The entry's EMF dimension. Default `("Event", "Panic")`.
    /// Other formats write it as a string field. The name is written exactly
    /// as given; the name style, `rename_all` and `prefix` do not change it.
    /// Fails if the name is empty, already a static field, or a built-in field
    /// name in any case style. Calling it again replaces the dimension.
    pub fn dimension(
        self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<Self, PanicRecorderError>;

    /// A property written on every entry, with a fixed value that is chosen
    /// when the recorder is built. Use it for values such as the deployment stage.
    /// The name is written exactly as given; the name style, `rename_all` and
    /// `prefix` do not change it. Fails if the name is empty, already used by
    /// the dimension or another static field, or a built-in field name in any
    /// case style.
    pub fn static_field(
        self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<Self, PanicRecorderError>;

    /// Finish building. This cannot fail: each setting is checked when it is
    /// set.
    pub fn build(self) -> PanicRecorder;
}

/// Why a `PanicRecorderBuilder` setting was rejected.
#[non_exhaustive]
pub enum PanicRecorderError {
    /// A dimension or static field name is empty, already in use, or a
    /// built-in field name. Returned by `static_field` and `dimension`.
    #[non_exhaustive]
    InvalidFieldName { name: String },
    /// The flush timeout is zero and the program is built with
    /// `panic = "abort"`, so no panic would be recorded. Returned by
    /// `flush_timeout`.
    ZeroFlushTimeoutWithAbort,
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
/// Fields: `panic_count` (always 1), `location` (file, line and column),
/// `thread` (the thread name, if it has one) and `message` (the panic message).
/// Their names are written in the entry's case style: the recorder's name
/// style in `record`, or the `rename_all` of the entry it is flattened into.
/// The recorder's dimension and fixed fields are added to every entry. Their
/// names are written exactly as given and are not prefixed.
#[metrics]
pub struct PanicMetrics { /* the dimension and static fields are carried as entry configuration */ }
impl PanicMetrics {
    /// Build the entry for one panic from the hook's `info`, using the settings
    /// of `recorder`. It does not append or flush the entry; see "Adding your
    /// own fields".
    pub fn from_hook_info(info: &PanicHookInfo<'_>, recorder: &PanicRecorder) -> Self;
}
```

`PanicMessage` follows the workspace guidance for public enums: it is
`#[non_exhaustive]` and built through constructors, so new settings can be added
later without breaking callers.

## Why there is both `record` and `install_global_panic_hook`

Most applications want one call, so `install_global_panic_hook` sets the hook and chains to the
previous one. This avoids the easy mistakes: forgetting to call the previous
hook, or calling it before the entry is written.

Applications that need their own hook call `install_global_panic_hook` first and wrap the
recorder's hook, so they still choose the order of their own work. `record` is
for an application that does not want any earlier hook called. `install_global_panic_hook` is
`record` plus `take_hook` and `set_hook`, so the two cannot differ in what they
write.

`install_global_panic_hook` takes `self` and returns nothing. The standard library cannot remove a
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
