This mode provides a few [`metrics::Recorder`]s that can be used for emitting metrics
via metrique-writer. This includes [`MetricReporter`]  that is designed for use in EC2/Fargate,
[`lambda_reporter`] that is designed for use in Lambda, and [`capture`] that is
designed for use in unit tests.

See the linked documentation pages for examples.

This allows capturing metrics emitted via the metrics.rs facade into metrique.

This crate supports multiple metrics.rs versions with a single `metrique-metricsrs`
major version. Enable the feature for the `metrics.rs` version you use, `metrics-rs-024`
or `metrics-rs-025`, and pass the version via a `dyn metrics::Recorder` "witness".
The two features are mutually exclusive: enabling both is a compile error.

For example, enable this in your `Cargo.toml`:

```toml
[dependencies]
...
metrique-metricsrs = { version = "0.1", features = ["metrics-rs-024"] }
```

Then in your main code, for example:

```rust,no_run
# #[cfg(feature = "metrics-rs-024")] use metrics_024 as metrics;
# #[cfg(feature = "metrics-rs-025")] use metrics_025 as metrics;
use metrique_metricsrs::MetricReporter;
use metrique_writer::{Entry, EntryIoStream, FormatExt, EntryIoStreamExt};
use metrique_writer_format_emf::Emf;
use tracing_appender::rolling::{RollingFileAppender, Rotation};

let log_dir = std::path::PathBuf::from("example");
let logger = MetricReporter::builder()
    .metrics_rs_version::<dyn metrics::Recorder>()
    .metrics_io_stream(Emf::all_validations("MyNS".to_string(),
        vec![vec![], vec!["service".to_string()]]).output_to_makewriter(
            RollingFileAppender::new(Rotation::HOURLY, &log_dir, "metric_log.log")
        )
    )
    .build_and_install();
```

Applications should choose the metrics.rs version. Libraries that use this crate should
expose their own `metrics-rs-024` / `metrics-rs-025` features that forward to these ones,
so they don't select a version on their application's behalf.

With `metrics-rs-025`, keys with a repeated label key compare equal when their labels differ
only in order, following [metrics 0.25](https://github.com/metrics-rs/metrics/blob/metrics-v0.25.0/metrics/RELEASES.md#0250---2026-11-30).

[`metrics::Recorder`]: https://docs.rs/metrics/latest/metrics/trait.Recorder.html
[`MetricReporter`]: https://docs.rs/metrique-metricsrs/latest/metrique_metricsrs/struct.MetricReporter.html
[`lambda_reporter`]: https://docs.rs/metrique-metricsrs/latest/metrique_metricsrs/lambda_reporter/
[`capture`]: https://docs.rs/metrique-metricsrs/latest/metrique_metricsrs/capture/