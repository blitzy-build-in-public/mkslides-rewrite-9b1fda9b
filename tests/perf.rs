//! Layer 3 of the acceptance suite: the two thresholds that carry no criterion number (`AAP`
//! 0.12.6).
//!
//! `NFR-1` fixes the throughput of a build — fifty decks of twenty slides in under two seconds at
//! p95 over ten runs — and `NFR-2` fixes what an idle preview costs — under one percent of one core
//! while `serve` waits. Neither is reachable from a functional test: a site that builds correctly
//! in four seconds satisfies every other suite in this repository, and a preview that polls its way
//! to two percent does too.
//!
//! Three properties of this file follow from that and from `AAP` 0.12.3:
//!
//! * **Both cases are `#[ignore]`.** Each needs something `cargo test --all` cannot assume — a wall
//!   clock nobody else is competing for, and a display plus a Webview runtime — so the default
//!   suite compiles this file and runs none of it.
//! * **The CPU case is Linux only, and absent elsewhere rather than skipped.** The measurement is
//!   the kernel's own per-process CPU accounting from `/proc`, which no other supported platform
//!   exposes in a comparable form (`PF-7`), so `#[cfg(target_os = "linux")]` keeps it out of the
//!   macOS and Windows builds entirely.
//! * **Neither case can pass without measuring.** A preview that died before the first sample is
//!   not an idle preview, a build that failed is not a fast build, and a missing display is a
//!   failure with the platform's own text — never a skip. An absent `getconf` is not one: the tick
//!   rate falls back to the documented 100 Hz inside `clock_ticks_per_second`, so the case still
//!   measures rather than skipping.
//!
//! The throughput case calls the library, because a build's cost is a property of the pipeline. The
//! CPU case spawns the compiled binary, because idle CPU is a property of the process: the event
//! loop, the watcher and the WebView are what must stay quiet, and none of them exists in a
//! function call.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use tempfile::TempDir;

use mkslides::builder::{build_site, BuildOptions};
use mkslides::config;
use mkslides::error::Diagnostics;

#[cfg(target_os = "linux")]
use std::io::Read;
#[cfg(target_os = "linux")]
use std::process::{Child, Command, ExitStatus, Stdio};
#[cfg(target_os = "linux")]
use std::thread;

/// Decks the throughput corpus holds (`NFR-1`).
const DECKS: usize = 50;

/// Slides each generated deck carries (`NFR-1`).
const SLIDES_PER_DECK: usize = 20;

/// Timed builds the p95 is taken over (`AAP` 0.12.6).
const TIMED_RUNS: usize = 10;

/// The `NFR-1` budget: fifty decks of twenty slides in under two seconds.
const BUILD_BUDGET: Duration = Duration::from_secs(2);

/// Sub-directories the corpus is spread over, so discovery walks a real tree instead of a flat list.
const CORPUS_DIRECTORIES: usize = 5;

/// The config every timed run is built with.
///
/// A real file rather than the built-in defaults, because the values a project actually sets — a
/// title, a theme — are what a build resolves per deck, and a corpus nobody would ever write is not
/// the input `NFR-1` is about.
const CORPUS_CONFIG: &str = "index:\n  title: Performance corpus\nslides:\n  theme: black\n";

/// A paragraph of ordinary prose, used as the body of every generated slide.
///
/// Length is the point: reveal.js receives the Markdown as text, so the pipeline's cost per slide is
/// dominated by reading, escaping and embedding this much content, and a corpus of one-line slides
/// would measure a build nobody performs.
const PARAGRAPH: &str =
    "The generated corpus exists to measure the pipeline, so each slide carries \
about as much prose as a real lecture slide: enough that the front matter split, the </textarea> \
escape, the template render and the write are each doing measurable work rather than being lost in \
per-file overhead.";

/// A second paragraph, so a slide has the shape of a real one: a heading, prose and a list.
const PARAGRAPH_SECOND: &str = "Nothing here references an image on purpose. Asset copying is not \
what the threshold measures, and a large binary in the corpus would make every run's number depend \
on the state of the page cache rather than on the work the build performs.";

/// `NFR-1`: a build of fifty decks of twenty slides finishes in under two seconds at p95.
///
/// The corpus, the site dir and the loaded config are created once and reused by all ten timed runs,
/// which is the shape `serve` gives a rebuild too; the first build is untimed because a cold
/// filesystem is not what the threshold is about (`AAP` 0.12.6).
///
/// Needs a wall clock nothing else is competing for, so it is `#[ignore]`: run it with
/// `cargo test --test perf -- --ignored` on an otherwise idle host.
#[test]
#[ignore]
fn build_50_decks_under_2s_p95() {
    let workspace = TempDir::new().expect("a temporary directory for the corpus and the site");
    let corpus = workspace.path().join("corpus");
    let site_dir = workspace.path().join("site");
    generate_corpus(&corpus);

    let config_file = corpus.join(config::DEFAULT_CONFIG_FILE);
    let (config, config_dir) =
        config::load(Some(config_file.as_path())).expect("the corpus's own config file loads");
    let options = BuildOptions {
        input: corpus.clone(),
        site_dir: site_dir.clone(),
        config,
        config_file: Some(config_file),
        config_dir,
        live: false,
    };

    // One untimed build warms the page cache and creates the site tree, so the first timed run does
    // not pay for first contact with either. It also proves the corpus builds at all: a threshold
    // measured over a corpus that fails would be a threshold measured over nothing.
    let mut diagnostics = Diagnostics::new(false);
    let warmed =
        build_site(&options, &mut diagnostics).expect("the untimed warm-up build of the corpus");
    assert_eq!(
        warmed.deck_count, DECKS,
        "the warm-up build must discover every generated deck"
    );
    // A fast build of nothing would clear this threshold for the wrong reason, so the warm-up result
    // is checked to be a whole site before anything is timed: the index page, one deck page and the
    // embedded payload that every build rewrites.
    for required in [
        site_dir.join("index.html"),
        site_dir.join("track00").join("deck00.html"),
        site_dir.join("revealjs").join("dist").join("reveal.js"),
    ] {
        assert!(
            required.is_file(),
            "the warm-up build must write {} before a timing is worth taking",
            required.display()
        );
    }

    let mut samples: Vec<Duration> = Vec::with_capacity(TIMED_RUNS);
    for run in 1..=TIMED_RUNS {
        let mut diagnostics = Diagnostics::new(false);
        let started = Instant::now();
        let outcome = build_site(&options, &mut diagnostics);
        let elapsed = started.elapsed();
        match outcome {
            Ok(outcome) => {
                assert_eq!(
                    outcome.deck_count, DECKS,
                    "timed run {run} must discover every generated deck"
                );
                samples.push(elapsed);
            }
            // A fast build that fails is not a fast build, so a failure stops the measurement where
            // it happened and reports the runs that had already completed.
            Err(error) => panic!(
                "timed run {run} of {TIMED_RUNS} failed, so there is nothing to compare against \
                 the {BUILD_BUDGET:?} budget: {error}\ntimings collected before the failure (ms): {}",
                millis(&samples)
            ),
        }
    }

    let p95 = nearest_rank_p95(&samples);
    assert!(
        p95 < BUILD_BUDGET,
        "NFR-1: the p95 build of {DECKS} decks of {SLIDES_PER_DECK} slides took {p95:?}, which is \
         not under the {BUILD_BUDGET:?} budget\nall {TIMED_RUNS} runs, sorted (ms): {}\ncorpus: \
         {DECKS} decks over {CORPUS_DIRECTORIES} directories under {}",
        millis(&samples),
        corpus.display()
    );
}

/// Writes the `NFR-1` corpus into `corpus`: [`DECKS`] decks of [`SLIDES_PER_DECK`] slides over
/// [`CORPUS_DIRECTORIES`] sub-directories, plus the config every run is built with.
///
/// Everything it writes is derived from the deck's position in the corpus, so two runs of the test
/// build byte-identical sources and no measurement depends on the clock, a random seed or the
/// network.
fn generate_corpus(corpus: &Path) {
    fs::create_dir_all(corpus)
        .unwrap_or_else(|error| panic!("cannot create {}: {error}", corpus.display()));
    let config_file = corpus.join(config::DEFAULT_CONFIG_FILE);
    fs::write(&config_file, CORPUS_CONFIG)
        .unwrap_or_else(|error| panic!("cannot write {}: {error}", config_file.display()));

    for index in 0..DECKS {
        let directory = corpus.join(format!("track{:02}", index % CORPUS_DIRECTORIES));
        fs::create_dir_all(&directory)
            .unwrap_or_else(|error| panic!("cannot create {}: {error}", directory.display()));
        let deck = directory.join(format!("deck{index:02}.md"));
        fs::write(&deck, deck_source(index))
            .unwrap_or_else(|error| panic!("cannot write {}: {error}", deck.display()));
    }
}

/// One generated deck: a `#` title, then [`SLIDES_PER_DECK`] sections separated by the default
/// horizontal separator, each with a heading, prose and a list.
///
/// The separator is written as a line holding only `---`, which is exactly what the default
/// `slides.separator` regex matches — the corpus exercises the same split a real deck does.
fn deck_source(index: usize) -> String {
    let slides: Vec<String> = (1..=SLIDES_PER_DECK)
        .map(|slide| {
            format!(
                "## Deck {index} slide {slide}\n\n{PARAGRAPH}\n\n- the first point of slide {slide}\n\
                 - the second point of slide {slide}\n\n{PARAGRAPH_SECOND}\n"
            )
        })
        .collect();

    let mut source = format!("# Synthetic deck {index}\n\n");
    source.push_str(&slides.join("\n---\n"));
    source
}

/// The nearest-rank p95 of `samples`, as `AAP` 0.12.6 defines it.
///
/// Nearest rank is the sample at the 1-based rank `ceil(0.95 * n)`, so ten samples give rank ten:
/// the largest of them. The rank is computed arithmetically rather than indexed as `sorted[n - 1]`
/// so that the definition stays visible and keeps its meaning if the sample count ever changes.
fn nearest_rank_p95(samples: &[Duration]) -> Duration {
    assert!(!samples.is_empty(), "the p95 of no samples is undefined");
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let rank = (95 * sorted.len()).div_ceil(100).clamp(1, sorted.len());
    sorted[rank - 1]
}

/// The samples as sorted milliseconds, so a failed threshold names every run rather than only the
/// p95 it tripped on.
fn millis(samples: &[Duration]) -> String {
    let mut sorted: Vec<u128> = samples.iter().map(Duration::as_millis).collect();
    sorted.sort_unstable();
    sorted
        .iter()
        .map(u128::to_string)
        .collect::<Vec<String>>()
        .join(", ")
}

// -------------------------------------------------------------------------------------------------
// NFR-2: what an idle preview costs.
//
// The measurement is the kernel's own accounting for the `serve` process: `utime` and `stime` from
// `/proc/<pid>/stat`, read twice across a five-second window while nobody touches the sources. That
// makes the case Linux-only (`PF-7`), and on Linux it fails — never skips — when the preview cannot
// run at all: no display, no Webview runtime, or a `serve` that exited early is a failed measurement
// with the platform's own text, not an absent one.
// -------------------------------------------------------------------------------------------------

/// The committed reference fixture the preview is pointed at (`AAP` 0.12.5).
#[cfg(target_os = "linux")]
const FIXTURE: &str = "tests/fixtures/reference";

/// When the preview closes itself, in milliseconds after start.
///
/// Twelve seconds is a three-second settle plus the five-second measurement window with room to
/// spare, and short enough that the case always ends without a human closing a window: the hook takes
/// exactly the route a user's close takes, so the teardown path is exercised too (`AAP` 0.9.1).
#[cfg(target_os = "linux")]
const AUTO_CLOSE_MS: &str = "12000";

/// How long the preview is given to finish its initial build and reach `ControlFlow::Wait`.
///
/// An idle sample started during that build would report the build's CPU, not the loop's, which is
/// the whole difference between a measurement and a number (`AAP` 0.3.2, 0.12.6).
#[cfg(target_os = "linux")]
const SETTLE: Duration = Duration::from_secs(3);

/// The window the two CPU samples are taken across.
#[cfg(target_os = "linux")]
const MEASURE_WINDOW: Duration = Duration::from_secs(5);

/// The `NFR-2` budget in CPU seconds: one percent of one core for the five-second window.
#[cfg(target_os = "linux")]
const CPU_BUDGET_SECONDS: f64 = 0.05;

/// How long the process is waited for after the measurement window.
///
/// Well past [`AUTO_CLOSE_MS`], so a slow machine is not mistaken for a hung one, and finite, so a
/// broken auto-close hook fails the case instead of hanging the suite.
#[cfg(target_os = "linux")]
const EXIT_LIMIT: Duration = Duration::from_secs(60);

/// How often [`wait_bounded`] asks whether the process has ended.
#[cfg(target_os = "linux")]
const POLL: Duration = Duration::from_millis(100);

/// `NFR-2`: an idle `serve` uses under one percent of one core.
///
/// Needs a display and a Webview runtime, so it is `#[ignore]` and on Linux is run under
/// `xvfb-run -a`. Every step reaps the child it spawned: the process is waited for, killed if it
/// outlives [`EXIT_LIMIT`], and its exit status checked, so no window, watcher or temporary site
/// directory survives the case whether it passes or fails.
#[cfg(target_os = "linux")]
#[test]
#[ignore]
fn serve_idle_cpu_under_1_percent() {
    // A copy, so the preview's watcher and the fixture's own files cannot interfere with any other
    // suite, and so nothing this case does can write into the repository.
    let workspace = fixture_copy();
    let mut child = Command::new(env!("CARGO_BIN_EXE_mkslides"))
        .arg("serve")
        .arg(workspace.path())
        .current_dir(workspace.path())
        .env("MKSLIDES_CLOSE_AFTER_MS", AUTO_CLOSE_MS)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the compiled mkslides binary starts a preview");
    let pid = child.id();

    thread::sleep(SETTLE);

    let first = match cpu_ticks(pid) {
        Some(sample) => sample,
        None => {
            let status = wait_bounded(&mut child, EXIT_LIMIT);
            panic!(
                "serve ended before the first CPU sample could be read {SETTLE:?} after it \
                 started, so there is no idle measurement to make; status {status}\nstderr:\n{}",
                stderr_of(&mut child)
            );
        }
    };

    thread::sleep(MEASURE_WINDOW);

    let second = match cpu_ticks(pid) {
        Some(sample) => sample,
        None => {
            let status = wait_bounded(&mut child, EXIT_LIMIT);
            panic!(
                "serve ended during the {MEASURE_WINDOW:?} measurement window, so the idle \
                 measurement never completed; status {status}\nstderr:\n{}",
                stderr_of(&mut child)
            );
        }
    };

    // The process is waited for and reaped before anything is asserted, so the assertions below can
    // never leave a window or a temporary site directory behind.
    let status = wait_bounded(&mut child, EXIT_LIMIT);
    let stderr = stderr_of(&mut child);
    assert!(
        status.success(),
        "serve must exit 0 once its window closes, which is also what proves the \
         MKSLIDES_CLOSE_AFTER_MS hook took the documented teardown path; status {status}\nstderr:\n{stderr}"
    );

    let ticks_per_second = clock_ticks_per_second();
    let elapsed_ticks = (second.0 + second.1)
        .checked_sub(first.0 + first.1)
        .unwrap_or_else(|| {
            panic!(
                "the process's CPU time fell between the two samples ({first:?} then {second:?}), \
                 so the sample is not a measurement"
            )
        });
    let cpu_seconds = elapsed_ticks as f64 / ticks_per_second as f64;

    assert!(
        cpu_seconds < CPU_BUDGET_SECONDS,
        "NFR-2: an idle serve used {cpu_seconds:.3} s of CPU over the {MEASURE_WINDOW:?} window, \
         which is not under {CPU_BUDGET_SECONDS} s (one percent of one core)\nraw delta: \
         {elapsed_ticks} ticks, of which utime {} and stime {}; clock tick rate: {ticks_per_second} \
         Hz\nstderr:\n{stderr}",
        second.0 - first.0,
        second.1 - first.1,
    );
}

/// The `utime` and `stime` of `pid`, in clock ticks, as `/proc/<pid>/stat` reports them.
///
/// `None` when the file cannot be read or does not parse: a process that has ended, or a file that
/// is not the shape the kernel documents. Either way there is no sample to take, and the caller
/// reports that as a failure rather than treating a missing reading as an idle process.
#[cfg(target_os = "linux")]
fn cpu_ticks(pid: u32) -> Option<(u64, u64)> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Field 2 is the executable's name in parentheses, and it may itself hold spaces and
    // parentheses, so the fields after it are counted from the last `)` rather than by splitting the
    // whole line: a name like `mkslides (serve)` must not shift `utime` by a field.
    let (_, tail) = stat.rsplit_once(')')?;
    let fields: Vec<&str> = tail.split_whitespace().collect();
    // `tail` begins at field 3 (`state`), so field 14 (`utime`) is index 11 and field 15 (`stime`)
    // index 12.
    let utime = fields.get(11)?.parse::<u64>().ok()?;
    let stime = fields.get(12)?.parse::<u64>().ok()?;
    Some((utime, stime))
}

/// The kernel's `USER_HZ`: how many `utime`/`stime` ticks make one second.
///
/// Read from `getconf CLK_TCK` so the case measures on the configuration it actually runs on. The
/// fallback to 100 exists so that a container without `getconf` still produces a measurement:
/// `USER_HZ` is 100 on every mainstream Linux configuration, and a missing tool must not turn the
/// case into a skip.
#[cfg(target_os = "linux")]
fn clock_ticks_per_second() -> u64 {
    Command::new("getconf")
        .arg("CLK_TCK")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|ticks| *ticks > 0)
        .unwrap_or(100)
}

/// Waits until `child` ends, killing it if it outlives `limit`, and returns its exit status.
///
/// The auto-close hook is what ends the preview, so a status other than success means the window
/// failed; a process that never ends would hang the suite, which the kill prevents. Once the process
/// has ended its pipes hold what it wrote, so [`stderr_of`] drains them afterwards instead of
/// before, and a chatty child cannot block on a full pipe.
#[cfg(target_os = "linux")]
fn wait_bounded(child: &mut Child, limit: Duration) -> ExitStatus {
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status,
            Ok(None) => {}
            Err(error) => panic!("cannot wait for the serve process: {error}"),
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "serve did not end within {limit:?} of starting, so neither its teardown path nor \
                 an idle preview was observed; stderr:\n{}",
                stderr_of(child)
            );
        }
        thread::sleep(POLL);
    }
}

/// Everything `child` wrote to `stderr`, for a failure message that names the platform's own reason.
#[cfg(target_os = "linux")]
fn stderr_of(child: &mut Child) -> String {
    let Some(mut stderr) = child.stderr.take() else {
        return String::from("<stderr was not captured>");
    };
    let mut text = String::new();
    match stderr.read_to_string(&mut text) {
        Ok(_) => text,
        Err(error) => format!("<stderr unreadable: {error}>"),
    }
}

/// A copy of the reference fixture, in a [`TempDir`] of its own.
///
/// The copy is binary-safe, because `img/pic.png` is a real PNG the build must copy: a text-only
/// copy would rewrite the image and the preview would still open, hiding the difference.
#[cfg(target_os = "linux")]
fn fixture_copy() -> TempDir {
    let workspace = TempDir::new().expect("a temporary directory for the fixture copy");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
    copy_tree(&source, workspace.path());
    workspace
}

/// Copies `from` into `to` recursively, leaving the sources untouched.
#[cfg(target_os = "linux")]
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to)
        .unwrap_or_else(|error| panic!("cannot create {}: {error}", to.display()));
    let entries = fs::read_dir(from)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", from.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|error| panic!("cannot read {}: {error}", from.display()));
        let source = entry.path();
        let destination = to.join(entry.file_name());
        if entry
            .file_type()
            .unwrap_or_else(|error| panic!("cannot stat {}: {error}", source.display()))
            .is_dir()
        {
            copy_tree(&source, &destination);
        } else {
            fs::copy(&source, &destination).unwrap_or_else(|error| {
                panic!(
                    "cannot copy {} to {}: {error}",
                    source.display(),
                    destination.display()
                )
            });
        }
    }
}
