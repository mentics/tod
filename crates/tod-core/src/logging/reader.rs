//! Reads the log files of a data root back, for a log view: the app's
//! `log/tod.log`, the daemon's `daemon/agentd.log`, and what the command-line
//! tools reported in `problems/*.jsonl`.
//!
//! [`Reader::poll`] reads only what was added since the last time, so it is
//! cheap to call every second, and what it keeps is bounded ([`KEEP_ALERTS`],
//! [`KEEP_REST`], [`KEEP_BYTES`]) however large the files are. It does file
//! I/O: call it, and [`Reader::entries`], off the UI thread.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use chrono::{DateTime, Local, Utc};

/// Warnings and errors kept per source. They have room of their own, so a
/// stream of routine lines never pushes out a failure.
pub const KEEP_ALERTS: usize = 2_000;
/// Other entries kept per source.
pub const KEEP_REST: usize = 3_000;
/// The most text kept for either, in bytes.
pub const KEEP_BYTES: usize = 4 << 20;
/// The most read from one source in one go: the newest of it.
const READ_LIMIT: u64 = 8 << 20;
/// The most of one entry's text kept.
const MESSAGE_LIMIT: usize = 8 << 10;
/// How much of a file's start tells it from another.
const HEAD: usize = 4 << 10;
/// Polls a file may be missing from its directory (it is being renamed) before
/// its place is forgotten.
const MISSES: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Level::Trace => "Trace",
            Level::Debug => "Debug",
            Level::Info => "Info",
            Level::Warn => "Warning",
            Level::Error => "Error",
        }
    }

    fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "TRACE" => Level::Trace,
            "DEBUG" => Level::Debug,
            "INFO" => Level::Info,
            "WARN" => Level::Warn,
            "ERROR" => Level::Error,
            _ => return None,
        })
    }
}

/// Which program wrote an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    App,
    Daemon,
    /// `tod-cli`, `tod-sandbox` and the like, through the problem channel.
    Tools,
}

impl Source {
    pub const ALL: [Source; 3] = [Source::App, Source::Daemon, Source::Tools];

    pub fn label(self) -> &'static str {
        match self {
            Source::App => "App",
            Source::Daemon => "Daemon",
            Source::Tools => "Tools",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Rises in the order entries were read.
    pub seq: u64,
    pub at: DateTime<Utc>,
    pub level: Level,
    pub source: Source,
    /// The part of the program it came from (a module path, a tool's name).
    pub target: String,
    pub message: String,
}

impl Entry {
    /// The message's first line, for a row.
    pub fn summary(&self) -> &str {
        self.message.lines().find(|line| !line.trim().is_empty()).unwrap_or("").trim()
    }

    /// When, in local time; with the date unless it was `today`.
    pub fn time_text(&self, today: DateTime<Local>) -> String {
        let at = self.at.with_timezone(&Local);
        let same_day = at.date_naive() == today.date_naive();
        at.format(if same_day { "%H:%M:%S" } else { "%b %-d %H:%M:%S" }).to_string()
    }

    /// The whole entry as text, to copy.
    pub fn text(&self) -> String {
        let at = self.at.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S%.3f %:z");
        let target = if self.target.is_empty() { String::new() } else { format!(" {}", self.target) };
        format!("{at} {} {}{target}: {}", self.level.label(), self.source.label(), self.message)
    }

    fn matches(&self, words: &[String]) -> bool {
        if words.is_empty() {
            return true;
        }
        let text = format!("{} {}", self.target, self.message).to_lowercase();
        words.iter().all(|word| text.contains(word))
    }
}

/// Which entries to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    /// This level and above.
    pub level: Level,
    /// One source, or all of them.
    pub source: Option<Source>,
    /// Words that must all be in the entry, whatever their case.
    pub query: String,
}

impl Default for Filter {
    fn default() -> Self {
        Self { level: Level::Trace, source: None, query: String::new() }
    }
}

/// An entry before it is numbered.
struct Raw {
    at: DateTime<Utc>,
    level: Level,
    target: String,
    message: String,
}

/// A file as last read. Rotation renames files under us, so a file is known
/// by how it starts, not by its name.
struct Known {
    path: PathBuf,
    head: Vec<u8>,
    offset: u64,
    len: u64,
    modified: Option<SystemTime>,
    missed: u8,
}

/// The newest entries of one kind, within a count and a size.
#[derive(Default)]
struct Ring {
    entries: VecDeque<Arc<Entry>>,
    bytes: usize,
}

impl Ring {
    /// Adds one; true when an older one had to go.
    fn push(&mut self, entry: Entry, keep: usize) -> bool {
        self.bytes += entry.message.len();
        self.entries.push_back(Arc::new(entry));
        self.trim(keep)
    }

    fn trim(&mut self, keep: usize) -> bool {
        let mut dropped = false;
        while self.entries.len() > keep || (self.bytes > KEEP_BYTES && self.entries.len() > 1) {
            if let Some(old) = self.entries.pop_front() {
                self.bytes -= old.message.len();
                dropped = true;
            }
        }
        dropped
    }
}

struct Followed {
    source: Source,
    known: Vec<Known>,
    alerts: Ring,
    rest: Ring,
    /// The last entry read, which lines without a level of their own continue.
    last: Option<u64>,
}

impl Followed {
    fn new(source: Source) -> Self {
        Self { source, known: Vec::new(), alerts: Ring::default(), rest: Ring::default(), last: None }
    }
}

/// Warnings and errors nobody has looked at yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unseen {
    pub errors: usize,
    pub warnings: usize,
}

pub struct Reader {
    root: PathBuf,
    sources: Vec<Followed>,
    next_seq: u64,
    /// Entries from this number on are new to the user.
    seen: u64,
    /// When the app started: what is older was there before it.
    started: DateTime<Utc>,
    polled: bool,
    older: bool,
}

impl Reader {
    /// A reader of the logs in `root`. Entries from before `started` are
    /// shown, but never counted as new.
    pub fn new(root: &Path, started: DateTime<Utc>) -> Self {
        Self {
            root: root.to_path_buf(),
            sources: Source::ALL.into_iter().map(Followed::new).collect(),
            next_seq: 0,
            seen: 0,
            started,
            polled: false,
            older: false,
        }
    }

    /// Where a source's entries come from.
    pub fn place(&self, source: Source) -> PathBuf {
        match source {
            Source::App => self.root.join("log").join("tod.log"),
            Source::Daemon => tod_agentd_client::Paths::new(&self.root).log(),
            Source::Tools => tod_problems::dir(&self.root),
        }
    }

    /// Whether the files hold older entries than the ones kept.
    pub fn has_older(&self) -> bool {
        self.older
    }

    /// Read what was added. True when there is something new. Files that are
    /// not there yet are no error; the sources that could be read are read
    /// even when another could not.
    pub fn poll(&mut self) -> Result<bool, String> {
        let first = !self.polled;
        self.polled = true;
        let mut errors = Vec::new();
        let mut fresh: Vec<(usize, Raw)> = Vec::new();
        let mut changed = false;
        for n in 0..self.sources.len() {
            let source = self.sources[n].source;
            let place = self.place(source);
            let files = match files_of(source, &place) {
                Ok(files) => files,
                Err(error) => {
                    errors.push(format!("{}: {error}", place.display()));
                    continue;
                }
            };
            let mut lines = Vec::new();
            match read_new(&mut self.sources[n].known, &files) {
                Ok((read, skipped)) => {
                    lines.extend(read);
                    self.older |= skipped;
                }
                Err(error) => errors.push(error),
            }
            let (raws, continued) = parse(source, &lines, first);
            if !continued.is_empty() {
                changed |= self.extend_last(n, &continued);
            }
            fresh.extend(raws.into_iter().map(|raw| (n, raw)));
        }
        fresh.sort_by_key(|(_, raw)| raw.at);
        changed |= !fresh.is_empty();
        if first {
            self.seen = fresh.iter().take_while(|(_, raw)| raw.at < self.started).count() as u64;
        }
        for (n, raw) in fresh {
            let seq = self.next_seq;
            self.next_seq += 1;
            let followed = &mut self.sources[n];
            followed.last = Some(seq);
            let Raw { at, level, target, message } = raw;
            let entry = Entry { seq, at, level, source: followed.source, target, message };
            self.older |= if level >= Level::Warn {
                followed.alerts.push(entry, KEEP_ALERTS)
            } else {
                followed.rest.push(entry, KEEP_REST)
            };
        }
        if errors.is_empty() { Ok(changed) } else { Err(errors.join("\n")) }
    }

    /// Lines that go on from the last entry of source `n`, read before now.
    fn extend_last(&mut self, n: usize, more: &str) -> bool {
        let followed = &mut self.sources[n];
        let Some(last) = followed.last else { return false };
        for ring in [&mut followed.alerts, &mut followed.rest] {
            if let Some(entry) = ring.entries.iter_mut().rev().find(|entry| entry.seq == last) {
                let entry = Arc::make_mut(entry);
                let had = entry.message.len();
                append(&mut entry.message, more);
                ring.bytes += entry.message.len() - had;
                return true;
            }
        }
        false
    }

    /// What `filter` admits, newest first.
    pub fn entries(&self, filter: &Filter) -> Vec<Arc<Entry>> {
        let words: Vec<String> = filter.query.to_lowercase().split_whitespace().map(str::to_string).collect();
        let mut out: Vec<Arc<Entry>> = self
            .sources
            .iter()
            .filter(|followed| filter.source.is_none_or(|source| source == followed.source))
            .flat_map(|followed| followed.alerts.entries.iter().chain(&followed.rest.entries))
            .filter(|entry| entry.level >= filter.level && entry.matches(&words))
            .cloned()
            .collect();
        out.sort_by_key(|entry| std::cmp::Reverse((entry.at, entry.seq)));
        out
    }

    /// The user has now seen everything read so far.
    pub fn mark_seen(&mut self) {
        self.seen = self.next_seq;
    }

    /// Warnings and errors since the user last looked (or the app started).
    pub fn unseen(&self) -> Unseen {
        let mut out = Unseen::default();
        for entry in self.sources.iter().flat_map(|followed| followed.alerts.entries.iter().rev()) {
            if entry.seq < self.seen {
                continue;
            }
            match entry.level {
                Level::Error => out.errors += 1,
                _ => out.warnings += 1,
            }
        }
        out
    }
}

/// The files that hold a source, oldest first.
fn files_of(source: Source, place: &Path) -> std::io::Result<Vec<PathBuf>> {
    let dir = match source {
        Source::Tools => place,
        _ => place.parent().unwrap_or(place),
    };
    let base = place.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let listing = match std::fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    // (process, how many times rolled, path)
    let mut found: Vec<(String, u32, PathBuf)> = Vec::new();
    for item in listing {
        let path = item?.path();
        let Some(name) = path.file_name().map(|name| name.to_string_lossy().into_owned()) else { continue };
        let (stem, rolled) = match name.rsplit_once('.') {
            Some((stem, number)) if number.parse::<u32>().is_ok() => (stem.to_string(), number.parse().unwrap_or(0)),
            _ => (name, 0),
        };
        let ours = match source {
            Source::Tools => stem.ends_with(".jsonl"),
            _ => stem == base,
        };
        if ours {
            found.push((stem, rolled, path));
        }
    }
    found.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(found.into_iter().map(|(_, _, path)| path).collect())
}

/// The whole lines added to `files` (oldest first) since `known`, which is
/// brought up to date, and whether older ones were passed over because there
/// was more than [`READ_LIMIT`].
fn read_new(known: &mut Vec<Known>, files: &[PathBuf]) -> Result<(Vec<String>, bool), String> {
    let mut budget = READ_LIMIT;
    let mut skipped = false;
    let mut errors = Vec::new();
    // Newest first, so the limit drops the oldest; turned round at the end.
    let mut parts: Vec<Vec<String>> = Vec::new();
    let mut now: Vec<Known> = Vec::new();
    for path in files.iter().rev() {
        match read_file(known, path, &mut budget, &mut skipped) {
            Ok(Some((file, lines))) => {
                now.push(file);
                parts.push(lines);
            }
            Ok(None) => {}
            Err(error) => errors.push(format!("{}: {error}", path.display())),
        }
    }
    for mut missing in known.drain(..) {
        missing.missed += 1;
        if missing.missed < MISSES {
            now.push(missing);
        }
    }
    *known = now;
    if !errors.is_empty() && parts.iter().all(Vec::is_empty) {
        return Err(errors.join("\n"));
    }
    Ok((parts.into_iter().rev().flatten().collect(), skipped))
}

/// Read one file on from its known place, taking it out of `known`. None when
/// it is empty or gone.
fn read_file(
    known: &mut Vec<Known>,
    path: &Path,
    budget: &mut u64,
    skipped: &mut bool,
) -> std::io::Result<Option<(Known, Vec<String>)>> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    // Of the open file, not the path: a rotation may have renamed it since.
    let meta = file.metadata()?;
    let (len, modified) = (meta.len(), meta.modified().ok());
    if len == 0 {
        return Ok(None);
    }
    if let Some(n) = known.iter().position(|k| k.path == path && k.len == len && k.modified == modified) {
        let mut same = known.swap_remove(n);
        same.missed = 0;
        return Ok(Some((same, Vec::new())));
    }
    let mut head = vec![0; HEAD.min(len as usize)];
    file.read_exact(&mut head)?;
    let place = known
        .iter()
        .position(|k| head.starts_with(&k.head) && k.offset <= len)
        .map(|n| known.swap_remove(n).offset);
    let mut from = place.unwrap_or(0);
    let mut partial = false;
    if len - from > *budget {
        from = len - *budget;
        partial = true;
        *skipped = true;
    }
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    file.take(len - from).read_to_end(&mut bytes)?;
    *budget -= (bytes.len() as u64).min(*budget);
    // Whole lines only: a partial last one is read when it is finished.
    let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |n| n + 1);
    let start = if partial { bytes[..end].iter().position(|b| *b == b'\n').map_or(end, |n| n + 1) } else { 0 };
    let lines = String::from_utf8_lossy(&bytes[start..end]).lines().map(str::to_string).collect();
    let offset = from + end as u64;
    Ok(Some((Known { path: path.to_path_buf(), head, offset, len, modified, missed: 0 }, lines)))
}

/// The entries in `lines`, and the lines before the first of them, which go on
/// from the entry read last. `first`: these are from before now, so a line with
/// no time of its own takes the one before it, not the present.
fn parse(source: Source, lines: &[String], first: bool) -> (Vec<Raw>, String) {
    let mut out: Vec<Raw> = Vec::new();
    let mut continued = String::new();
    let mut untimed: usize = 0;
    for line in lines {
        let entry = match source {
            Source::App => json_line(line),
            Source::Daemon => fmt_line(line),
            Source::Tools => match tod_problems::parse(line) {
                Some(problem) if !problem.to_show() => continue,
                Some(problem) => problem_entry(problem),
                None => None,
            },
        };
        if let Some(mut raw) = entry {
            cap(&mut raw.message);
            // Lines at the very start with no time take the first one there is.
            for early in &mut out[..untimed] {
                early.at = raw.at;
            }
            untimed = 0;
            out.push(raw);
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        if let Some((level, message)) = bare_line(line) {
            let before = out.last().filter(|_| untimed == 0).map(|raw| raw.at);
            if first && before.is_none() {
                untimed += 1;
            }
            let at = if first { before.unwrap_or_else(Utc::now) } else { Utc::now() };
            out.push(Raw { at, level, target: String::new(), message });
        } else if let Some(last) = out.last_mut() {
            append(&mut last.message, line);
        } else {
            append(&mut continued, line);
        }
    }
    (out, continued)
}

/// A line of `tod.log`: one JSON object per event.
fn json_line(line: &str) -> Option<Raw> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let at = DateTime::parse_from_rfc3339(value.get("timestamp")?.as_str()?).ok()?.with_timezone(&Utc);
    let level = Level::parse(value.get("level")?.as_str()?)?;
    let target = value.get("target").and_then(|t| t.as_str()).unwrap_or_default().to_string();
    let mut message = String::new();
    let mut fields = String::new();
    for (name, field) in value.get("fields").and_then(|f| f.as_object()).into_iter().flatten() {
        let text = field.as_str().map_or_else(|| field.to_string(), str::to_string);
        if name == "message" {
            message = text;
        } else {
            fields.push_str(&format!(" {name}={text}"));
        }
    }
    message.push_str(&fields);
    Some(Raw { at, level, target, message: message.trim().to_string() })
}

/// A line of the daemon's log: `<time> LEVEL target: message`.
fn fmt_line(line: &str) -> Option<Raw> {
    let (time, rest) = line.split_once(' ')?;
    let at = DateTime::parse_from_rfc3339(time).ok()?.with_timezone(&Utc);
    let (level, rest) = rest.trim_start().split_once(' ')?;
    let level = Level::parse(level)?;
    let (target, message) = match rest.split_once(": ") {
        Some((target, message)) if !target.contains(' ') => (target, message),
        _ => ("", rest),
    };
    Some(Raw { at, level, target: target.to_string(), message: message.to_string() })
}

fn problem_entry(problem: tod_problems::Problem) -> Option<Raw> {
    let at = DateTime::from_timestamp(i64::try_from(problem.time).ok()?, 0)?;
    let level = match problem.level {
        tod_problems::Level::Warn => Level::Warn,
        tod_problems::Level::Error => Level::Error,
    };
    let message = match problem.label {
        Some(label) => format!("[{label}] {}", problem.message),
        None => problem.message,
    };
    Some(Raw { at, level, target: problem.process, message })
}

/// A line a program printed without a time or level: a panic, the daemon's own
/// words about a failure, or that it started or stopped. None for a line that
/// goes on from the one before.
fn bare_line(line: &str) -> Option<(Level, String)> {
    if line.starts_with("thread '") && line.contains(" panicked at") || line.starts_with("Error: ") {
        Some((Level::Error, line.to_string()))
    } else if let Some(said) = line.strip_prefix("tod-agentd: ") {
        Some((Level::Warn, said.to_string()))
    } else if line.starts_with("tod-agentd ") {
        Some((Level::Info, line.to_string()))
    } else {
        None
    }
}

fn append(message: &mut String, line: &str) {
    if message.len() >= MESSAGE_LIMIT {
        return;
    }
    if !message.is_empty() {
        message.push('\n');
    }
    message.push_str(line);
    cap(message);
}

fn cap(message: &mut String) {
    if message.len() > MESSAGE_LIMIT {
        let mut end = MESSAGE_LIMIT;
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        message.truncate(end);
        message.push_str(" … (cut; the rest is in the file)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn root() -> PathBuf {
        let root = tod_test_util::scratch_dir("log-reader");
        for dir in ["log", "daemon", "problems"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        root
    }

    fn add(path: PathBuf, text: &str) {
        std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap().write_all(text.as_bytes()).unwrap();
    }

    fn app_line(second: u32, level: &str, message: &str) -> String {
        format!(
            "{{\"timestamp\":\"2026-12-01T10:{:02}:{:02}.000000Z\",\"level\":\"{level}\",\"fields\":{{\"message\":\"{message}\",\"tries\":3}},\"target\":\"tod_zgx::app\"}}\n",
            second / 60,
            second % 60
        )
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    fn messages(reader: &Reader, filter: &Filter) -> Vec<String> {
        reader.entries(filter).iter().map(|entry| entry.summary().to_string()).collect()
    }

    fn reader(root: &Path) -> Reader {
        Reader::new(root, at("2026-12-01T10:00:30Z"))
    }

    #[test]
    fn a_new_data_root_has_no_log_and_no_error() {
        let mut reader = Reader::new(&tod_test_util::scratch_dir("log-reader-none").join("missing"), Utc::now());
        assert_eq!(reader.poll(), Ok(false));
        assert!(reader.entries(&Filter::default()).is_empty());
    }

    #[test]
    fn the_app_the_daemon_and_the_tools_are_read_together_newest_first() {
        let root = root();
        add(root.join("log/tod.log"), &app_line(10, "INFO", "app started"));
        add(
            root.join("daemon/agentd.log"),
            "tod-agentd abc pid 1 listening on 5\n\
             2026-12-01T10:00:20.5Z  WARN tod_core::cloud_sync: cloud sync: refused: 500\n",
        );
        tod_problems::report(&root, "tod-cli", tod_problems::Level::Error, Some("node-a"), "no such node").unwrap();
        let mut reader = reader(&root);
        assert_eq!(reader.poll(), Ok(true));
        let all = reader.entries(&Filter::default());
        let shown: Vec<_> = all.iter().map(|e| (e.source, e.level, e.target.as_str(), e.message.as_str())).collect();
        assert_eq!(
            shown,
            [
                (Source::Tools, Level::Error, "tod-cli", "[node-a] no such node"),
                (Source::Daemon, Level::Warn, "tod_core::cloud_sync", "cloud sync: refused: 500"),
                (Source::Daemon, Level::Info, "", "tod-agentd abc pid 1 listening on 5"),
                (Source::App, Level::Info, "tod_zgx::app", "app started tries=3"),
            ]
        );
        assert_eq!(reader.poll(), Ok(false), "nothing was added");
    }

    #[test]
    fn only_what_was_added_is_read_and_a_half_written_line_waits() {
        let root = root();
        let log = root.join("log/tod.log");
        add(log.clone(), &app_line(1, "INFO", "one"));
        let mut reader = reader(&root);
        reader.poll().unwrap();
        let two = app_line(2, "INFO", "two");
        add(log.clone(), &two[..30]);
        assert_eq!(reader.poll(), Ok(false));
        add(log, &two[30..]);
        assert_eq!(reader.poll(), Ok(true));
        assert_eq!(messages(&reader, &Filter::default()), ["two tries=3", "one tries=3"]);
    }

    #[test]
    fn entries_are_filtered_by_level_source_and_words() {
        let root = root();
        add(root.join("log/tod.log"), &(app_line(1, "DEBUG", "Fetch began") + &app_line(2, "ERROR", "Fetch FAILED badly")));
        add(root.join("daemon/agentd.log"), "2026-12-01T10:00:03Z  WARN tod_core::x: fetch is slow\n");
        let mut reader = reader(&root);
        reader.poll().unwrap();
        let show = |level, source, query: &str| messages(&reader, &Filter { level, source, query: query.into() });
        assert_eq!(show(Level::Warn, None, ""), ["fetch is slow", "Fetch FAILED badly tries=3"]);
        assert_eq!(show(Level::Error, None, ""), ["Fetch FAILED badly tries=3"]);
        assert_eq!(show(Level::Trace, Some(Source::App), ""), ["Fetch FAILED badly tries=3", "Fetch began tries=3"]);
        assert_eq!(show(Level::Trace, None, "badly fetch"), ["Fetch FAILED badly tries=3"]);
        assert_eq!(show(Level::Trace, None, "cORE::x"), ["fetch is slow"], "the part of the program is searched too");
        assert!(show(Level::Trace, Some(Source::Tools), "").is_empty());
    }

    #[test]
    fn a_rotation_loses_and_repeats_nothing() {
        let root = root();
        let log = |n: &str| root.join("log").join(format!("tod.log{n}"));
        add(log(".1"), &app_line(1, "INFO", "a"));
        add(log(""), &app_line(2, "INFO", "b"));
        let mut reader = reader(&root);
        reader.poll().unwrap();
        // More goes in, the file is rolled, and the new one is written.
        add(log(""), &app_line(3, "INFO", "c"));
        std::fs::rename(log(".1"), log(".2")).unwrap();
        std::fs::rename(log(""), log(".1")).unwrap();
        add(log(""), &app_line(4, "INFO", "d"));
        reader.poll().unwrap();
        // Another tod still holds the rolled file open.
        add(log(".1"), &app_line(5, "INFO", "e"));
        reader.poll().unwrap();
        assert_eq!(
            messages(&reader, &Filter::default()),
            ["e tries=3", "d tries=3", "c tries=3", "b tries=3", "a tries=3"]
        );
    }

    #[test]
    fn a_file_emptied_and_written_again_is_read_from_its_start() {
        let root = root();
        let log = root.join("log/tod.log");
        add(log.clone(), &(app_line(1, "INFO", "old") + &app_line(2, "INFO", "older")));
        let mut reader = reader(&root);
        reader.poll().unwrap();
        std::fs::write(&log, app_line(3, "INFO", "new")).unwrap();
        reader.poll().unwrap();
        assert_eq!(messages(&reader, &Filter::default())[0], "new tries=3");
    }

    #[test]
    fn a_large_file_is_read_from_its_end_and_what_is_kept_is_bounded() {
        let root = root();
        let log = root.join("log/tod.log");
        let filler = "x".repeat(900);
        let mut text = app_line(0, "ERROR", "lost to the limit");
        for n in 0..12_000 {
            text.push_str(&app_line(n % 3000, "INFO", &filler));
            if n == 11_000 {
                text.push_str(&app_line(3001, "ERROR", "kept"));
            }
        }
        add(log, &text);
        assert!(text.len() as u64 > READ_LIMIT);
        let mut reader = reader(&root);
        reader.poll().unwrap();
        assert!(reader.has_older());
        assert!(reader.entries(&Filter::default()).len() <= KEEP_ALERTS + KEEP_REST);
        assert!(reader.sources[0].rest.bytes <= KEEP_BYTES);
        let errors = Filter { level: Level::Error, ..Default::default() };
        assert_eq!(messages(&reader, &errors), ["kept tries=3"], "routine lines do not push out an error");
    }

    #[test]
    fn a_panic_is_one_error_with_its_lines_even_when_they_come_later() {
        let root = root();
        let log = root.join("daemon/agentd.log");
        add(log.clone(), "2026-12-01T10:00:03Z  INFO tod: fine\nthread 'main' (1) panicked at src/a.rs:1:2:\n");
        let mut reader = reader(&root);
        reader.poll().unwrap();
        add(log, "called `unwrap()` on None\nnote: run with RUST_BACKTRACE=1\n");
        assert_eq!(reader.poll(), Ok(true));
        let all = reader.entries(&Filter::default());
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].level, Level::Error);
        assert!(all[0].message.ends_with("on None\nnote: run with RUST_BACKTRACE=1"), "{}", all[0].message);
        assert_eq!(all[0].at, at("2026-12-01T10:00:03Z"), "an old line takes the time before it");
    }

    #[test]
    fn only_problems_since_the_start_count_until_they_are_seen() {
        let root = root();
        let log = root.join("log/tod.log");
        // The reader's app started at second 30.
        add(log.clone(), &(app_line(29, "ERROR", "before") + &app_line(31, "ERROR", "at the start") + &app_line(32, "INFO", "x")));
        let mut reader = reader(&root);
        reader.poll().unwrap();
        assert_eq!(reader.unseen(), Unseen { errors: 1, warnings: 0 });
        add(log.clone(), &app_line(33, "WARN", "live"));
        reader.poll().unwrap();
        assert_eq!(reader.unseen(), Unseen { errors: 1, warnings: 1 });
        reader.mark_seen();
        assert_eq!(reader.unseen(), Unseen::default());
        add(log, &app_line(34, "ERROR", "again"));
        reader.poll().unwrap();
        assert_eq!(reader.unseen(), Unseen { errors: 1, warnings: 0 });
    }

    #[test]
    fn a_very_long_entry_is_cut() {
        let root = root();
        add(root.join("log/tod.log"), &app_line(1, "ERROR", &"é".repeat(MESSAGE_LIMIT)));
        let mut reader = reader(&root);
        reader.poll().unwrap();
        assert!(reader.entries(&Filter::default())[0].message.len() < MESSAGE_LIMIT + 100);
    }
}
