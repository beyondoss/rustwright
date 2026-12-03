//! Gates for the snapshot label association.
//!
//! `agent/src/snapshot.js` derives an element's accessible name from the labels
//! that label it. The shipped walk read `HTMLElement.labels` per labelable
//! element, which constructs a live `LabelsNodeList` per element; Blink's
//! live-list bookkeeping is quadratic in that count, so large pages ran for
//! seconds and, under the wall-clock construction bound of the day, returned a
//! silently partial tree. The walk now builds the association once per snapshot
//! from `label.control`, and construction is bounded by visited nodes rather than
//! elapsed time.
//!
//! The properties asserted here each fail if the association is removed, is
//! re-derived incorrectly, or if a clock creeps back into construction:
//!
//! 1. the association equals `el.labels` for every element of every fixture page
//!    (the DOM rule itself);
//! 2. a full snapshot reads no `.labels` NodeList at all (the cost shape);
//! 3. the walk's outline is byte-identical to the frozen baseline walk on every
//!    fixture page once both are allowed to finish (the behaviour contract), and
//!    the walk now completes a 21.9k-element page inside the shipped budget;
//! 4. the page reports only the ref span (`nextRef`) instead of an array holding
//!    one string per assigned ref, and the span really is every ref it assigned
//!    (the work-removal contract: the actor derives the valid set from it);
//! 5. the answer is a function of the tree, not of the machine: an idle box, a
//!    box with every core busy, and an injected per-element stall produce the
//!    same bytes (the load-independence contract).

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use rustwright::{ActionOptions, GotoOptions, LaunchOptions, Page, chromium};
use serde_json::Value;

const SNAPSHOT: &str = include_str!("../src/snapshot.js");
const SNAPSHOT_BASELINE: &str =
    include_str!("fixtures/snapshot_labels/snapshot_baseline.js");

const PAGES: [&str; 5] = [
    "tiny.html",
    "small.html",
    "forms.html",
    "synthetic-labels.html",
    "heavy.html",
];

/// Browsers are launched one test at a time so the page-side timings and the
/// machine's memory budget are not shared between parallel cases.
static BROWSER_LOCK: Mutex<()> = Mutex::new(());

struct FixtureServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl FixtureServer {
    fn start() -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/snapshot_labels");
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fixture server");
        listener
            .set_nonblocking(true)
            .expect("set fixture server nonblocking");
        let addr = listener.local_addr().expect("fixture server address");
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            while !thread_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => serve_fixture(&mut stream, &root),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) => panic!("fixture server accept failed: {error}"),
                }
            }
        });
        Self {
            addr,
            stop,
            thread: Some(thread),
        }
    }

    fn url(&self, page: &str) -> String {
        format!("http://{}/{page}", self.addr)
    }
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.addr);
        if let Some(thread) = self.thread.take() {
            thread.join().expect("join fixture server");
        }
    }
}

fn serve_fixture(stream: &mut TcpStream, root: &Path) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let mut bytes = [0_u8; 4096];
    let mut read = 0;
    // Chromium preconnects: a socket can be accepted before, or without, a
    // request. Answering one served the default fixture, so a page the test
    // asked for could quietly arrive as `tiny.html` and a byte comparison could
    // pass against the wrong page.
    while read < bytes.len() {
        match stream.read(&mut bytes[read..]) {
            Ok(0) => break,
            Ok(count) => {
                read += count;
                if bytes[..read].windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    if read == 0 {
        return;
    }
    let request = String::from_utf8_lossy(&bytes[..read]);
    let path = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");
    let name = path.trim_start_matches('/').split('?').next().unwrap_or("");
    let name = if name.is_empty() { "tiny.html" } else { name };
    let body = std::fs::read(root.join(name)).unwrap_or_else(|_| {
        b"<!doctype html><title>missing fixture</title>".to_vec()
    });
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.write_all(&body);
}

fn launch() -> Option<rustwright::Browser> {
    if chromium().executable_path().is_none() {
        eprintln!("skipping snapshot label gates: Chromium unavailable");
        return None;
    }
    Some(
        chromium()
            .launch(LaunchOptions::default())
            .expect("launch snapshot label browser"),
    )
}

fn open(browser: &rustwright::Browser, url: &str) -> Page {
    let page = browser.new_page().expect("open fixture page");
    page.goto(
        url,
        GotoOptions::default().wait_until("load").timeout(30_000.0),
    )
    .unwrap_or_else(|error| panic!("navigate {url}: {error}"));
    page
}

fn evaluate(page: &Page, expression: &str) -> Value {
    page.evaluate(expression, None, ActionOptions::timeout(180_000.0))
        .unwrap_or_else(|error| panic!("evaluate snapshot harness: {error}"))
}

/// Lift the snapshot's page-side caps in both scripts identically, so a byte
/// comparison covers the whole page instead of the first 1,200 lines. The frozen
/// baseline bounds construction by wall clock and the shipped walk bounds it by
/// visited nodes, so either cap counts; a script carrying neither is a harness
/// fault, not a pass.
fn uncapped(script: &str, label: &str) -> String {
    let mut lifted = script.to_owned();
    let mut caps = 0_u8;
    for (needle, replacement) in [
        ("const MAX_CONSTRUCTION_MS = 250;", "const MAX_CONSTRUCTION_MS = 120000;"),
        ("const MAX_NODES = 200000;", "const MAX_NODES = 100000000;"),
        ("const MAX_LINES = 1200;", "const MAX_LINES = 100000;"),
    ] {
        let matches = lifted.matches(needle).count();
        assert!(
            matches <= 1,
            "{label} script contains `{needle}` {matches} times; the cap-lifting harness must be updated"
        );
        if matches == 1 {
            caps += 1;
            lifted = lifted.replace(needle, replacement);
        }
    }
    assert_eq!(
        caps, 2,
        "{label} script no longer carries the construction and render caps; the cap-lifting harness must be updated"
    );
    lifted
}

const OPTIONS: &str = "{startRef: 1, target: null, maxDepth: null, boxes: false, mask: '••••••', find: null}";

fn snapshot_expression(script: &str) -> String {
    format!("(() => {{ const helper = ({script}); return helper({OPTIONS}); }})()")
}

#[test]
fn label_index_matches_dom_labels_on_every_fixture_page() {
    let Some(browser) = launch() else { return };
    let _lock = BROWSER_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = FixtureServer::start();
    let harness = r#"(() => {
  const index = new Map();
  for (const label of document.querySelectorAll('label')) {
    const control = label.control;
    if (!control) continue;
    const labels = index.get(control);
    if (labels) labels.push(label); else index.set(control, [label]);
  }
  const describe = (label) => label.id || label.textContent;
  const mismatches = [];
  let elements = 0;
  let labelled = 0;
  for (const el of document.querySelectorAll('*')) {
    elements += 1;
    const live = Array.from(el.labels || []);
    const indexed = index.get(el) || [];
    if (live.length) labelled += 1;
    if (live.length !== indexed.length
        || live.some((label, position) => label !== indexed[position])) {
      if (mismatches.length < 10) {
        mismatches.push({
          element: el.tagName + (el.id ? '#' + el.id : ''),
          live: live.map(describe),
          indexed: indexed.map(describe),
        });
      }
    }
  }
  return { elements, labelled, mismatches };
})()"#;
    for page in PAGES {
        let value = evaluate(&open(&browser, &server.url(page)), harness);
        let mismatches = value["mismatches"].as_array().expect("mismatch array");
        assert!(
            mismatches.is_empty(),
            "{page}: label control index differs from el.labels: {mismatches:?}"
        );
        let labelled = value["labelled"].as_u64().expect("labelled count");
        let expected = matches!(page, "forms.html" | "synthetic-labels.html");
        assert_eq!(
            labelled > 0,
            expected,
            "{page}: labelled controls = {labelled}; the fixture is meant to {} label associations",
            if expected { "exercise" } else { "have no" }
        );
    }
}

#[test]
fn snapshot_never_reads_a_live_labels_nodelist() {
    let Some(browser) = launch() else { return };
    let _lock = BROWSER_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = FixtureServer::start();
    let harness = r#"(() => {
  const helper = (/*SCRIPT*/);
  const tags = ['input', 'button', 'select', 'textarea', 'meter', 'output', 'progress'];
  const saved = [];
  let reads = 0;
  for (const tag of tags) {
    const warm = document.createElement(tag);
    // Reading .labels once installs the interface prototype's accessor, so the
    // descriptor below exists even before the page has used it.
    void warm.labels;
    const proto = Object.getPrototypeOf(warm);
    const descriptor = Object.getOwnPropertyDescriptor(proto, 'labels');
    if (!descriptor || typeof descriptor.get !== 'function') continue;
    saved.push([proto, descriptor]);
    Object.defineProperty(proto, 'labels', {
      configurable: true,
      enumerable: descriptor.enumerable,
      get() {
        reads += 1;
        return descriptor.get.call(this);
      },
    });
  }
  const result = helper(/*OPTIONS*/);
  const readsDuringSnapshot = reads;
  void document.createElement('input').labels;
  const readsAfterProbe = reads;
  for (const [proto, descriptor] of saved) Object.defineProperty(proto, 'labels', descriptor);
  return {
    protectedPrototypes: saved.length,
    readsDuringSnapshot,
    readsAfterProbe,
    outline: result.outline,
  };
})()"#
        .replace("/*SCRIPT*/", SNAPSHOT)
        .replace("/*OPTIONS*/", OPTIONS);
    for page in PAGES {
        let value = evaluate(&open(&browser, &server.url(page)), &harness);
        assert_eq!(
            value["readsDuringSnapshot"].as_u64(),
            Some(0),
            "{page}: the snapshot walk read a live .labels NodeList"
        );
        assert!(
            value["readsAfterProbe"].as_u64().unwrap_or(0) > 0,
            "{page}: the .labels instrumentation is not live; the zero-read assertion is vacuous"
        );
        assert_eq!(
            value["protectedPrototypes"].as_u64(),
            Some(7),
            "{page}: expected .labels on all seven labelable interfaces (input, button, select, \
             textarea, meter, output, progress)"
        );
    }
    let outline = evaluate(&open(&browser, &server.url("forms.html")), &harness);
    let outline = outline["outline"].as_str().expect("outline").to_owned();
    assert!(
        outline.contains("textbox \"Field 0 label\""),
        "label-derived names disappeared from the outline (the walk is no longer naming controls):\n{outline}"
    );
}

#[test]
fn snapshot_outline_is_byte_identical_to_the_baseline_walk() {
    let Some(browser) = launch() else { return };
    let _lock = BROWSER_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = FixtureServer::start();
    let harness = r#"(() => {
  const baseline = (/*BASELINE*/);
  const candidate = (/*CANDIDATE*/);
  const before = baseline(/*OPTIONS*/);
  const after = candidate(/*OPTIONS*/);
  const a = before.outline;
  const b = after.outline;
  const limit = Math.min(a.length, b.length);
  let diff = -1;
  for (let index = 0; index < limit; index += 1) {
    if (a.charCodeAt(index) !== b.charCodeAt(index)) { diff = index; break; }
  }
  if (diff < 0 && a.length !== b.length) diff = limit;
  return {
    equal: diff < 0
      && before.nextRef === after.nextRef
      && before.units.length === after.units.length,
    diff,
    baselineLength: a.length,
    candidateLength: b.length,
    baselineUnits: before.units.length,
    candidateUnits: after.units.length,
    baselineNextRef: before.nextRef,
    candidateNextRef: after.nextRef,
    baselineIncomplete: before.rendererIncomplete,
    candidateIncomplete: after.rendererIncomplete,
    baselineContext: diff < 0 ? '' : a.slice(Math.max(0, diff - 80), diff + 80),
    candidateContext: diff < 0 ? '' : b.slice(Math.max(0, diff - 80), diff + 80),
  };
})()"#
        .replace("/*BASELINE*/", &uncapped(SNAPSHOT_BASELINE, "baseline"))
        .replace("/*CANDIDATE*/", &uncapped(SNAPSHOT, "candidate"))
        .replace("/*OPTIONS*/", OPTIONS);
    for page in PAGES {
        let value = evaluate(&open(&browser, &server.url(page)), &harness);
        assert_eq!(
            value["equal"], true,
            "{page}: label index changed the snapshot outline at byte {} \
             (baseline {} bytes / {} units, candidate {} bytes / {} units; \
             baseline incomplete {:#?}, candidate incomplete {:#?})\nbaseline: {:?}\ncandidate: {:?}",
            value["diff"],
            value["baselineLength"],
            value["baselineUnits"],
            value["candidateLength"],
            value["candidateUnits"],
            value["baselineIncomplete"],
            value["candidateIncomplete"],
            value["baselineContext"].as_str().unwrap_or(""),
            value["candidateContext"].as_str().unwrap_or(""),
        );
        assert!(
            value["baselineIncomplete"].is_null() && value["candidateIncomplete"].is_null(),
            "{page}: comparison ran with a truncated walk: {value:?}"
        );
        assert!(
            value["baselineLength"].as_u64().unwrap_or(0) > 0,
            "{page}: snapshot was empty"
        );
    }
}

#[test]
fn snapshot_walk_completes_a_large_page_inside_the_shipped_budget() {
    let Some(browser) = launch() else { return };
    let _lock = BROWSER_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = FixtureServer::start();
    let value = evaluate(
        &open(&browser, &server.url("heavy.html")),
        &snapshot_expression(SNAPSHOT),
    );
    let incomplete = value["rendererIncomplete"].as_str().unwrap_or("");
    assert!(
        !incomplete.contains("construction incomplete"),
        "the 21.9k-element fixture exhausted the construction budget again: {incomplete}"
    );
    assert!(
        value["outline"].as_str().is_some_and(|outline| !outline.is_empty()),
        "large-page snapshot returned no outline"
    );
}

#[test]
fn snapshot_ships_a_ref_span_not_one_string_per_ref() {
    let Some(browser) = launch() else { return };
    let _lock = BROWSER_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = FixtureServer::start();
    // The actor derives the live refs from this span, so the page must report
    // exactly the refs it assigned: counting the attributes it stamped checks
    // contiguity from the page's own state, not from the outline (which is
    // truncated at 1,200 lines while ref assignment is not).
    let harness = r#"(() => {
  const helper = (/*SCRIPT*/);
  const value = helper(/*OPTIONS*/);
  return {
    hasRefs: Object.prototype.hasOwnProperty.call(value, 'refs'),
    keys: Object.keys(value).sort().join(','),
    nextRef: value.nextRef,
    assigned: document.querySelectorAll('[data-rustwright-ref]').length,
    startRef: 1,
  };
})()"#
        .replace("/*SCRIPT*/", SNAPSHOT)
        .replace("/*OPTIONS*/", OPTIONS);
    for page in PAGES {
        let value = evaluate(&open(&browser, &server.url(page)), &harness);
        assert_eq!(
            value["hasRefs"], false,
            "{page}: the page shipped a per-ref array again ({})",
            value["keys"]
        );
        assert!(
            value["keys"]
                .as_str()
                .is_some_and(|keys| !keys.split(',').any(|key| key == "refs")),
            "{page}: unexpected page payload keys {}",
            value["keys"]
        );
        let next = value["nextRef"].as_u64().expect("nextRef");
        let start = value["startRef"].as_u64().expect("startRef");
        let assigned = value["assigned"].as_u64().expect("assigned refs");
        assert!(
            next >= start,
            "{page}: nextRef {next} regressed past startRef {start}"
        );
        assert_eq!(
            assigned,
            next - start,
            "{page}: the page assigned {assigned} refs but reported a span of {}",
            next - start
        );
        if page != "tiny.html" {
            assert!(
                assigned > 0,
                "{page}: no refs were assigned; the span check is vacuous"
            );
        }
    }
}

/// One snapshot of a page, reduced to the facts that must not move: the digest of
/// the whole page payload, its size, the ref counter, and the truncation marker.
#[derive(Debug)]
struct Capture {
    label: &'static str,
    digest: String,
    elements: u64,
    bytes: u64,
    millis: u64,
    next_ref: u64,
    incomplete: Option<String>,
}

impl Capture {
    fn parse(label: &'static str, value: &Value) -> Self {
        Self {
            label,
            digest: value["digest"].as_str().expect("capture digest").to_owned(),
            elements: value["elements"].as_u64().expect("capture elements"),
            bytes: value["bytes"].as_u64().expect("capture bytes"),
            millis: value["ms"].as_u64().expect("capture ms"),
            next_ref: value["nextRef"].as_u64().expect("capture nextRef"),
            incomplete: value["incomplete"].as_str().map(ToOwned::to_owned),
        }
    }
}

/// `stall_micros` burns that much CPU inside every `getBoundingClientRect` the
/// walk calls, which is the machine-load variable made explicit: the same page,
/// the same walk, a different cost per visited element. The hook is removed
/// before the expression returns so it cannot leak into the next capture.
fn capture_expression(stall_micros: u32) -> String {
    format!(
        r#"(() => {{
  const helper = ({SNAPSHOT});
  const stallMicros = {stall_micros};
  const native = Element.prototype.getBoundingClientRect;
  if (stallMicros > 0) {{
    Element.prototype.getBoundingClientRect = function () {{
      const deadline = performance.now() + stallMicros / 1000;
      while (performance.now() < deadline) {{}}
      return native.call(this);
    }};
  }}
  try {{
    const started = performance.now();
    const value = helper({OPTIONS});
    const elapsed = performance.now() - started;
    const serialized = JSON.stringify(value);
    let hash = 0xcbf29ce484222325n;
    for (let index = 0; index < serialized.length; index += 1) {{
      hash ^= BigInt(serialized.charCodeAt(index));
      hash = (hash * 0x100000001b3n) & 0xffffffffffffffffn;
    }}
    return {{
      digest: hash.toString(16),
      elements: document.querySelectorAll('*').length,
      bytes: serialized.length,
      ms: Math.round(elapsed),
      nextRef: value.nextRef,
      incomplete: value.rendererIncomplete,
    }};
  }} finally {{
    Element.prototype.getBoundingClientRect = native;
  }}
}})()"#
    )
}

fn busy_threads(count: usize) -> (Arc<AtomicBool>, Vec<thread::JoinHandle<()>>) {
    let stop = Arc::new(AtomicBool::new(false));
    let handles = (0..count)
        .map(|_| {
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            })
        })
        .collect();
    (stop, handles)
}

/// The same page must answer byte-identically whether the machine is idle, has
/// every core busy, or makes each visited element ten microseconds more
/// expensive. Construction used to stop when a 250 ms wall-clock budget expired,
/// so the cut point moved with machine load and every ref after it named a
/// different element: an agent's `e1234` meant one element on an idle box and
/// another on a loaded one. Restoring any deadline makes this gate red.
#[test]
fn snapshot_answer_does_not_depend_on_machine_load() {
    let Some(browser) = launch() else { return };
    let _lock = BROWSER_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = FixtureServer::start();
    let plain = capture_expression(0);
    let stalled = capture_expression(10);
    // `huge.html` passes the element valve and `text-huge.html` passes the node
    // valve, so each fixed cut point is exercised, not only the completing walk.
    // The element count pins that the fixture actually loaded: a byte comparison
    // between six captures of the wrong page would pass and prove nothing.
    for (fixture, expected_elements) in [
        ("heavy.html", 21_916),
        ("huge.html", 60_008),
        ("text-huge.html", 20_007),
    ] {
        let page = open(&browser, &server.url(fixture));
        let mut runs = Vec::new();
        for _ in 0..2 {
            runs.push(Capture::parse("idle", &evaluate(&page, &plain)));
        }
        runs.push(Capture::parse("stalled", &evaluate(&page, &stalled)));
        let (stop, handles) = busy_threads(3);
        thread::sleep(Duration::from_millis(200));
        runs.push(Capture::parse("loaded", &evaluate(&page, &plain)));
        runs.push(Capture::parse("loaded+stalled", &evaluate(&page, &stalled)));
        stop.store(true, Ordering::Relaxed);
        for handle in handles {
            handle.join().expect("busy thread");
        }
        runs.push(Capture::parse("idle-after-load", &evaluate(&page, &plain)));

        let first = &runs[0];
        assert_eq!(
            first.elements, expected_elements,
            "{fixture}: captured a page with {} elements, not {expected_elements}; the fixture did \
             not load and the comparison below would be vacuous",
            first.elements
        );
        for run in &runs[1..] {
            assert_eq!(
                run.digest, first.digest,
                "{fixture}: the {} run answered differently from the {} run ({:?} vs {:?}; \
                 {} vs {} bytes; {} vs {} ms; nextRef {} vs {}); the cut point depends on machine load",
                run.label,
                first.label,
                run.incomplete,
                first.incomplete,
                run.bytes,
                first.bytes,
                run.millis,
                first.millis,
                run.next_ref,
                first.next_ref,
            );
        }
        // Anti-vacuity: the injected stall must have actually slowed the walk, or
        // the comparison above proves nothing about load. Ten microseconds per
        // visited element is far more than the ~5 µs an element costs unwrapped.
        let idle_millis = runs
            .iter()
            .filter(|run| run.label == "idle")
            .map(|run| run.millis)
            .min()
            .unwrap_or_default();
        let stalled_millis = runs
            .iter()
            .find(|run| run.label == "stalled")
            .map(|run| run.millis)
            .unwrap_or_default();
        assert!(
            stalled_millis * 2 >= idle_millis * 3,
            "{fixture}: the injected stall did not slow the walk ({idle_millis} ms idle vs \
             {stalled_millis} ms stalled); the load comparison is vacuous"
        );
        let incomplete = first.incomplete.as_deref().unwrap_or("");
        match fixture {
            "heavy.html" => assert!(
                !incomplete.contains("construction incomplete"),
                "heavy.html exhausted a construction valve: {incomplete}"
            ),
            "huge.html" => assert!(
                incomplete.contains("after 50000 elements (element limit)"),
                "huge.html did not cut at the element valve: {incomplete}"
            ),
            _ => assert!(
                incomplete.contains("(node budget)"),
                "text-huge.html did not cut at the node valve: {incomplete}"
            ),
        }
        eprintln!(
            "{fixture}: {} runs identical ({} bytes, nextRef {}, {} ms idle to {} ms stalled) {:?}",
            runs.len(),
            first.bytes,
            first.next_ref,
            idle_millis,
            runs.iter().map(|run| run.millis).max().unwrap_or_default(),
            first.incomplete,
        );
    }
}
