#![cfg(feature = "panic-metrics")]

use std::panic::{PanicHookInfo, catch_unwind, panic_any, set_hook, take_hook};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, UNIX_EPOCH};

use metrique::CloseValue;
use metrique::emf::Emf;
use metrique::test_util::{TestEntry, TestEntrySink, test_entry_sink};
use metrique::unit_of_work::metrics;
use metrique::writer::format::Format;
use metrique::writer::sink::{FlushWait, global_entry_sink};
use metrique::writer::{
    AttachGlobalEntrySink, BoxEntry, BoxEntrySink, Entry, EntrySink, EntryWriter,
};
use metrique_util::MetricNameStyle;
use metrique_util::panic_metrics::{PanicMessage, PanicMetrics, PanicRecorder, PanicRecorderError};

const LOCATION: &str = "[location]";

// The panic hook is process-wide, so tests that set it run one at a time.
static HOOK: Mutex<()> = Mutex::new(());

fn hook_lock() -> MutexGuard<'static, ()> {
    HOOK.lock().unwrap_or_else(|e| e.into_inner())
}

fn with_hook(hook: impl Fn(&PanicHookInfo<'_>) + Send + Sync + 'static, body: impl FnOnce()) {
    let _guard = hook_lock();
    set_hook(Box::new(hook));
    body();
    drop(take_hook());
}

fn capture(recorder: PanicRecorder, body: impl FnOnce() + Send + 'static) -> PanicMetrics {
    let captured = Arc::new(Mutex::new(None));
    let slot = captured.clone();
    with_hook(
        move |info| *slot.lock().unwrap() = Some(PanicMetrics::from_hook_info(info, &recorder)),
        || {
            let _ = std::thread::Builder::new()
                .name("test".into())
                .spawn(body)
                .unwrap()
                .join();
        },
    );
    captured.lock().unwrap().take().expect("hook ran")
}

// Records one panic raised by `body`, on a thread named `test`, through `recorder`.
fn record_panic(recorder: PanicRecorder, body: impl FnOnce() + Send + 'static) {
    with_hook(
        move |info| recorder.record(info),
        || {
            let _ = std::thread::Builder::new()
                .name("test".into())
                .spawn(body)
                .unwrap()
                .join();
        },
    );
}

// Records one panic through `recorder`, which writes to `t`, and returns the entry.
fn recorded(
    t: &TestEntrySink,
    recorder: PanicRecorder,
    body: impl FnOnce() + Send + 'static,
) -> TestEntry {
    record_panic(recorder, body);
    t.inspector.entries().pop().expect("an entry")
}

// Formats each appended entry as EMF at a fixed timestamp.
#[derive(Clone, Default)]
struct EmfSink(Arc<Mutex<String>>);

impl EmfSink {
    fn text(&self) -> String {
        self.0.lock().unwrap().clone()
    }
}

impl EntrySink<BoxEntry> for EmfSink {
    fn append(&self, entry: BoxEntry) {
        let mut out = Vec::new();
        Emf::all_validations("Ns".to_owned(), vec![vec![]])
            .format(&AtEpoch(entry), &mut out)
            .unwrap();
        self.0
            .lock()
            .unwrap()
            .push_str(&String::from_utf8(out).unwrap());
    }

    fn flush_async(&self) -> FlushWait {
        FlushWait::ready()
    }
}

// Writes a fixed timestamp so EMF snapshots do not change between runs.
struct AtEpoch<E>(E);

impl<E: Entry> Entry for AtEpoch<E> {
    fn write<'a>(&'a self, writer: &mut impl EntryWriter<'a>) {
        writer.timestamp(UNIX_EPOCH);
        self.0.write(writer);
    }
}

fn emf<M: CloseValue<Closed: metrique::InflectableEntry>>(metrics: M) -> String {
    let mut out = Vec::new();
    Emf::all_validations("Ns".to_owned(), vec![vec![]])
        .format(
            &AtEpoch(metrique::RootEntry::new(metrics.close())),
            &mut out,
        )
        .unwrap();
    String::from_utf8(out).unwrap()
}

// Replaces the `file:line:column` value so snapshots do not change when lines move.
fn redact_location(out: &str) -> String {
    // Also matches `location`, `AppLocation` and `app_location`.
    let key = [r#"ocation":""#, r#"ocation: ""#]
        .into_iter()
        .find(|k| out.contains(k))
        .expect("location");
    let start = out.find(key).unwrap() + key.len();
    let end = start + out[start..].find('"').expect("end of location");
    let location = &out[start..end];
    assert!(location.contains("panic_metrics.rs"), "{location}");
    let mut parts = location.rsplitn(3, ':');
    assert!(parts.next().unwrap().parse::<u32>().is_ok(), "{location}");
    assert!(parts.next().unwrap().parse::<u32>().is_ok(), "{location}");
    out.replace(location, LOCATION)
}

fn entry_snapshot(e: &TestEntry) -> String {
    let mut out = String::new();
    for (name, value) in e
        .values
        .iter()
        .collect::<std::collections::BTreeMap<_, _>>()
    {
        out += &format!("{name}: \"{value}\"\n");
    }
    for (name, metric) in e
        .metrics
        .iter()
        .collect::<std::collections::BTreeMap<_, _>>()
    {
        out += &format!("{name}: {}\n", metric.as_u64());
    }
    redact_location(&out)
}

fn recorder(sink: &TestEntrySink) -> PanicRecorder {
    PanicRecorder::builder(sink.sink.clone()).build()
}

#[test]
fn install_records_the_panic_and_calls_the_previous_hook() {
    let _guard = hook_lock();
    static PREVIOUS: AtomicUsize = AtomicUsize::new(0);
    set_hook(Box::new(|_| {
        PREVIOUS.fetch_add(1, Ordering::SeqCst);
    }));
    let t = test_entry_sink();
    recorder(&t).install_global_panic_hook();

    let _ = std::thread::Builder::new()
        .name("worker-7".into())
        .spawn(|| panic!("boom"))
        .unwrap()
        .join();
    drop(take_hook());

    let entries = t.inspector.entries();
    assert_eq!(entries.len(), 1);
    insta::assert_snapshot!(entry_snapshot(&entries[0]));
    assert_eq!(PREVIOUS.load(Ordering::SeqCst), 1);
}

#[test]
fn app_hook_wraps_the_installed_recorder() {
    let _guard = hook_lock();
    static PREVIOUS: AtomicUsize = AtomicUsize::new(0);
    static ORDER: Mutex<Vec<&str>> = Mutex::new(Vec::new());
    ORDER.lock().unwrap().clear();
    set_hook(Box::new(|_| {
        PREVIOUS.fetch_add(1, Ordering::SeqCst);
        ORDER.lock().unwrap().push("previous");
    }));
    let t = test_entry_sink();
    recorder(&t).install_global_panic_hook();

    let recorder_hook = take_hook();
    set_hook(Box::new(move |info| {
        ORDER.lock().unwrap().push("app before");
        recorder_hook(info);
        ORDER.lock().unwrap().push("app after");
    }));

    let _ = catch_unwind(|| panic!("wrapped"));
    drop(take_hook());

    let entries = t.inspector.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].values["Message"], "wrapped");
    assert_eq!(PREVIOUS.load(Ordering::SeqCst), 1);
    assert_eq!(
        *ORDER.lock().unwrap(),
        ["app before", "previous", "app after"]
    );
}

#[test]
fn unnamed_thread_has_no_thread_field() {
    let t = test_entry_sink();
    let e = recorded(&t, recorder(&t), || {
        let _ = std::thread::spawn(|| panic!("boom")).join();
    });
    assert!(e.values.contains_key("Location"));
    assert!(!e.values.contains_key("Thread"));
}

#[test]
fn message_is_cut_or_left_out() {
    let t = test_entry_sink();
    let cut = PanicRecorder::builder(t.sink.clone())
        .message_capture(PanicMessage::include_chars(4))
        .build();
    let e = recorded(&t, cut, || panic!("boom and more"));
    assert_eq!(e.values["Message"], "boom");

    let default = recorded(&t, recorder(&t), || panic!("{}", "x".repeat(2000)));
    assert_eq!(default.values["Message"].chars().count(), 512);

    let omit = PanicRecorder::builder(t.sink.clone())
        .message_capture(PanicMessage::omit())
        .build();
    let e = recorded(&t, omit, || panic!("secret"));
    assert!(e.values.contains_key("Location"));
    assert!(!e.values.contains_key("Message"));

    let multibyte = PanicRecorder::builder(t.sink.clone())
        .message_capture(PanicMessage::include_chars(2))
        .build();
    let e = recorded(&t, multibyte, || panic!("héé"));
    assert_eq!(e.values["Message"], "hé");

    let e = recorded(&t, recorder(&t), || panic_any(42));
    assert!(e.values.contains_key("Location"));
    assert!(!e.values.contains_key("Message"));
}

#[test]
fn emf_has_one_dimension() {
    let out = EmfSink::default();
    let recorder = PanicRecorder::builder(BoxEntrySink::new(out.clone())).build();
    record_panic(recorder, || panic!("boom"));
    insta::assert_snapshot!(redact_location(&out.text()));
}

#[test]
fn emf_with_custom_dimension_and_static_fields() {
    let out = EmfSink::default();
    let custom = PanicRecorder::builder(BoxEntrySink::new(out.clone()))
        .dimension("Component", "Worker")
        .unwrap()
        .static_field("Stage", "prod")
        .unwrap()
        .static_field("Region", "us-east-1")
        .unwrap()
        .build();
    record_panic(custom, || panic!("boom"));
    insta::assert_snapshot!(redact_location(&out.text()));
}

#[test]
fn name_style_sets_the_built_in_names() {
    let t = test_entry_sink();
    let mut out = String::new();
    for style in [
        MetricNameStyle::PascalCase,
        MetricNameStyle::SnakeCase,
        MetricNameStyle::KebabCase,
        MetricNameStyle::Identity,
    ] {
        let styled = PanicRecorder::builder(t.sink.clone())
            .name_style(style)
            .static_field("stage", "prod")
            .unwrap()
            .build();
        let e = recorded(&t, styled, || panic!("boom"));
        out += &format!("== {style:?}\n{}", entry_snapshot(&e));
    }
    insta::assert_snapshot!(out);
}

#[test]
fn flattens_into_an_application_struct() {
    #[metrics(rename_all = "PascalCase")]
    struct MyPanicMetrics {
        request_kind: &'static str,
        #[metrics(flatten)]
        panic: PanicMetrics,
    }

    let t = test_entry_sink();
    let panic = capture(recorder(&t), || panic!("boom"));
    let out = emf(MyPanicMetrics {
        request_kind: "Get",
        panic,
    });
    insta::assert_snapshot!(redact_location(&out));
}

#[test]
fn flattened_names_follow_the_parent_entry() {
    #[metrics(rename_all = "snake_case")]
    struct MyPanicMetrics {
        request_kind: &'static str,
        #[metrics(flatten, prefix = "app_")]
        panic: PanicMetrics,
    }

    let t = test_entry_sink();
    let kebab = PanicRecorder::builder(t.sink.clone())
        .name_style(MetricNameStyle::KebabCase)
        .static_field("Stage", "prod")
        .unwrap()
        .build();
    let panic = capture(kebab, || panic!("boom"));
    let out = emf(MyPanicMetrics {
        request_kind: "Get",
        panic,
    });
    insta::assert_snapshot!(redact_location(&out));
}

#[test]
fn setters_reject_empty_repeated_or_built_in_names() {
    let t = test_entry_sink();
    let b = || PanicRecorder::builder(t.sink.clone());
    let cases = [
        (b().dimension("", "x"), ""),
        (b().static_field("", "x"), ""),
        (b().static_field("Message", "x"), "Message"),
        (b().static_field("PanicCount", "x"), "PanicCount"),
        (b().static_field("panic_count", "x"), "panic_count"),
        (b().dimension("panic-count", "x"), "panic-count"),
        (b().static_field("LOCATION", "x"), "LOCATION"),
        (b().static_field("location", "x"), "location"),
        (b().static_field("Event", "x"), "Event"),
        (
            b().static_field("Stage", "a")
                .unwrap()
                .static_field("Stage", "b"),
            "Stage",
        ),
        (
            b().static_field("Stage", "a")
                .unwrap()
                .dimension("Stage", "b"),
            "Stage",
        ),
    ];
    for (result, name) in cases {
        match result {
            Err(PanicRecorderError::InvalidFieldName { name: got, .. }) => assert_eq!(got, name),
            other => panic!("{name}: {other:?}"),
        }
    }
}

#[test]
fn a_replaced_dimension_frees_its_name() {
    let t = test_entry_sink();
    let builder = PanicRecorder::builder(t.sink.clone())
        .dimension("Component", "Worker")
        .unwrap()
        .static_field("Event", "x")
        .unwrap()
        .dimension("Kind", "Panic")
        .unwrap()
        .static_field("Component", "y");
    assert!(builder.is_ok());
}

global_entry_sink! { PanicTestGlobal }

#[test]
fn global_sink_is_looked_up_when_the_panic_happens() {
    let _guard = hook_lock();
    PanicRecorder::builder(BoxEntrySink::lazy(PanicTestGlobal::try_sink))
        .build()
        .install_global_panic_hook();

    let _ = catch_unwind(|| panic!("before attach"));

    let t = test_entry_sink();
    let handle = PanicTestGlobal::attach((t.sink.clone(), ()));
    let _ = catch_unwind(|| panic!("after attach"));
    drop(take_hook());

    let entries = t.inspector.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].values["Message"], "after attach");
    drop(handle);
}

struct DropCounter(Arc<AtomicUsize>);

impl Drop for DropCounter {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

struct StuckSink(Arc<AtomicUsize>);

impl EntrySink<BoxEntry> for StuckSink {
    fn append(&self, _entry: BoxEntry) {}

    fn flush_async(&self) -> FlushWait {
        let dropped = DropCounter(self.0.clone());
        FlushWait::from_future(async move {
            let _dropped = dropped;
            std::future::pending::<()>().await
        })
    }
}

struct LockingSink(Arc<Mutex<usize>>);

impl EntrySink<BoxEntry> for LockingSink {
    fn append(&self, _entry: BoxEntry) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) += 1;
    }

    fn flush_async(&self) -> FlushWait {
        FlushWait::ready()
    }
}

struct PanickingFlushSink(Arc<AtomicUsize>);

impl EntrySink<BoxEntry> for PanickingFlushSink {
    fn append(&self, _entry: BoxEntry) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    fn flush_async(&self) -> FlushWait {
        FlushWait::from_future(async { panic!("flush failed") })
    }
}

#[test]
fn a_panicking_flush_is_not_recorded_again() {
    let _guard = hook_lock();
    let appends = Arc::new(AtomicUsize::new(0));
    PanicRecorder::builder(BoxEntrySink::new(PanickingFlushSink(appends.clone())))
        .build()
        .install_global_panic_hook();

    let start = Instant::now();
    let _ = catch_unwind(|| panic!("boom"));
    let waited = start.elapsed();
    std::thread::sleep(Duration::from_millis(100));
    drop(take_hook());

    assert_eq!(appends.load(Ordering::SeqCst), 1);
    assert!(waited < Duration::from_secs(1), "waited {waited:?}");
}

#[test]
fn a_stuck_flush_waits_at_most_the_timeout_and_the_flush_thread_stops() {
    let _guard = hook_lock();
    let dropped = Arc::new(AtomicUsize::new(0));
    PanicRecorder::builder(BoxEntrySink::new(StuckSink(dropped.clone())))
        .flush_timeout(Duration::from_millis(200))
        .unwrap()
        .build()
        .install_global_panic_hook();

    let start = Instant::now();
    let _ = catch_unwind(|| panic!("boom"));
    let waited = start.elapsed();
    drop(take_hook());

    assert!(waited >= Duration::from_millis(200), "waited {waited:?}");
    assert!(waited < Duration::from_secs(2), "waited {waited:?}");
    let start = Instant::now();
    while dropped.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
}

// Collects what `tracing` writes on the current thread.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Logs {
    fn capture(&self, body: impl FnOnce()) {
        let logs = self.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || logs.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, body);
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

#[test]
fn a_flush_that_misses_the_timeout_logs_a_warning() {
    let _guard = hook_lock();
    let logs = Logs::default();
    let t = test_entry_sink();
    recorder(&t).install_global_panic_hook();
    logs.capture(|| {
        let _ = catch_unwind(|| panic!("flushed in time"));
    });
    drop(take_hook());
    let text = logs.text();
    assert!(!text.contains("did not flush in time"), "{text}");

    PanicRecorder::builder(BoxEntrySink::new(StuckSink(Arc::default())))
        .flush_timeout(Duration::from_millis(50))
        .unwrap()
        .build()
        .install_global_panic_hook();
    logs.capture(|| {
        let _ = catch_unwind(|| panic!("stuck flush"));
    });
    drop(take_hook());
    let text = logs.text();
    assert!(text.contains("did not flush in time"), "{text}");
}

#[test]
fn a_sink_lock_held_by_the_panicking_thread_does_not_deadlock() {
    let _guard = hook_lock();
    let appends = Arc::new(Mutex::new(0));
    PanicRecorder::builder(BoxEntrySink::new(LockingSink(appends.clone())))
        .flush_timeout(Duration::from_millis(200))
        .unwrap()
        .build()
        .install_global_panic_hook();

    let start = Instant::now();
    let held = appends.clone();
    let _ = catch_unwind(move || {
        let _lock = held.lock().unwrap();
        panic!("boom while holding the sink lock");
    });
    let waited = start.elapsed();
    drop(take_hook());

    assert!(waited < Duration::from_secs(2), "waited {waited:?}");
    let start = Instant::now();
    while *appends.lock().unwrap_or_else(|e| e.into_inner()) == 0
        && start.elapsed() < Duration::from_secs(2)
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(*appends.lock().unwrap_or_else(|e| e.into_inner()), 1);
}

#[test]
fn a_thread_has_at_most_one_flush_thread_at_a_time() {
    for timeout in [Duration::ZERO, Duration::from_millis(50)] {
        let _guard = hook_lock();
        let appends = Arc::new(Mutex::new(0));
        PanicRecorder::builder(BoxEntrySink::new(LockingSink(appends.clone())))
            .flush_timeout(timeout)
            .unwrap()
            .build()
            .install_global_panic_hook();

        // Holding the sink lock blocks the first helper thread in `append`,
        // past the timeout. Later panics on this thread must not start more.
        let held = appends.lock().unwrap();
        for _ in 0..10 {
            let _ = catch_unwind(|| panic!("tight loop"));
        }
        drop(held);

        let start = Instant::now();
        while *appends.lock().unwrap() == 0 && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(*appends.lock().unwrap(), 1, "timeout {timeout:?}");

        // Once that helper thread has finished, the next panic is recorded.
        std::thread::sleep(Duration::from_millis(100));
        let _ = catch_unwind(|| panic!("after"));
        let start = Instant::now();
        while *appends.lock().unwrap() == 1 && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(take_hook());
        assert_eq!(*appends.lock().unwrap(), 2, "timeout {timeout:?}");
    }
}

// Appends at once and counts them, but never finishes a flush.
struct SlowFlushSink(Arc<AtomicUsize>);

impl EntrySink<BoxEntry> for SlowFlushSink {
    fn append(&self, _entry: BoxEntry) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    fn flush_async(&self) -> FlushWait {
        FlushWait::from_future(std::future::pending())
    }
}

#[test]
fn a_timed_out_flush_frees_the_thread_for_the_next_panic() {
    let _guard = hook_lock();
    let appends = Arc::new(AtomicUsize::new(0));
    PanicRecorder::builder(BoxEntrySink::new(SlowFlushSink(appends.clone())))
        .flush_timeout(Duration::from_millis(20))
        .unwrap()
        .build()
        .install_global_panic_hook();

    // A panic right after a timed-out flush is skipped until that flush thread exits.
    for round in 1..=5 {
        let start = Instant::now();
        while appends.load(Ordering::SeqCst) < round && start.elapsed() < Duration::from_secs(2) {
            let _ = catch_unwind(|| panic!("slow flush"));
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    drop(take_hook());

    assert_eq!(appends.load(Ordering::SeqCst), 5);
}

// Counts appends at once, but its flush blocks inside `poll` while `gate` is locked.
struct BlockingFlushSink {
    appends: Arc<AtomicUsize>,
    gate: Arc<Mutex<()>>,
}

impl EntrySink<BoxEntry> for BlockingFlushSink {
    fn append(&self, _entry: BoxEntry) {
        self.appends.fetch_add(1, Ordering::SeqCst);
    }

    fn flush_async(&self) -> FlushWait {
        let gate = self.gate.clone();
        FlushWait::from_future(async move {
            drop(gate.lock().unwrap_or_else(|e| e.into_inner()));
        })
    }
}

#[test]
fn a_flush_that_blocks_in_poll_still_allows_one_flush_thread_at_a_time() {
    let _guard = hook_lock();
    let appends = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(Mutex::new(()));
    PanicRecorder::builder(BoxEntrySink::new(BlockingFlushSink {
        appends: appends.clone(),
        gate: gate.clone(),
    }))
    .flush_timeout(Duration::from_millis(50))
    .unwrap()
    .build()
    .install_global_panic_hook();

    let held = gate.lock().unwrap();
    for _ in 0..10 {
        let _ = catch_unwind(|| panic!("tight loop"));
    }
    let start = Instant::now();
    while appends.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(appends.load(Ordering::SeqCst), 1);
    drop(held);

    // Once that flush thread exits, the next panic is recorded.
    let start = Instant::now();
    while appends.load(Ordering::SeqCst) < 2 && start.elapsed() < Duration::from_secs(2) {
        let _ = catch_unwind(|| panic!("after"));
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(take_hook());
    assert_eq!(appends.load(Ordering::SeqCst), 2);
}

#[test]
fn a_stuck_recorder_does_not_stop_another_recorder() {
    let _guard = hook_lock();
    let stuck_appends = Arc::new(Mutex::new(0));
    PanicRecorder::builder(BoxEntrySink::new(LockingSink(stuck_appends.clone())))
        .flush_timeout(Duration::from_millis(50))
        .unwrap()
        .build()
        .install_global_panic_hook();
    let t = test_entry_sink();
    recorder(&t).install_global_panic_hook();

    let held = stuck_appends.lock().unwrap();
    for _ in 0..3 {
        let _ = catch_unwind(|| panic!("two recorders"));
    }
    drop(held);
    drop(take_hook());

    assert_eq!(t.inspector.entries().len(), 3);
}

// Panics on the first append, then counts the rest.
struct PanicOnFirstAppend(Arc<AtomicUsize>);

impl EntrySink<BoxEntry> for PanicOnFirstAppend {
    fn append(&self, _entry: BoxEntry) {
        if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("append failed");
        }
    }

    fn flush_async(&self) -> FlushWait {
        FlushWait::ready()
    }
}

#[test]
fn a_panicking_append_frees_the_thread_for_the_next_panic() {
    let _guard = hook_lock();
    let appends = Arc::new(AtomicUsize::new(0));
    PanicRecorder::builder(BoxEntrySink::new(PanicOnFirstAppend(appends.clone())))
        .flush_timeout(Duration::from_millis(200))
        .unwrap()
        .build()
        .install_global_panic_hook();

    let _ = catch_unwind(|| panic!("first"));
    let _ = catch_unwind(|| panic!("second"));
    drop(take_hook());

    assert_eq!(appends.load(Ordering::SeqCst), 2);
}

struct EmptyEntry;

impl Entry for EmptyEntry {
    fn write<'a>(&'a self, _writer: &mut impl EntryWriter<'a>) {}
}

struct PanicOnFirstWrite(Arc<AtomicUsize>);

impl metrique::writer::EntryIoStream for PanicOnFirstWrite {
    fn next(&mut self, _entry: &impl Entry) -> Result<(), metrique::writer::IoStreamError> {
        if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("stream failed");
        }
        Ok(())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_panic_inside_flush_immediately_does_not_deadlock() {
    let _guard = hook_lock();
    let writes = Arc::new(AtomicUsize::new(0));
    let sink =
        metrique_writer::sink::FlushImmediately::new_boxed(PanicOnFirstWrite(writes.clone()));
    PanicRecorder::builder(sink.clone())
        .flush_timeout(Duration::from_millis(200))
        .unwrap()
        .build()
        .install_global_panic_hook();

    let start = Instant::now();
    let _ = catch_unwind(std::panic::AssertUnwindSafe(|| {
        metrique::writer::AnyEntrySink::append_any(&sink, EmptyEntry)
    }));
    let waited = start.elapsed();
    std::thread::sleep(Duration::from_millis(100));
    drop(take_hook());

    assert!(waited < Duration::from_secs(2), "waited {waited:?}");
    assert_eq!(writes.load(Ordering::SeqCst), 1);
}

#[test]
fn a_huge_flush_timeout_does_not_panic_in_the_hook() {
    let _guard = hook_lock();
    let t = test_entry_sink();
    PanicRecorder::builder(t.sink.clone())
        .flush_timeout(Duration::MAX)
        .unwrap()
        .build()
        .install_global_panic_hook();

    let _ = catch_unwind(|| panic!("boom"));
    drop(take_hook());

    assert_eq!(t.inspector.entries().len(), 1);
}
