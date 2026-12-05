#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use atomic_float::AtomicF64;
use pageframe_dom::net::Resource;
use pageframe_render::ImageRenderer as _;
#[cfg(all(feature = "cpu", not(feature = "gpu")))]
use pageframe_render::VelloCpuImageRenderer as VelloImageRenderer;
#[cfg(feature = "gpu")]
use pageframe_render::VelloImageRenderer;
use pageframe_traits::navigation::{DummyNavigationProvider, NavigationProvider};
use pageframe_traits::shell::{ColorScheme, Viewport};
use panic_backtrace::StashedPanicInfo;
use parley::FontContext;
use report::{generate_expectations, generate_report};
use supports_hyperlinks::Stream as HyperlinkStream;
use terminal_link::Link;
use test_runners::{SubtestResult, process_test_file};
use thread_local::ThreadLocal;
use url::Url;

use rayon::prelude::*;
use regex::Regex;

use bitflags::bitflags;
use owo_colors::OwoColorize;
use std::cell::RefCell;
use std::fmt::Display;
use std::fs::File;
use std::io::{BufWriter, IsTerminal, Write, stdout};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{self, Path, PathBuf};
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::Ordering;
use std::sync::atomic::{AtomicU32, AtomicUsize};
use std::time::{Duration, Instant, SystemTime};
use std::{env, fs};
use tracing::{error, info};

mod test_runners;

mod net_provider;
mod panic_backtrace;
mod report;
mod shard;
mod test_variants;

use net_provider::WptNetProvider;
use shard::Shard;
use test_variants::{Test, expand_test, split_test_url};

/// Create a unix timestamp of the current time using the standard library
fn unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("system clock should be after UNIX_EPOCH")
        .as_secs()
}

/// Whether to wrap test names in OSC 8 hyperlink escape sequences.
///
/// `supports_hyperlinks::supports_hyperlinks()` only sniffs environment variables, so it returns
/// `true` even when stdout is redirected to a file or a pipe. That leaks half-written hyperlink
/// sequences into captured output: if the consumer of that output truncates it (or dies mid-line,
/// e.g. `| head`), the terminal never sees the closing `OSC 8 ; ; ST` and styles all subsequent
/// output as a link. `supports_hyperlinks::on` additionally requires stdout to be a terminal
/// (while still honouring the `FORCE_HYPERLINK` override).
static USE_HYPERLINKS: LazyLock<bool> =
    LazyLock::new(|| supports_hyperlinks::on(HyperlinkStream::Stdout));

const WIDTH: u32 = 800;
const HEIGHT: u32 = 600;
const SCALE: f64 = 1.0;
const SCALE_F32: f32 = 1.0;

bitflags! {
    #[derive(Copy, Clone)]
    pub struct TestFlags : u32 {
        const USES_FLOAT = 0b0000_0001;
        const USES_INTRINSIC_SIZE = 0b0000_0010;
        const USES_CALC = 0b0000_0100;
        const USES_DIRECTION = 0b0000_1000;
        const USES_WRITING_MODE = 0b0001_0000;
        const USES_SUBGRID = 0b0010_0000;
        const USES_GRID_LANES = 0b0100_0000;
        const USES_SCRIPT = 0b1000_0000;
    }
}

#[derive(Copy, Clone, PartialEq)]
enum TestKind {
    Ref,
    Attr,
    Crash,
    TestHarness,
    Unknown,
}

impl Display for TestKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TestKind::Ref => f.write_str("REF"),
            TestKind::Attr => f.write_str("ATT"),
            TestKind::Crash => f.write_str("CRA"),
            TestKind::TestHarness => f.write_str("HAR"),
            TestKind::Unknown => f.write_str("UNK"),
        }
    }
}

#[derive(Copy, Clone)]
enum TestStatus {
    Pass,
    Fail,
    Timeout,
    Skip,
    Crash,
}

impl TestStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Timeout => "TIMEOUT",
            Self::Skip => "SKIP",
            Self::Crash => "CRASH",
        }
    }
}

#[derive(Copy, Clone)]
struct SubtestCounts {
    pass: u32,
    total: u32,
}

impl SubtestCounts {
    /// 1 of 1 subtests pass. Indicates PASS for a test with no subtests
    const ONE_OF_ONE: Self = Self { pass: 1, total: 1 };
    /// 0 of 1 subtests pass. Indicates FAIL for a test with no subtests
    const ZERO_OF_ONE: Self = Self { pass: 0, total: 1 };
    /// 0 of 0 subtests pass. Indicates the test was `SKIPed`
    const ZERO_OF_ZERO: Self = Self { pass: 0, total: 0 };

    fn pass_fraction(self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            f64::from(self.pass) / f64::from(self.total)
        }
    }

    fn as_status(self) -> TestStatus {
        if self.total == 0 {
            TestStatus::Skip
        } else if self.total == self.pass {
            TestStatus::Pass
        } else {
            TestStatus::Fail
        }
    }
}

const BLOCKED_TESTS: &[&str] = &[
    // This test currently causes a wgpu validation error:
    // "Buffer size 17179869184 is greater than the maximum buffer size"
    "css/css-flexbox/flexbox-paint-ordering-002.xhtml",
    // Panics with: "Buffer length in `ImageBuffer::new` overflows usize"
    "css/css-sizing/aspect-ratio/zero-or-infinity-006.html",
    "css/css-sizing/aspect-ratio/zero-or-infinity-009.html",
    "css/css-sizing/aspect-ratio/zero-or-infinity-010.html",
    // Stack overflow: usvg's clipPath conversion recurses forever on
    // clip-paths that reference each other in a cycle
    "css/css-masking/clip-path-svg-content/clip-path-recursion-001.svg",
];

fn path_contains_directory(path: &Path, dir_name: &str) -> bool {
    path.components()
        .any(|component| component.as_os_str() == dir_name)
}

const TEST_EXTENSIONS: &[&str] = &["htm", "html", "xht", "xhtm", "xhtml", "xml", "svg"];
/// JS-file tests which wptserve wraps in an auto-generated HTML document
const JS_TEST_SUFFIXES: &[&str] = &["any.js", "window.js"];

fn has_suffix_with_test_extension(path_str: &str, suffix: &str) -> bool {
    TEST_EXTENSIONS
        .iter()
        .any(|ext| path_str.ends_with(&format!("{suffix}.{ext}")))
}

/// Matches file stems which the upstream WPT manifest classifies as reference files:
/// `foo-ref`, `foo-notref`, `foo-ref2`, `foo_ref-a`, `ref-foo`, ...
static REFERENCE_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(^|[\-_])(not)?ref[0-9]*([\-_]|$)").expect("valid reference name regex")
});

/// Reference-named files are still tests in the upstream WPT manifest if their content makes them
/// a reftest (`<link rel=match|mismatch>`, see RFC #15) or a testharness test.
static REFERENCE_IS_TEST_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"<(?:[A-Za-z_][\w.\-]*:)?link\s[^>]*rel\s*=\s*['"]?(match|mismatch)['"]?[^>]*>|/resources/testharness\.js"#,
    )
    .expect("valid reference test regex")
});

/// Is the path a reference file (by upstream WPT naming rules) which is *not* also a test?
fn is_non_test_reference(path: &Path) -> bool {
    let stem = path
        .file_stem()
        .map_or_default(|stem| stem.to_string_lossy());
    let is_ref_name =
        path_contains_directory(path, "reference") || REFERENCE_NAME_RE.is_match(&stem);
    if !is_ref_name {
        return false;
    }
    // Only reference-named files are sniffed, so the extra read is limited to a
    // small fraction of the tree.
    match fs::read_to_string(path) {
        Ok(contents) => !REFERENCE_IS_TEST_RE.is_match(&contents),
        Err(_) => true,
    }
}

fn filter_path(path: &Path) -> bool {
    // let is_tentative = path_buf.ends_with("tentative.html");
    let path_str = path.to_string_lossy();
    let is_ref = is_non_test_reference(path);
    // Manual tests require human interaction/verification and cannot be run automatically
    let is_manual = has_suffix_with_test_extension(&path_str, "-manual");
    // `support`, `tools` and `resources` directories contain helper files, not tests
    // (matching the upstream WPT manifest rules)
    let is_support_file = path_contains_directory(path, "support")
        || path_contains_directory(path, "tools")
        || path_contains_directory(path, "resources");

    let is_blocked = BLOCKED_TESTS
        .iter()
        .any(|suffix| path.ends_with(Path::new(suffix)));

    let is_dir = path.is_dir();

    !(is_ref | is_manual | is_support_file | is_blocked | is_dir)
}

fn collect_tests(wpt_dir: &Path, mut suites: Vec<String>) -> Vec<Test> {
    let mut tests = Vec::new();
    if suites.is_empty() {
        suites.push("css/css-flexbox".to_string());
        suites.push("css/css-grid".to_string());
    }

    // "full" runs every top-level suite except `encoding`
    if suites.iter().any(|suite| suite == "full") {
        suites = fs::read_dir(wpt_dir)
            .expect("Failed to read WPT_DIR")
            .filter_map(|entry| {
                let entry = entry.expect("Failed to read WPT_DIR entry");
                if !entry.file_type().is_ok_and(|file_type| file_type.is_dir()) {
                    return None;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if name == "encoding" || name.starts_with('.') {
                    return None;
                }
                Some(name)
            })
            .collect();
        suites.sort_unstable();
    }

    for suite in suites {
        let (suite_path, suffix) = split_test_url(&suite);
        let source_path = if let Some(stem) = suite_path.strip_suffix(".any.html") {
            format!("{stem}.any.js")
        } else if let Some(stem) = suite_path.strip_suffix(".window.html") {
            format!("{stem}.window.js")
        } else {
            suite_path.to_string()
        };
        for pat in std::iter::once(String::new())
            .chain(TEST_EXTENSIONS.iter().map(|ext| format!("/**/*.{ext}")))
            .chain(
                JS_TEST_SUFFIXES
                    .iter()
                    .map(|suffix| format!("/**/*.{suffix}")),
            )
        {
            let pattern = format!("{}/{}{}", wpt_dir.display(), source_path, pat);

            let glob_results = glob::glob(&pattern).expect("Invalid glob pattern.");

            tests.extend(
                glob_results
                    .map(|glob_result| {
                        if let Ok(path_buf) = glob_result {
                            path_buf
                        } else {
                            error!("Failure during glob.");
                            panic!("Failure during glob");
                        }
                    })
                    .filter(|path_buf| filter_path(path_buf))
                    .flat_map(|path| expand_test(wpt_dir, &path, suffix)),
            );
        }
    }

    tests
}

#[derive(Clone, Copy)]
enum BufferKind {
    Test,
    Ref,
}
struct Buffers {
    pub test_buffer: Vec<u8>,
    pub ref_buffer: Vec<u8>,
}
impl Buffers {
    fn get_mut(&mut self, kind: BufferKind) -> &mut Vec<u8> {
        match kind {
            BufferKind::Test => &mut self.test_buffer,
            BufferKind::Ref => &mut self.ref_buffer,
        }
    }
}
struct ThreadCtx {
    worker_index: usize,
    run_quarantined: bool,
    write_pngs: bool,
    viewport: Viewport,
    net_provider: Arc<WptNetProvider<Resource>>,
    navigation_provider: Arc<dyn NavigationProvider>,
    renderer: VelloImageRenderer,
    font_ctx: FontContext,
    buffers: Buffers,

    // Things that aren't really thread-specifc, but are convenient to store here
    link_re: Regex,
    rel_re: Regex,
    href_re: Regex,
    attrtest_re: Regex,
    float_re: Regex,
    intrinsic_re: Regex,
    calc_re: Regex,
    direction_re: Regex,
    writing_mode_re: Regex,
    subgrid_re: Regex,
    grid_lanes_re: Regex,
    script_re: Regex,
    testharness_re: Regex,
    out_dir: PathBuf,
    wpt_dir: PathBuf,
    dummy_base_url: Url,
}

struct TestResult {
    name: String,
    kind: TestKind,
    flags: TestFlags,
    status: TestStatus,
    subtest_counts: SubtestCounts,
    subtest_results: Vec<SubtestResult>,
    duration: Duration,
    panic_info: Option<StashedPanicInfo>,
}

impl TestResult {
    fn print_to(&self, mut out: impl Write) {
        self.write_to(&mut out)
            .expect("failed to write test result");
    }

    fn write_to(&self, out: &mut impl Write) -> std::io::Result<()> {
        let result_str = if *USE_HYPERLINKS {
            let url = format!("https://wpt.live/{}", self.name);
            let link = Link::new(&self.name, &url);
            format!(
                "{} ({}/{}) {} ({}ms) ",
                self.status.as_str(),
                self.subtest_counts.pass,
                self.subtest_counts.total,
                link,
                self.duration.as_millis(),
            )
        } else {
            format!(
                "{} ({}/{}) {} ({}ms) ",
                self.status.as_str(),
                self.subtest_counts.pass,
                self.subtest_counts.total,
                self.name,
                self.duration.as_millis(),
            )
        };

        match self.status {
            TestStatus::Pass => write!(out, "{}", result_str.green())?,
            // TestStatus::Fail if !self.flags.is_empty() => {
            TestStatus::Fail if self.subtest_counts.pass > 0 => {
                write!(out, "{}", result_str.yellow())?;
            }
            TestStatus::Fail => write!(out, "{}", result_str.red())?,
            TestStatus::Timeout => write!(out, "{}", result_str.bright_red())?,
            TestStatus::Skip => write!(out, "{}", result_str.bright_black())?,
            TestStatus::Crash => write!(out, "{}", result_str.bright_magenta())?,
        }

        // Write test kind
        write!(out, "{}", format_args!("{}", self.kind).bright_black())?;

        // Write flag markers
        let mut flags = self.flags;
        if self.kind != TestKind::Ref {
            flags.remove(TestFlags::USES_SCRIPT);
        }

        if !flags.is_empty() {
            write!(out, " {}", "(".bright_black())?;

            if self.flags.contains(TestFlags::USES_FLOAT) {
                write!(out, "{}", "F".bright_black())?;
            }
            if self.flags.contains(TestFlags::USES_INTRINSIC_SIZE) {
                write!(out, "{}", "I".bright_black())?;
            }
            if self.flags.contains(TestFlags::USES_CALC) {
                write!(out, "{}", "C".bright_black())?;
            }
            if self.flags.contains(TestFlags::USES_DIRECTION) {
                write!(out, "{}", "D".bright_black())?;
            }
            if self.flags.contains(TestFlags::USES_WRITING_MODE) {
                write!(out, "{}", "W".bright_black())?;
            }
            if self.flags.contains(TestFlags::USES_SUBGRID) {
                write!(out, "{}", "S".bright_black())?;
            }
            if self.flags.contains(TestFlags::USES_GRID_LANES) {
                write!(out, "{}", "M".bright_black())?;
            }
            if self.kind == TestKind::Ref && self.flags.contains(TestFlags::USES_SCRIPT) {
                write!(out, "{}", "X".bright_black())?;
            }

            write!(out, "{}", ")".bright_black())?;
        }

        // Newline
        writeln!(out)?;

        if let Some(panic_info) = &self.panic_info {
            if let Some(panic_msg) = &panic_info.message {
                writeln!(out, "{panic_msg}")?;
            }
            writeln!(
                out,
                "Panicked at {}:{}:{}",
                panic_info.file, panic_info.line, panic_info.column
            )?;

            if let Some(trimmed_backtrace) = panic_backtrace::trim_backtrace(&panic_info.backtrace)
            {
                writeln!(out, "Backtrace:\n{trimmed_backtrace}")?;
            }
        }

        Ok(())
    }
}

struct RunConfig {
    run_quarantined: bool,
    write_pngs: bool,
    wpt_dir: PathBuf,
    out_dir: PathBuf,
}

#[derive(Clone, Copy)]
struct ProgressConfig {
    verbose: bool,
    stdout_is_terminal: bool,
    total_count: u32,
}

impl ThreadCtx {
    fn new(worker_index: usize, config: &RunConfig, base_font_context: &FontContext) -> Self {
        let renderer = VelloImageRenderer::new(WIDTH, HEIGHT);
        let font_ctx = base_font_context.clone();
        let buffer_capacity =
            usize::try_from(WIDTH * HEIGHT * 4).expect("buffer capacity fits in usize");
        let test_buffer = Vec::with_capacity(buffer_capacity);
        let ref_buffer = Vec::with_capacity(buffer_capacity);
        let viewport = Viewport::new(WIDTH, HEIGHT, SCALE_F32, ColorScheme::Light);
        let net_provider = Arc::new(WptNetProvider::new(&config.wpt_dir));
        // SVG reftests declare their references with a namespace
        // prefix (`<html:link rel="match">`)
        let link_re =
            Regex::new(r"<(?:[A-Za-z_][\w.\-]*:)?link\s[^>]*>").expect("valid link regex");
        let rel_re =
            Regex::new(r#"rel\s*=\s*['"]?(match|mismatch)['"]?"#).expect("valid rel regex");
        let href_re =
            Regex::new(r#"href\s*=\s*(?:['"]([^'"]+)['"]|([^\s'">]+))"#).expect("valid href regex");

        let float_re = Regex::new(r"float:").expect("valid float regex");
        let intrinsic_re =
            Regex::new(r"(width|height): ?(min|max|fit)-content").expect("valid intrinsic regex");
        let calc_re = Regex::new(r"calc\(").expect("valid calc regex");
        let direction_re = Regex::new(r"direction:|directionRTL").expect("valid direction regex");
        let writing_mode_re =
            Regex::new(r"writing-mode:|vertical(RL|LR)").expect("valid writing-mode regex");
        let subgrid_re = Regex::new(r"subgrid").expect("valid subgrid regex");
        let grid_lanes_re = Regex::new(r"grid-lanes").expect("valid grid-lanes regex");
        let script_re = Regex::new(r"<script|onload=").expect("valid script regex");
        let testharness_re =
            Regex::new(r"/resources/testharness\.js").expect("valid testharness regex");

        let attrtest_re = Regex::new(r#"checkLayout\(\s*['"]([^'"]*)['"]\s*(,\s*(true|false))?\)"#)
            .expect("valid attrtest regex");

        let dummy_base_url = Url::parse("http://dummy.local").expect("valid dummy base URL");
        let navigation_provider = Arc::new(DummyNavigationProvider);

        Self {
            worker_index,
            run_quarantined: config.run_quarantined,
            write_pngs: config.write_pngs,
            viewport,
            net_provider,
            renderer,
            font_ctx,
            buffers: Buffers {
                test_buffer,
                ref_buffer,
            },
            link_re,
            rel_re,
            href_re,
            attrtest_re,
            float_re,
            intrinsic_re,
            calc_re,
            direction_re,
            writing_mode_re,
            subgrid_re,
            grid_lanes_re,
            script_re,
            testharness_re,
            out_dir: config.out_dir.clone(),
            wpt_dir: config.wpt_dir.clone(),
            dummy_base_url,
            navigation_provider,
        }
    }
}

struct RunCounters {
    pass_count: AtomicU32,
    fail_count: AtomicU32,
    timeout_count: AtomicU32,
    skip_count: AtomicU32,
    crash_count: AtomicU32,
    subtest_count: AtomicU32,
    subtest_pass_count: AtomicU32,
    fractional_pass_count: AtomicF64,
    grid_lanes_fail_count: AtomicU32,
    subgrid_fail_count: AtomicU32,
    writing_mode_fail_count: AtomicU32,
    direction_fail_count: AtomicU32,
    float_fail_count: AtomicU32,
    calc_fail_count: AtomicU32,
    intrinsic_size_fail_count: AtomicU32,
    script_fail_count: AtomicU32,
    other_fail_count: AtomicU32,
    num: AtomicU32,
    completed_num: AtomicU32,
}

impl RunCounters {
    fn new() -> Self {
        Self {
            pass_count: AtomicU32::new(0),
            fail_count: AtomicU32::new(0),
            timeout_count: AtomicU32::new(0),
            skip_count: AtomicU32::new(0),
            crash_count: AtomicU32::new(0),
            subtest_count: AtomicU32::new(0),
            subtest_pass_count: AtomicU32::new(0),
            fractional_pass_count: AtomicF64::new(0.0),
            grid_lanes_fail_count: AtomicU32::new(0),
            subgrid_fail_count: AtomicU32::new(0),
            writing_mode_fail_count: AtomicU32::new(0),
            direction_fail_count: AtomicU32::new(0),
            float_fail_count: AtomicU32::new(0),
            calc_fail_count: AtomicU32::new(0),
            intrinsic_size_fail_count: AtomicU32::new(0),
            script_fail_count: AtomicU32::new(0),
            other_fail_count: AtomicU32::new(0),
            num: AtomicU32::new(0),
            completed_num: AtomicU32::new(0),
        }
    }

    fn record(
        &self,
        kind: TestKind,
        flags: TestFlags,
        status: TestStatus,
        subtest_counts: SubtestCounts,
    ) {
        match status {
            TestStatus::Pass => self.pass_count.fetch_add(1, Ordering::Relaxed),
            TestStatus::Fail => {
                if flags.contains(TestFlags::USES_GRID_LANES) {
                    self.grid_lanes_fail_count.fetch_add(1, Ordering::Relaxed);
                } else if flags.contains(TestFlags::USES_SUBGRID) {
                    self.subgrid_fail_count.fetch_add(1, Ordering::Relaxed);
                } else if flags.contains(TestFlags::USES_WRITING_MODE) {
                    self.writing_mode_fail_count.fetch_add(1, Ordering::Relaxed);
                } else if flags.contains(TestFlags::USES_DIRECTION) {
                    self.direction_fail_count.fetch_add(1, Ordering::Relaxed);
                } else if flags.contains(TestFlags::USES_INTRINSIC_SIZE) {
                    self.intrinsic_size_fail_count
                        .fetch_add(1, Ordering::Relaxed);
                } else if flags.contains(TestFlags::USES_CALC) {
                    self.calc_fail_count.fetch_add(1, Ordering::Relaxed);
                } else if flags.contains(TestFlags::USES_FLOAT) {
                    self.float_fail_count.fetch_add(1, Ordering::Relaxed);
                } else if kind == TestKind::Ref && flags.contains(TestFlags::USES_SCRIPT) {
                    self.script_fail_count.fetch_add(1, Ordering::Relaxed);
                } else {
                    self.other_fail_count.fetch_add(1, Ordering::Relaxed);
                }
                self.fail_count.fetch_add(1, Ordering::Relaxed)
            }
            TestStatus::Timeout => self.timeout_count.fetch_add(1, Ordering::Relaxed),
            TestStatus::Skip => self.skip_count.fetch_add(1, Ordering::Relaxed),
            TestStatus::Crash => self.crash_count.fetch_add(1, Ordering::Relaxed),
        };

        self.fractional_pass_count
            .fetch_add(subtest_counts.pass_fraction(), Ordering::Relaxed);

        self.subtest_count
            .fetch_add(subtest_counts.total, Ordering::Relaxed);
        self.subtest_pass_count
            .fetch_add(subtest_counts.pass, Ordering::Relaxed);
    }

    fn print_summary(&self, count: u32, elapsed: Duration) {
        let pass_count = self.pass_count.load(Ordering::SeqCst);
        let fail_count = self.fail_count.load(Ordering::SeqCst);
        let timeout_count = self.timeout_count.load(Ordering::SeqCst);
        let crash_count = self.crash_count.load(Ordering::SeqCst);
        let skip_count = self.skip_count.load(Ordering::SeqCst);
        let run_count = pass_count + fail_count + timeout_count + crash_count;

        let fractional_pass_count = self.fractional_pass_count.load(Ordering::SeqCst);
        let subtest_count = self.subtest_count.load(Ordering::SeqCst);
        let subtest_pass_count = self.subtest_pass_count.load(Ordering::SeqCst);

        let subgrid_fail_count = self.subgrid_fail_count.load(Ordering::SeqCst);
        let grid_lanes_fail_count = self.grid_lanes_fail_count.load(Ordering::SeqCst);
        let writing_mode_fail_count = self.writing_mode_fail_count.load(Ordering::SeqCst);
        let direction_fail_count = self.direction_fail_count.load(Ordering::SeqCst);
        let float_fail_count = self.float_fail_count.load(Ordering::SeqCst);
        let calc_fail_count = self.calc_fail_count.load(Ordering::SeqCst);
        let intrinsic_size_fail_count = self.intrinsic_size_fail_count.load(Ordering::SeqCst);
        let script_fail_count = self.script_fail_count.load(Ordering::SeqCst);
        let other_fail_count = self.other_fail_count.load(Ordering::SeqCst);

        let run_percent = as_percent(f64::from(run_count), count);
        let skip_percent = as_percent(f64::from(skip_count), count);
        let pass_percent_run = as_percent(f64::from(pass_count), run_count);
        let pass_percent_total = as_percent(f64::from(pass_count), count);
        let fractional_pass_percent_run = as_percent(fractional_pass_count.trunc(), run_count);
        let fractional_pass_percent_total = as_percent(fractional_pass_count.trunc(), count);
        let fail_percent_run = as_percent(f64::from(fail_count), run_count);
        let fail_percent_total = as_percent(f64::from(fail_count), count);
        let timeout_percent_run = as_percent(f64::from(timeout_count), run_count);
        let timeout_percent_total = as_percent(f64::from(timeout_count), count);
        let crash_percent_run = as_percent(f64::from(crash_count), run_count);
        let crash_percent_total = as_percent(f64::from(crash_count), count);
        let subtest_pass_percent = as_percent(f64::from(subtest_pass_count), subtest_count);

        let mut out = stdout().lock();
        let _ = writeln!(out, "Done in {:.2}s", elapsed.as_secs_f64());
        let _ = writeln!(out, "---\n");

        let _ = writeln!(out, "{count:>4} tests FOUND");
        let _ = writeln!(out, "{skip_count:>4} tests SKIPPED ({skip_percent:.2}%)");
        let _ = writeln!(out, "{run_count:>4} tests RUN ({run_percent:.2}%)");

        let _ = writeln!(out, "{}", "\nOf tests run:".bright_black());
        let _ = writeln!(out, "{subtest_count:>4} subtests RUN");
        let _ = writeln!(
            out,
            "{subtest_pass_count:>4} subtests PASSED ({subtest_pass_percent:.2}%)"
        );

        let _ = writeln!(out, "{}", "\nOf tests run:".bright_black());
        let _ = writeln!(
            out,
            "{crash_count:>4} tests CRASHED ({crash_percent_run:.2}% of run; {crash_percent_total:.2}% of found)"
        );
        let _ = writeln!(
            out,
            "{pass_count:>4} tests PASSED ({pass_percent_run:.2}% of run; {pass_percent_total:.2}% of found)"
        );
        let _ = writeln!(
            out,
            "{fail_count:>4} tests FAILED ({fail_percent_run:.2}% of run; {fail_percent_total:.2}% of found)"
        );
        let _ = writeln!(
            out,
            "{timeout_count:>4} tests TIMED OUT ({timeout_percent_run:.2}% of run; {timeout_percent_total:.2}% of found)"
        );

        let _ = writeln!(out, "{}", "\nCounting partial tests:".bright_black());
        let _ = writeln!(
            out,
            "{fractional_pass_count:>4.2} tests PASSED ({fractional_pass_percent_run:.2}% of run; {fractional_pass_percent_total:.2}% of found)"
        );

        let _ = writeln!(out, "{}", "\nOf those tests which failed:".bright_black());
        let _ = writeln!(out, "{other_fail_count:>4} do not use unsupported features");
        let _ = writeln!(out, "{writing_mode_fail_count:>4} use writing-mode (W)");
        let _ = writeln!(out, "{direction_fail_count:>4} use direction (D)");
        let _ = writeln!(out, "{float_fail_count:>4} use floats (F)");
        let _ = writeln!(
            out,
            "{intrinsic_size_fail_count:>4} use intrinsic size keywords (I)"
        );
        let _ = writeln!(out, "{script_fail_count:>4} use script (X)");
        let _ = writeln!(out, "{calc_fail_count:>4} use calc (C)");
        if subgrid_fail_count > 0 {
            let _ = writeln!(out, "{subgrid_fail_count:>4} use subgrid (S)");
        }
        if grid_lanes_fail_count > 0 {
            let _ = writeln!(out, "{grid_lanes_fail_count:>4} use grid-lanes (M)");
        }
    }
}

fn as_percent(amount: f64, out_of: u32) -> f64 {
    (amount / f64::from(out_of)) * 100.0
}

fn run_test(
    ctx: &mut ThreadCtx,
    test: Test,
    counters: &RunCounters,
    progress: ProgressConfig,
) -> TestResult {
    // Clear any pending requests to avoid failed requests from a previous test interfering with subsequent tests
    ctx.net_provider.reset();

    let num = counters.num.fetch_add(1, Ordering::Relaxed) + 1;

    let relative_path = test
        .path
        .strip_prefix(&ctx.wpt_dir)
        .expect("test path should be inside WPT_DIR")
        .to_string_lossy()
        .replace('\\', "/");

    let start = Instant::now();

    let result = catch_unwind(AssertUnwindSafe(|| {
        panic_backtrace::backtrace_cutoff(|| process_test_file(ctx, &relative_path, &test.url))
    }));
    let (kind, flags, status, subtest_counts, panic_info, subtest_results) =
        if let Ok((kind, flags, status, subtest_counts, subtest_results)) = result {
            (kind, flags, status, subtest_counts, None, subtest_results)
        } else {
            let panic_info = panic_backtrace::take_stashed_panic_info();
            (
                TestKind::Unknown,
                TestFlags::empty(),
                TestStatus::Crash,
                SubtestCounts::ZERO_OF_ZERO,
                panic_info,
                Vec::new(),
            )
        };

    counters.record(kind, flags, status, subtest_counts);

    let result = TestResult {
        name: test.url,
        kind,
        flags,
        status,
        subtest_counts,
        subtest_results,
        duration: start.elapsed(),
        panic_info,
    };

    let count = progress.total_count;
    if progress.verbose {
        // Print status line
        let mut out = stdout().lock();
        let _ = write!(out, "[{num}/{count}] ");
        result.print_to(out);
    } else {
        let completed_num = counters.completed_num.fetch_add(1, Ordering::Relaxed) + 1;
        if progress.stdout_is_terminal {
            let worker_index = ctx.worker_index;
            let worker_count = rayon::current_num_threads();
            let up = worker_count - worker_index;
            let mut out = stdout().lock();
            let _ = write!(
                out,
                "\x1b[?7l\x1b[{up}A\x1b[2K\r[{completed_num}/{count}] thread {worker_index:>2}: {} {}\x1b[{up}B\r\x1b[?7h",
                result.status.as_str(),
                result.name
            );
            let _ = out.flush();
        } else if completed_num.is_multiple_of(1000) || completed_num == count {
            let _ = writeln!(stdout(), "[{completed_num}/{count}] ...");
        }
    }

    result
}

fn write_reports(
    wpt_dir: &Path,
    out_dir: &Path,
    results: Vec<TestResult>,
    start_timestamp: u64,
    end_timestamp: u64,
) {
    // Generate wpt_expectations.txt
    let expectations = generate_expectations(&results);
    let expectations_path = out_dir.join("wpt_expectations.txt");
    fs::write(&expectations_path, expectations).expect("failed to write wpt_expectations.txt");

    // Generate wptreport.json
    let report_start = Instant::now();
    let report = generate_report(wpt_dir, results, start_timestamp, end_timestamp);
    let _ = writeln!(
        stdout(),
        "\nReport generated in {}ms",
        report_start.elapsed().as_millis()
    );
    let write_report_start = Instant::now();
    let report_path = out_dir.join("wptreport.json");
    let report_file = File::create(&report_path).expect("failed to create wptreport.json");
    let mut report_file_writer = BufWriter::new(report_file);
    serde_json::to_writer(&mut report_file_writer, &report)
        .expect("failed to write wptreport.json");
    let _ = writeln!(
        stdout(),
        "Report written to {} in {}ms",
        report_path.display(),
        write_report_start.elapsed().as_millis()
    );
}

fn prepare_out_dir(write_pngs: bool) -> PathBuf {
    let cargo_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out_dir = cargo_dir
        .parent()
        .expect("CARGO_MANIFEST_DIR should have a parent directory")
        .join("output");
    if write_pngs && fs::exists(&out_dir).expect("failed to check output directory") {
        fs::remove_dir_all(&out_dir).expect("failed to clean output directory");
    }
    fs::create_dir_all(&out_dir).expect("failed to create output directory");
    out_dir
}

fn print_ordered_results(results: &[TestResult], total_count: u32) {
    let mut out = stdout().lock();
    let _ = writeln!(out, "\n\n\n\n\nOrdered Results\n===============\n");
    for (num, test) in results.iter().enumerate() {
        let _ = write!(out, "[{num:0>4}/{total_count}] ");
        test.print_to(&mut out);
    }
}

fn main() {
    env_logger::init();
    std::panic::set_hook(Box::new(panic_backtrace::stash_panic_handler));

    let verbose = env::args().any(|arg| arg == "--verbose" || arg == "-v");
    let run_quarantined = env::args().any(|arg| arg == "--run-quarantined");
    let write_pngs = !env::args().any(|arg| arg == "--no-pngs");
    let wpt_dir = path::absolute(env::var("WPT_DIR").expect("WPT_DIR is not set"))
        .expect("failed to resolve WPT_DIR absolute path");
    info!("WPT_DIR: {}", wpt_dir.display());
    if !wpt_dir.exists() {
        error!(
            "WPT_DIR does not exist. This should be set to a local copy of https://github.com/web-platform-tests/wpt."
        );
    }
    let args: Vec<String> = env::args().skip(1).collect();
    let shard = Shard::from_args(&args).unwrap_or_else(|message| {
        error!("{message}");
        std::process::exit(2);
    });
    let suites = args
        .iter()
        .filter(|arg| !arg.starts_with('-'))
        .cloned()
        .collect();
    let mut test_paths = collect_tests(&wpt_dir, suites);
    if let Some(shard) = shard {
        test_paths = shard.select(test_paths);
    }
    let total_count = u32::try_from(test_paths.len()).expect("test count fits in u32");

    // `--list` prints the selected test URLs without running them
    if env::args().any(|arg| arg == "--list") {
        let mut out = stdout().lock();
        for test in &test_paths {
            let _ = writeln!(out, "{}", test.url);
        }
        return;
    }

    let config = RunConfig {
        run_quarantined,
        write_pngs,
        wpt_dir,
        out_dir: prepare_out_dir(write_pngs),
    };
    let counters = RunCounters::new();
    let start = Instant::now();
    let start_timestamp = unix_timestamp();
    let base_font_context = parley::FontContext::default();
    let thread_state: ThreadLocal<RefCell<ThreadCtx>> = ThreadLocal::new();
    let worker_counter = AtomicUsize::new(0);
    let stdout_is_terminal = stdout().is_terminal();

    if !verbose && stdout_is_terminal {
        let mut out = stdout().lock();
        for _ in 0..rayon::current_num_threads() {
            let _ = writeln!(out);
        }
        let _ = out.flush();
    }

    let progress = ProgressConfig {
        verbose,
        stdout_is_terminal,
        total_count,
    };

    let mut results: Vec<TestResult> = test_paths
        .into_par_iter()
        .map(|test| {
            let mut ctx = thread_state
                .get_or(|| {
                    let worker_index = worker_counter.fetch_add(1, Ordering::Relaxed);
                    RefCell::new(ThreadCtx::new(worker_index, &config, &base_font_context))
                })
                .borrow_mut();

            run_test(&mut ctx, test, &counters, progress)
        })
        .collect();

    let end_timestamp = unix_timestamp();
    results.sort_unstable_by(|left, right| left.name.cmp(&right.name));
    print_ordered_results(&results, total_count);
    counters.print_summary(total_count, start.elapsed());
    write_reports(
        &config.wpt_dir,
        &config.out_dir,
        results,
        start_timestamp,
        end_timestamp,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_tests_match_native_paths() {
        let dir = tempfile::tempdir().unwrap();
        let suite = dir
            .path()
            .join("css")
            .join("css-masking")
            .join("clip-path-svg-content");
        fs::create_dir_all(&suite).unwrap();
        let blocked = suite.join("clip-path-recursion-001.svg");
        let allowed = suite.join("clip-path-recursion-002.svg");
        fs::write(&blocked, "<svg></svg>").unwrap();
        fs::write(&allowed, "<svg></svg>").unwrap();
        assert!(!filter_path(&blocked));
        assert!(filter_path(&allowed));
    }

    #[test]
    fn discovers_variants_and_accepts_explicit_urls() {
        let dir = tempfile::tempdir().unwrap();
        let suite = dir.path().join("suite");
        fs::create_dir(&suite).unwrap();
        fs::write(
            suite.join("test.html"),
            "<meta name=variant content='?one'><meta name=variant content='?two#part'>",
        )
        .unwrap();
        fs::write(
            suite.join("test.any.js"),
            "// META: variant=?js\ntest(() => {});",
        )
        .unwrap();
        fs::write(
            suite.join("test.window.js"),
            "// META: variant=?window\ntest(() => {});",
        )
        .unwrap();
        fs::write(suite.join("plain.html"), "<p>No variants</p>").unwrap();
        fs::write(suite.join("test.xhtml"), "<html xmlns='http://www.w3.org/1999/xhtml'><meta name='variant' content='?xml'/></html>").unwrap();

        let mut urls: Vec<_> = collect_tests(dir.path(), vec!["suite".into()])
            .into_iter()
            .map(|test| test.url)
            .collect();
        urls.sort_unstable();
        assert_eq!(
            urls,
            [
                "suite/plain.html",
                "suite/test.any.html?js",
                "suite/test.html?one",
                "suite/test.html?two#part",
                "suite/test.window.html?window",
                "suite/test.xhtml?xml"
            ]
        );

        let tests = collect_tests(
            dir.path(),
            vec![
                "suite/test.html?override#hash".into(),
                "suite/test.any.html?override".into(),
                "suite/test.window.html?override".into(),
            ],
        );
        assert_eq!(tests.len(), 3);
        assert_eq!(tests[0].url, "suite/test.html?override#hash");
        assert_eq!(tests[0].path, suite.join("test.html"));
        assert_eq!(tests[1].url, "suite/test.any.html?override");
        assert_eq!(tests[1].path, suite.join("test.any.js"));
        assert_eq!(tests[2].url, "suite/test.window.html?override");
        assert_eq!(tests[2].path, suite.join("test.window.js"));
    }
}
