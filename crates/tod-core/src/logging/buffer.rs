//! The in-memory log the app's log panel reads: a bounded ring of everything
//! worth showing the user — WARN/ERROR from the app's own tracing (a layer,
//! [`RingLayer`]), the status bar's messages, error toasts, and the WARN/ERROR
//! lines tailed from `tod-agentd`'s log file ([`AgentdTail`]).
//!
//! No GPUI here: the UI polls [`snapshot`] / [`generation`] (a cheap atomic)
//! and renders. Nothing in this module blocks on I/O except [`AgentdTail::poll`],
//! which callers run on a background thread.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex};
use std::time::SystemTime;

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

/// The most entries the ring keeps.
pub const CAPACITY: usize = 1000;

/// Severity, ordered so `>= Warn` means "needs attention".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level3 {
    Info,
    Warn,
    Error,
}

impl Level3 {
    pub fn label(self) -> &'static str {
        match self {
            Level3::Info => "INFO",
            Level3::Warn => "WARN",
            Level3::Error => "ERROR",
        }
    }
    fn from_tracing(level: &Level) -> Self {
        match *level {
            Level::ERROR => Level3::Error,
            Level::WARN => Level3::Warn,
            _ => Level3::Info,
        }
    }
}

/// Which part of tod an entry came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogSource {
    App,
    Agentd,
    Orchestrator,
    TodCli,
    Status,
    TodSandbox,
    ZedShim,
    Supervisor,
    Relay,
    /// Any other executable that reports through the problem channel.
    Other,
}

impl LogSource {
    pub fn label(self) -> &'static str {
        match self {
            LogSource::App => "app",
            LogSource::Agentd => "agentd",
            LogSource::Orchestrator => "orchestrator",
            LogSource::TodCli => "tod-cli",
            LogSource::Status => "status",
            LogSource::TodSandbox => "tod-sandbox",
            LogSource::ZedShim => "zed-shim",
            LogSource::Supervisor => "supervisor",
            LogSource::Relay => "relay",
            LogSource::Other => "other",
        }
    }

    /// The source for a process name in the problem channel.
    pub fn for_process(process: &str) -> Self {
        match process {
            "tod-cli" => LogSource::TodCli,
            "tod-sandbox" => LogSource::TodSandbox,
            "tod-zed-shim" => LogSource::ZedShim,
            "tod-agentd" => LogSource::Agentd,
            "tod-orchestrator" => LogSource::Orchestrator,
            "tod-supervisor" => LogSource::Supervisor,
            "tod-relay" => LogSource::Relay,
            _ => LogSource::Other,
        }
    }

    /// The source for a tracing target (module path).
    pub fn for_target(target: &str) -> Self {
        if target.starts_with("tod_cli") {
            LogSource::TodCli
        } else if target.starts_with("tod_sandbox")
            || target.contains("autopilot")
            || target.contains("sandbox")
            || target.contains("cloud")
        {
            LogSource::Orchestrator
        } else if target.starts_with("tod_agentd") {
            LogSource::Agentd
        } else {
            LogSource::App
        }
    }
}

#[derive(Clone, Debug)]
pub struct LogEntry {
    /// Monotonic; survives `clear` so a reader can tell what is new.
    pub seq: u64,
    pub at: SystemTime,
    pub level: Level3,
    pub source: LogSource,
    pub message: String,
    /// Already shown to the user (an error toast wrote it): no second toast.
    pub notified: bool,
}

/// Which entries a view shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogFilter {
    All,
    ErrorsAndWarnings,
}

impl LogFilter {
    pub fn admits(self, level: Level3) -> bool {
        match self {
            LogFilter::All => true,
            LogFilter::ErrorsAndWarnings => level >= Level3::Warn,
        }
    }
}

/// A bounded ring. Own type (not just a static) so tests get their own.
#[derive(Default)]
pub struct LogRing {
    entries: VecDeque<LogEntry>,
    next_seq: u64,
}

impl LogRing {
    pub fn push(&mut self, level: Level3, source: LogSource, message: String) {
        self.push_with(level, source, message, false);
    }

    pub fn push_with(&mut self, level: Level3, source: LogSource, message: String, notified: bool) {
        if self.entries.len() == CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back(LogEntry {
            seq: self.next_seq,
            at: SystemTime::now(),
            level,
            source,
            message,
            notified,
        });
        self.next_seq += 1;
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Oldest first, only what `filter` admits.
    pub fn filtered(&self, filter: LogFilter) -> Vec<LogEntry> {
        self.entries
            .iter()
            .filter(|e| filter.admits(e.level))
            .cloned()
            .collect()
    }

    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

static RING: Mutex<LogRing> = Mutex::new(LogRing {
    entries: VecDeque::new(),
    next_seq: 0,
});
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn with_ring<R>(f: impl FnOnce(&mut LogRing) -> R) -> R {
    // A panic while holding the lock leaves the ring usable.
    let mut guard = RING.lock().unwrap_or_else(|e| e.into_inner());
    let out = f(&mut guard);
    GENERATION.fetch_add(1, Ordering::Release);
    out
}

/// The tracing target of what [`record`] writes to the log file. [`RingLayer`]
/// skips it: the entry is already in the ring.
const RECORD_TARGET: &str = "tod::record";

/// Record something this process has to say (a status message, a failure): in
/// the ring, and, when it is a warning or an error, in the process's log file
/// too. The ring is only read by the app that holds it, so without the file a
/// failure the daemon records would be seen by nobody.
pub fn record(level: Level3, source: LogSource, message: impl Into<String>) {
    let message = message.into();
    write_to_file(level, source, &message);
    keep(level, source, message);
}

/// Put an entry in the ring only: one that is already in a file of its own
/// (a line tailed from the daemon's log or the problem channel).
fn keep(level: Level3, source: LogSource, message: String) {
    with_ring(|ring| ring.push(level, source, message));
}

fn write_to_file(level: Level3, source: LogSource, message: &str) {
    let from = match source {
        LogSource::App => String::new(),
        source => format!("[{}] ", source.label()),
    };
    match level {
        Level3::Error => tracing::error!(target: RECORD_TARGET, "{from}{message}"),
        Level3::Warn => tracing::warn!(target: RECORD_TARGET, "{from}{message}"),
        Level3::Info => {}
    }
}

pub fn clear() {
    with_ring(|ring| ring.clear());
}

pub fn snapshot(filter: LogFilter) -> Vec<LogEntry> {
    RING.lock().unwrap_or_else(|e| e.into_inner()).filtered(filter)
}

/// Changes on every write: a cheap "anything new?" check.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

pub fn next_seq() -> u64 {
    RING.lock().unwrap_or_else(|e| e.into_inner()).next_seq()
}

/// A tracing layer feeding WARN and ERROR events into the ring.
pub struct RingLayer;

#[derive(Default)]
struct MessageVisitor {
    message: String,
    fields: String,
}

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.message, "{value:?}");
        } else {
            let _ = write!(self.fields, " {}={value:?}", field.name());
        }
    }
}

impl<S: Subscriber> Layer<S> for RingLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let level = Level3::from_tracing(meta.level());
        if level < Level3::Warn || meta.target() == RECORD_TARGET {
            return;
        }
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);
        let message = format!("{}{}", visitor.message, visitor.fields);
        let level = level_for(level, &message);
        with_ring(|ring| ring.push(level, LogSource::for_target(meta.target()), message));
    }
}

/// An error line of a library that is no failure of tod's: macOS refusing a
/// display link (code -6661) when a window opens while the display is asleep
/// or disconnected. The window works and redraws when the display is back, so
/// it is a warning in the log, never a toast.
fn level_for(level: Level3, message: &str) -> Level3 {
    if level == Level3::Error && message.starts_with("could not create display link") {
        Level3::Warn
    } else {
        level
    }
}

#[cfg(test)]
mod level_tests {
    use super::*;

    #[test]
    fn the_display_link_error_is_only_a_warning() {
        assert_eq!(level_for(Level3::Error, "could not create display link, code: -6661 log.line=853"), Level3::Warn);
        assert_eq!(level_for(Level3::Error, "could not save the plan"), Level3::Error);
    }
}

/// Follows `daemon/agentd.log`, recording its WARN/ERROR lines. The file is
/// plain `fmt` output (`<timestamp> LEVEL target: message`); continuation
/// lines belong to the previous entry's message and are skipped.
pub struct AgentdTail {
    path: PathBuf,
    offset: u64,
    started: bool,
}

impl AgentdTail {
    pub fn new(path: PathBuf) -> Self {
        Self { path, offset: 0, started: false }
    }

    /// Read what was appended since the last call. The first call starts at
    /// the end (earlier runs' lines are not this session's). A missing file
    /// is not an error (the daemon may not have started); any other failure
    /// is returned for the caller to log.
    pub fn poll(&mut self) -> std::io::Result<usize> {
        let mut file = match std::fs::File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };
        let len = file.metadata()?.len();
        if !self.started {
            self.started = true;
            self.offset = len;
            return Ok(0);
        }
        if len < self.offset {
            self.offset = 0; // truncated or replaced
        }
        if len == self.offset {
            return Ok(0);
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut buf = Vec::new();
        file.take(len - self.offset).read_to_end(&mut buf)?;
        // Only whole lines; keep a trailing partial one for next time.
        let end = buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        self.offset += end as u64;
        let mut n = 0;
        for line in String::from_utf8_lossy(&buf[..end]).lines() {
            if let Some((level, text)) = parse_fmt_line(line) {
                keep(level, LogSource::Agentd, text);
                n += 1;
            }
        }
        Ok(n)
    }
}

/// `2026-10-14T10:00:00Z  WARN target: message` → (Warn, "target: message").
fn parse_fmt_line(line: &str) -> Option<(Level3, String)> {
    let mut tokens = line.split_whitespace();
    let _timestamp = tokens.next()?;
    let level = match tokens.next()? {
        "WARN" => Level3::Warn,
        "ERROR" => Level3::Error,
        _ => return None,
    };
    let rest: Vec<&str> = tokens.collect();
    Some((level, rest.join(" ")))
}

/// The text an executable's problem is shown as: `[label] message`.
fn problem_text(p: &tod_problems::Problem) -> String {
    match &p.label {
        Some(label) => format!("[{label}] {}", p.message),
        None => p.message.clone(),
    }
}

/// Feed the problems `tail` finds into the ring.
pub fn drain_problems(tail: &mut tod_problems::Tail) -> std::io::Result<usize> {
    let problems = tail.poll()?;
    for p in &problems {
        let level = match p.level {
            tod_problems::Level::Warn => Level3::Warn,
            tod_problems::Level::Error => Level3::Error,
        };
        keep(level, LogSource::for_process(&p.process), problem_text(p));
    }
    Ok(problems.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_is_bounded_and_keeps_the_newest() {
        let mut ring = LogRing::default();
        for n in 0..CAPACITY + 7 {
            ring.push(Level3::Info, LogSource::App, format!("m{n}"));
        }
        assert_eq!(ring.len(), CAPACITY);
        let all = ring.filtered(LogFilter::All);
        assert_eq!(all.last().unwrap().message, format!("m{}", CAPACITY + 6));
        assert_eq!(all.first().unwrap().message, "m7");
    }

    #[test]
    fn filter_keeps_warnings_and_errors() {
        let mut ring = LogRing::default();
        ring.push(Level3::Info, LogSource::Status, "i".into());
        ring.push(Level3::Warn, LogSource::App, "w".into());
        ring.push(Level3::Error, LogSource::App, "e".into());
        let shown: Vec<_> = ring
            .filtered(LogFilter::ErrorsAndWarnings)
            .into_iter()
            .map(|e| e.message)
            .collect();
        assert_eq!(shown, ["w", "e"]);
    }

    #[test]
    fn sources_come_from_the_target() {
        assert_eq!(LogSource::for_target("tod_cli::pr"), LogSource::TodCli);
        assert_eq!(LogSource::for_target("tod_core::autopilot::cloud"), LogSource::Orchestrator);
        assert_eq!(LogSource::for_target("tod_ui::app::window"), LogSource::App);
    }

    #[test]
    fn fmt_lines_parse_by_level() {
        let (l, t) = parse_fmt_line("2026-10-14T10:00:00.1Z  WARN tod_core::x: it broke").unwrap();
        assert_eq!(l, Level3::Warn);
        assert_eq!(t, "tod_core::x: it broke");
        assert!(parse_fmt_line("2026-10-14T10:00:00Z  INFO a: b").is_none());
        assert!(parse_fmt_line("   continuation").is_none());
    }

    #[test]
    fn tail_starts_at_the_end_then_reads_only_new_whole_lines() {
        let dir = tod_test_util::scratch_dir(format!("tod-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agentd.log");
        std::fs::write(&path, "t ERROR old: before\n").unwrap();
        let mut tail = AgentdTail::new(path.clone());
        assert_eq!(tail.poll().unwrap(), 0);
        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write;
        write!(f, "t INFO a: x\nt WARN b: new\nt ERROR c: part").unwrap();
        assert_eq!(tail.poll().unwrap(), 1);
        writeln!(f, "ial").unwrap();
        assert_eq!(tail.poll().unwrap(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn layer_records_warn_and_error_but_not_info() {
        use tracing_subscriber::prelude::*;
        let sub = tracing_subscriber::registry().with(RingLayer);
        let before = next_seq();
        tracing::subscriber::with_default(sub, || {
            tracing::info!("quiet");
            tracing::warn!(node = 3, "careful");
            tracing::error!("broke");
        });
        let mine: Vec<_> = snapshot(LogFilter::All)
            .into_iter()
            .filter(|e| e.seq >= before)
            .collect();
        assert_eq!(mine.len(), 2);
        assert_eq!(mine[0].level, Level3::Warn);
        assert!(mine[0].message.starts_with("careful") && mine[0].message.contains("node=3"));
        assert_eq!(mine[1].level, Level3::Error);
        assert_eq!(mine[1].message, "broke");
    }

    #[test]
    fn a_tod_cli_problem_reaches_the_buffer_with_its_source() {
        let root = tod_test_util::scratch_dir(format!("tod-cli-problem-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut tail = tod_problems::Tail::new(&root);
        drain_problems(&mut tail).unwrap();
        tod_problems::report(&root, "tod-cli", tod_problems::Level::Error, Some("node-7"), "no such node").unwrap();
        let before = next_seq();
        assert_eq!(drain_problems(&mut tail).unwrap(), 1);
        let e: Vec<_> = snapshot(LogFilter::All).into_iter().filter(|e| e.seq >= before).collect();
        let mine = e.iter().find(|e| e.message == "[node-7] no such node").expect("entry");
        assert_eq!(mine.source, LogSource::TodCli);
        assert_eq!(mine.level, Level3::Error);
        std::fs::remove_dir_all(&root).ok();
    }
}
