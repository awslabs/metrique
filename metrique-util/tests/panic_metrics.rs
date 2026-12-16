#![cfg(feature = "panic-metrics")]

use std::panic::{PanicHookInfo, catch_unwind, panic_any, set_hook, take_hook};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use metrique::CloseValue;
use metrique::emf::Emf;
use metrique::test_util::{TestEntrySink, test_entry_sink, test_metric};
use metrique::unit_of_work::metrics;
use metrique::writer::format::Format;
use metrique::writer::sink::{FlushWait, global_entry_sink};
use metrique::writer::{AttachGlobalEntrySink, BoxEntry, BoxEntrySink, EntrySink};
use metrique_util::panic_metrics::{PanicMessage, PanicMetrics, PanicRecorder, PanicRecorderError};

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

fn capture(recorder: PanicRecorder, body: impl FnOnce() + std::panic::UnwindSafe) -> PanicMetrics {
    let captured = Arc::new(Mutex::new(None));
    let slot = captured.clone();
    with_hook(
        move |info| *slot.lock().unwrap() = Some(PanicMetrics::from_hook_info(info, &recorder)),
        || {
            let _ = catch_unwind(body);
        },
    );
    captured.lock().unwrap().take().expect("hook ran")
}

fn emf<M: CloseValue<Closed: metrique::InflectableEntry>>(metrics: M) -> String {
    let mut out = Vec::new();
    Emf::all_validations("Ns".to_owned(), vec![vec![]])
        .format(&metrique::RootEntry::new(metrics.close()), &mut out)
        .unwrap();
    String::from_utf8(out).unwrap()
}

fn recorder(sink: &TestEntrySink) -> PanicRecorder {
    PanicRecorder::builder()
        .sink(sink.sink.clone())
        .build()
        .unwrap()
}

#[test]
fn install_records_the_panic_and_calls_the_previous_hook() {
    let _guard = hook_lock();
    static PREVIOUS: AtomicUsize = AtomicUsize::new(0);
    set_hook(Box::new(|_| {
        PREVIOUS.fetch_add(1, Ordering::SeqCst);
    }));
    let t = test_entry_sink();
    recorder(&t).install();

    let _ = std::thread::Builder::new()
        .name("worker-7".into())
        .spawn(|| panic!("boom"))
        .unwrap()
        .join();
    drop(take_hook());

    let entries = t.inspector.entries();
    assert_eq!(entries.len(), 1);
    let e = &entries[0];
    assert_eq!(e.metrics["PanicCount"].as_u64(), 1);
    assert_eq!(e.values["Event"], "Panic");
    assert_eq!(e.values["Message"], "boom");
    assert_eq!(e.values["Thread"], "worker-7");
    let location = &e.values["Location"];
    assert!(location.contains("panic_metrics.rs:"), "{location}");
    let mut parts = location.rsplitn(3, ':');
    assert!(parts.next().unwrap().parse::<u32>().is_ok(), "{location}");
    assert!(parts.next().unwrap().parse::<u32>().is_ok(), "{location}");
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
    recorder(&t).install();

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
    let metrics = capture(recorder(&t), || {
        let _ = std::thread::spawn(|| panic!("boom")).join();
    });
    let e = test_metric(metrics);
    assert!(!e.values.contains_key("Thread"));
}

#[test]
fn message_is_cut_or_left_out() {
    let t = test_entry_sink();
    let cut = PanicRecorder::builder()
        .sink(t.sink.clone())
        .message_capture(PanicMessage::include_chars(4))
        .build()
        .unwrap();
    let e = test_metric(capture(cut, || panic!("boom and more")));
    assert_eq!(e.values["Message"], "boom");

    let default = test_metric(capture(recorder(&t), || panic!("{}", "x".repeat(2000))));
    assert_eq!(default.values["Message"].chars().count(), 512);

    let omit = PanicRecorder::builder()
        .sink(t.sink.clone())
        .message_capture(PanicMessage::omit())
        .build()
        .unwrap();
    let e = test_metric(capture(omit, || panic!("secret")));
    assert!(!e.values.contains_key("Message"));

    let multibyte = PanicRecorder::builder()
        .sink(t.sink.clone())
        .message_capture(PanicMessage::include_chars(2))
        .build()
        .unwrap();
    let e = test_metric(capture(multibyte, || panic!("héé")));
    assert_eq!(e.values["Message"], "hé");

    let e = test_metric(capture(recorder(&t), || panic_any(42)));
    assert!(!e.values.contains_key("Message"));
}

#[test]
fn emf_has_one_dimension_and_the_static_fields() {
    let t = test_entry_sink();
    let out = emf(capture(recorder(&t), || panic!("boom")));
    assert!(out.contains(r#""Dimensions":[["Event"]]"#), "{out}");
    assert!(
        out.contains(r#""Metrics":[{"Name":"PanicCount"}]"#),
        "{out}"
    );
    assert!(out.contains(r#""PanicCount":1"#), "{out}");
    assert!(out.contains(r#""Event":"Panic""#), "{out}");

    let custom = PanicRecorder::builder()
        .sink(t.sink.clone())
        .dimension("Component", "Worker")
        .static_field("Stage", "prod")
        .static_field("Region", "us-east-1")
        .build()
        .unwrap();
    let out = emf(capture(custom, || panic!("boom")));
    assert!(out.contains(r#""Dimensions":[["Component"]]"#), "{out}");
    assert!(out.contains(r#""Component":"Worker""#), "{out}");
    assert!(out.contains(r#""Stage":"prod""#), "{out}");
    assert!(out.contains(r#""Region":"us-east-1""#), "{out}");
    assert!(!out.contains("Event"), "{out}");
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
    let e = test_metric(MyPanicMetrics {
        request_kind: "Get",
        panic,
    });
    assert_eq!(e.values["RequestKind"], "Get");
    assert_eq!(e.values["Event"], "Panic");
    assert_eq!(e.values["Message"], "boom");
    assert_eq!(e.metrics["PanicCount"].as_u64(), 1);

    let panic = capture(recorder(&t), || panic!("boom"));
    let out = emf(MyPanicMetrics {
        request_kind: "Get",
        panic,
    });
    assert!(out.contains(r#""Dimensions":[["Event"]]"#), "{out}");
    assert!(out.contains(r#""RequestKind":"Get""#), "{out}");
}

#[test]
fn build_without_a_sink_fails() {
    let err = PanicRecorder::builder().build().unwrap_err();
    assert_eq!(err, PanicRecorderError::MissingSink);
}

#[test]
fn build_rejects_empty_or_repeated_field_names() {
    let t = test_entry_sink();
    let b = || PanicRecorder::builder().sink(t.sink.clone());
    let cases = [
        (b().dimension("", "x"), ""),
        (b().static_field("Message", "x"), "Message"),
        (b().static_field("PanicCount", "x"), "PanicCount"),
        (b().static_field("Event", "x"), "Event"),
        (
            b().static_field("Stage", "a").static_field("Stage", "b"),
            "Stage",
        ),
    ];
    for (builder, name) in cases {
        match builder.build() {
            Err(PanicRecorderError::InvalidFieldName { name: got, .. }) => assert_eq!(got, name),
            other => panic!("{name}: {other:?}"),
        }
    }
}

global_entry_sink! { PanicTestGlobal }

#[test]
fn global_sink_is_looked_up_when_the_panic_happens() {
    let _guard = hook_lock();
    PanicRecorder::builder()
        .global_sink::<PanicTestGlobal>()
        .build()
        .unwrap()
        .install();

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

struct StuckSink;

impl EntrySink<BoxEntry> for StuckSink {
    fn append(&self, _entry: BoxEntry) {}

    fn flush_async(&self) -> FlushWait {
        FlushWait::from_future(std::future::pending())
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
    PanicRecorder::builder()
        .sink(BoxEntrySink::new(PanickingFlushSink(appends.clone())))
        .build()
        .unwrap()
        .install();

    let start = Instant::now();
    let _ = catch_unwind(|| panic!("boom"));
    let waited = start.elapsed();
    std::thread::sleep(Duration::from_millis(100));
    drop(take_hook());

    assert_eq!(appends.load(Ordering::SeqCst), 1);
    assert!(waited < Duration::from_secs(1), "waited {waited:?}");
}

#[test]
fn a_stuck_flush_waits_at_most_the_timeout() {
    let _guard = hook_lock();
    PanicRecorder::builder()
        .sink(BoxEntrySink::new(StuckSink))
        .flush_timeout(Duration::from_millis(200))
        .build()
        .unwrap()
        .install();

    let start = Instant::now();
    let _ = catch_unwind(|| panic!("boom"));
    let waited = start.elapsed();
    drop(take_hook());

    assert!(waited >= Duration::from_millis(200), "waited {waited:?}");
    assert!(waited < Duration::from_secs(2), "waited {waited:?}");
}
