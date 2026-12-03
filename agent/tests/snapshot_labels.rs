//! Gates for the snapshot label association.
//!
//! `agent/src/snapshot.js` derives an element's accessible name from the labels
//! that label it. The shipped walk read `HTMLElement.labels` per labelable
//! element, which constructs a live `LabelsNodeList` per element; Blink's
//! live-list bookkeeping is quadratic in that count, so large pages exhausted
//! the construction budget and returned a silently partial tree. The walk now
//! builds the association once per snapshot from `label.control`.
//!
//! Three properties are asserted here, each of which fails if the association
//! is removed or re-derived incorrectly:
//!
//! 1. the association equals `el.labels` for every element of every fixture page
//!    (the DOM rule itself);
//! 2. a full snapshot reads no `.labels` NodeList at all (the cost shape);
//! 3. the walk's outline is byte-identical to the frozen baseline walk on every
//!    fixture page once both are allowed to finish (the behaviour contract), and
//!    the walk now completes a 21.9k-element page inside the shipped budget;
//! 4. the page reports only the ref span (`nextRef`) instead of an array holding
//!    one string per assigned ref, and the span really is every ref it assigned
//!    (the work-removal contract: the actor derives the valid set from it).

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
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut bytes = [0_u8; 4096];
    let read = stream.read(&mut bytes).unwrap_or(0);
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

/// Lift the snapshot's two page-side caps in both scripts identically, so a
/// byte comparison covers the whole page instead of the first 1,200 lines.
fn uncapped(script: &str, label: &str) -> String {
    let mut lifted = script.to_owned();
    for (needle, replacement) in [
        ("const MAX_CONSTRUCTION_MS = 250;", "const MAX_CONSTRUCTION_MS = 120000;"),
        ("const MAX_LINES = 1200;", "const MAX_LINES = 100000;"),
    ] {
        assert_eq!(
            lifted.matches(needle).count(),
            1,
            "{label} script no longer contains `{needle}`; the cap-lifting harness must be updated"
        );
        lifted = lifted.replace(needle, replacement);
    }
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
