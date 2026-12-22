//! Report a problem (`doc/redesign/status-bar.md`, REQ-REPORT-01): a file the
//! user reviews, saves and shares. Nothing here sends anything.
//!
//! What tod adds is its version, the system, and its recent warnings and
//! errors, with credentials ([`without_credentials`]) and the home directory's
//! path taken out. The user sees that text and can change it before it is
//! saved; a picture of tod's own window goes beside it only when asked for.

use std::{
    fs::OpenOptions,
    io::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
};

use anyhow::{Context as _, Result, bail};
use chrono::{DateTime, Local};
use regex::{Captures, Regex};

use crate::logging::reader::Entry;

/// The most warnings and errors a report holds.
pub const ENTRIES: usize = 40;
/// The most of one entry's text.
const ENTRY_CHARS: usize = 1_200;
/// What stands where a credential was.
pub const REMOVED: &str = "[removed]";

/// The program's own part of a report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub version: String,
    /// What it was built from ([`crate::build_info::BuildInfo::cli_stamp`]).
    pub build: String,
    /// The system it runs on ([`system`]).
    pub system: String,
}

/// The system this runs on: "macOS 15.1 (aarch64)". Runs a program: call it off the UI thread.
pub fn system() -> String {
    let version = if cfg!(target_os = "macos") {
        output("sw_vers", &["-productVersion"]).map(|version| format!("macOS {version}"))
    } else if cfg!(windows) {
        output("cmd", &["/c", "ver"])
    } else {
        std::fs::read_to_string("/etc/os-release").map_err(|error| error.to_string()).and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("PRETTY_NAME="))
                .map(|name| name.trim_matches('"').to_string())
                .ok_or_else(|| "/etc/os-release names no system".into())
        })
    };
    match version {
        Ok(version) => format!("{version} ({})", std::env::consts::ARCH),
        Err(error) => format!("{} ({}), version not read: {error}", std::env::consts::OS, std::env::consts::ARCH),
    }
}

fn output(program: &str, args: &[&str]) -> Result<String, String> {
    let ran = std::process::Command::new(program).args(args).output().map_err(|error| format!("{program}: {error}"))?;
    if !ran.status.success() {
        return Err(format!("{program} ended with {}", ran.status));
    }
    Ok(String::from_utf8_lossy(&ran.stdout).trim().to_string())
}

/// What tod adds to a report: the program, then `entries` (newest first), of
/// which the newest [`ENTRIES`] are kept. `log_error` is why a log could not be
/// read. Credentials and `home`'s path are taken out of all of it.
pub fn collected(program: &Program, entries: &[Arc<Entry>], log_error: Option<&str>, home: Option<&Path>) -> String {
    let mut out = format!("tod {}\nBuild: {}\nSystem: {}\n\n", program.version, program.build, program.system);
    if let Some(error) = log_error {
        out += &format!("{error}\n\n");
    }
    if entries.is_empty() {
        out += "No recent warnings or errors.\n";
    } else {
        out += "Recent warnings and errors, newest first:\n";
        for entry in entries.iter().take(ENTRIES) {
            // Before it is cut: half a token would not be known for one.
            out += &clip(&without_credentials(&entry.text()));
            out.push('\n');
        }
        if entries.len() > ENTRIES {
            out += &format!("({} older ones left out)\n", entries.len() - ENTRIES);
        }
    }
    let out = without_credentials(&out);
    match home.and_then(Path::to_str).filter(|home| home.len() > 1) {
        Some(home) => out.replace(home, "~"),
        None => out,
    }
}

fn clip(text: &str) -> String {
    match text.char_indices().nth(ENTRY_CHARS) {
        Some((end, _)) => format!("{} … (cut)", &text[..end]),
        None => text.to_string(),
    }
}

/// `text` with what looks like a credential replaced by [`REMOVED`]. It would
/// rather take out a harmless word than leave a secret in.
pub fn without_credentials(text: &str) -> String {
    static PRIVATE_KEY: LazyLock<Regex> = LazyLock::new(|| {
        regex(r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|\z)")
    });
    // The user part of an address: https://name:password@host.
    static ADDRESS: LazyLock<Regex> = LazyLock::new(|| regex(r"([A-Za-z][A-Za-z0-9+.-]*://)[^\s/@]+@"));
    static HEADER: LazyLock<Regex> = LazyLock::new(|| {
        regex(r#"(?i)\b((?:proxy-)?authorization|(?:set-)?cookie)("?\s*[:=]\s*"?)[^\r\n"]+"#)
    });
    static BEARER: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)\b(bearer|basic)\s+[A-Za-z0-9._~+/=-]{8,}"));
    static FLAG: LazyLock<Regex> = LazyLock::new(|| {
        regex(r#"(?i)(--[\w-]*(?:token|password|secret|key|credential)[\w-]*[ =])("[^"]*"|'[^']*'|[^\s"']+)"#)
    });
    // `name=value`, `name: value` and `"name": "value"`, for a name that says it is secret.
    static NAMED: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r#"(?i)([\w.-]*(?:password|passwd|passphrase|secret|token|api[_-]?key|access[_-]?key|private[_-]?key|credential|signature|\bsig|\bpwd)(?:[_-]\w+)*)(["']?\s*[=:]\s*)("[^"]*"|'[^']*'|[^\s"',;&)]+)"#,
        )
    });
    // Tokens known by how they start.
    static KNOWN: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r"\b(?:gh[pousr]_[A-Za-z0-9]{16,}|github_pat_\w{16,}|glpat-[\w-]{16,}|sk-[\w-]{16,}|xox[a-z]-[\w-]{10,}|lin_(?:api|oauth)_\w{16,}|(?:AKIA|ASIA)[A-Z0-9]{16}|AIza[\w-]{30,}|npm_\w{30,}|eyJ[\w-]{8,}\.[\w-]+(?:\.[\w-]*)?)",
        )
    });
    static LONG: LazyLock<Regex> = LazyLock::new(|| regex(r"[A-Za-z0-9+_=-]{32,}"));

    let text = PRIVATE_KEY.replace_all(text, REMOVED);
    let text = ADDRESS.replace_all(&text, format!("${{1}}{REMOVED}@"));
    let text = HEADER.replace_all(&text, format!("${{1}}${{2}}{REMOVED}"));
    let text = BEARER.replace_all(&text, format!("${{1}} {REMOVED}"));
    let text = FLAG.replace_all(&text, format!("${{1}}{REMOVED}"));
    let text = NAMED.replace_all(&text, |found: &Captures| {
        // A count of tokens is no token.
        let counts = found[1].to_ascii_lowercase().ends_with("tokens") || found[3].starts_with(REMOVED);
        if counts { found[0].to_string() } else { format!("{}{}{REMOVED}", &found[1], &found[2]) }
    });
    let text = KNOWN.replace_all(&text, REMOVED);
    // Anything else long and random: capitals, small letters and digits together.
    // An id or a commit has no capitals, a path no 32 such characters in a row.
    let text = LONG.replace_all(&text, |found: &Captures| {
        let run = &found[0];
        let has = |kind: fn(&u8) -> bool| run.as_bytes().iter().any(|byte| kind(byte));
        let random = has(u8::is_ascii_uppercase) && has(u8::is_ascii_lowercase) && has(u8::is_ascii_digit);
        if random { REMOVED.to_string() } else { run.to_string() }
    });
    text.into_owned()
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a pattern written here compiles")
}

/// The saved report: what the user wrote, what tod added as they left it, and
/// the picture's name when one goes with it.
pub fn render(description: &str, added: &str, picture: Option<&str>) -> String {
    let description = match description.trim() {
        "" => "(No description)",
        words => words,
    };
    let picture = picture.map(|name| format!("\nPicture of the window: {name}\n")).unwrap_or_default();
    format!("# A problem in tod\n\n{description}\n{picture}\n## Added by tod\n\n{}\n", added.trim_end())
}

/// Where a report is saved unless the user says otherwise.
pub fn directory() -> Result<PathBuf> {
    dirs::download_dir().or_else(dirs::home_dir).context("This system names no Downloads or home directory to save in: choose one")
}

/// The home directory, whose path names the user.
pub fn home() -> Option<PathBuf> {
    dirs::home_dir()
}

/// A new report's file in `directory`.
pub fn suggested_path(directory: &Path, at: DateTime<Local>) -> PathBuf {
    directory.join(format!("tod-problem-{}.md", at.format("%Y-%m-%d-%H%M%S")))
}

/// Saves the report at `path`, with `picture` (a PNG) beside it under the same
/// name. Returns the files written. Never replaces a file, and leaves none
/// behind when it fails.
pub fn save(path: &Path, description: &str, added: &str, picture: Option<&[u8]>) -> Result<Vec<PathBuf>> {
    if !path.is_absolute() {
        bail!("\u{201c}{}\u{201d} is not a full path", path.display());
    }
    let mut written = Vec::new();
    let result = (|| {
        let beside = path.with_extension("png");
        if let Some(picture) = picture {
            if beside == path {
                bail!("the report's own name cannot end in .png");
            }
            create(&beside, picture, &mut written)?;
        }
        let name = picture.and(beside.file_name()).map(|name| name.to_string_lossy().into_owned());
        create(path, render(description, added, name.as_deref()).as_bytes(), &mut written)
    })();
    match result {
        Ok(()) => {
            written.reverse();
            Ok(written)
        }
        Err(error) => {
            let mut error = error;
            for file in &written {
                if let Err(left) = std::fs::remove_file(file) {
                    error = error.context(format!("{} was left behind: {left}", file.display()));
                }
            }
            Err(error)
        }
    }
}

fn create(path: &Path, bytes: &[u8], written: &mut Vec<PathBuf>) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("could not create {}", path.display()))?;
    written.push(path.to_path_buf());
    file.write_all(bytes).with_context(|| format!("could not write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logging::reader::{Level, Source};
    use tod_test_util::scratch_dir;

    fn entry(message: &str) -> Arc<Entry> {
        Arc::new(Entry {
            seq: 1,
            at: chrono::Utc::now(),
            level: Level::Error,
            source: Source::App,
            target: "tod_ui".into(),
            message: message.into(),
        })
    }

    /// Made-up credentials, put together here so that none is written out whole.
    fn secrets() -> Vec<(String, String)> {
        let body = "Ab3dEf6hIj9kLm2nOp5q";
        let of = |line: &str, secret: String| (line.replace("{}", &secret), secret);
        vec![
            of("GitHub said no to {}", format!("ghp_{body}{body}")),
            of("fine-grained {} here", format!("github_pat_{body}_{body}")),
            of("key {}.", format!("sk-ant-{body}{body}")),
            of("slack {}", format!("xoxb-123456-{body}")),
            of("linear {}", format!("lin_api_{body}")),
            of("aws {} used", format!("AKIA{}", "ABCDEFGH12345678")),
            of("jwt {}", format!("eyJhbGciOiJI.{body}.{body}")),
            of("Authorization: Bearer {}", "short-but-secret".into()),
            of("authorization: Basic {}", "dXNlcjpwYXNz".into()),
            of("Cookie: session={}; theme=dark", "s3ss10n".into()),
            of("clone https://joe:{}@github.com/a/b failed", "hunter2".into()),
            of("postgres://app:{}@db.internal:5432/x", "p4ss".into()),
            of("LINEAR_API_KEY={} was refused", "abc".into()),
            of(r#"{"password": "{}", "user": "joe"}"#, "two words".into()),
            of("client_secret: {}", "zzz".into()),
            of("tod-cli x --token {} --json", "tiny".into()),
            of("https://s3/x?X-Amz-Signature={}&y=1", "0f0f0f".into()),
            of("unnamed {} in a line", format!("{body}{body}")),
        ]
    }

    #[test]
    fn credentials_are_taken_out() {
        for (line, secret) in secrets() {
            let clean = without_credentials(&line);
            assert!(!clean.contains(&secret), "{secret} is still in: {clean}");
            assert!(clean.contains(REMOVED), "{clean}");
        }
        let key = "x -----BEGIN OPENSSH PRIVATE KEY-----\nabc\ndef\n-----END OPENSSH PRIVATE KEY----- y";
        assert_eq!(without_credentials(key), format!("x {REMOVED} y"));
        let cut = "-----BEGIN PRIVATE KEY-----\nabc";
        assert_eq!(without_credentials(cut), REMOVED);
    }

    #[test]
    fn what_helps_is_left_in() {
        for line in [
            "Could not open the workspace. database is locked",
            "node 6f1c1d7e-0f0a-4a53-9f33-8a2a0f2f7c11 at commit 1f4f436fd8120beabb2f65084f35a61f6bc0c429",
            "GitHub rejected the token (HTTP 401): it is expired, revoked, or mistyped",
            "context_budget_tokens=200000",
            "crates/tod-core/src/conversation/driver.rs:120 panicked",
        ] {
            assert_eq!(without_credentials(line), line);
        }
    }

    #[test]
    fn a_report_says_the_version_and_the_newest_failures_without_home_or_secrets() {
        let program = Program { version: "0.1.0".into(), build: "abc".into(), system: "macOS 15".into() };
        let mut entries: Vec<_> = (0..ENTRIES + 2).map(|n| entry(&format!("failure {n}."))).collect();
        entries[0] = entry(&format!("cannot read /home/joe/.config/tod with password={}", "hunter2"));
        // A secret over the cut must not leave its first half.
        entries[1] = entry(&format!("{} ghp_{}", "x ".repeat(ENTRY_CHARS / 2 - 40), "Ab3dEf6hIj9kLm2nOp5q".repeat(4)));
        let text = collected(&program, &entries, Some("Could not read a log. denied"), Some(Path::new("/home/joe")));
        assert!(text.starts_with("tod 0.1.0\nBuild: abc\nSystem: macOS 15\n"), "{text}");
        assert!(text.contains("Could not read a log. denied"));
        assert!(text.contains("~/.config/tod") && !text.contains("/home/joe"), "{text}");
        assert!(!text.contains("hunter2") && !text.contains("ghp_"), "{text}");
        assert!(text.contains("failure 39.") && !text.contains("failure 40."), "{text}");
        assert!(text.contains("(2 older ones left out)"));
        assert!(collected(&program, &[], None, None).contains("No recent warnings or errors."));
    }

    #[test]
    fn saving_writes_the_report_and_its_picture_and_never_replaces_a_file() {
        let dir = scratch_dir("problem-report");
        let path = suggested_path(&dir, Local::now());
        let files = save(&path, " It broke \n", "tod 0.1.0\n", Some(b"png")).unwrap();
        assert_eq!(files, [path.clone(), path.with_extension("png")]);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\nIt broke\n") && text.contains("tod 0.1.0"), "{text}");
        assert!(text.contains(files[1].file_name().unwrap().to_str().unwrap()), "it names its picture: {text}");

        // The report is there already: refused, and the new picture is not left behind.
        std::fs::remove_file(&files[1]).unwrap();
        let refused = format!("{:#}", save(&path, "again", "x", Some(b"png")).unwrap_err());
        assert!(refused.contains("could not create"), "{refused}");
        assert!(!files[1].exists());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "the first report is untouched");

        assert!(save(Path::new("here.md"), "", "", None).is_err(), "a relative path would land anywhere");
        assert!(save(&dir.join("none/there.md"), "", "", None).is_err());
        assert!(save(&dir.join("a.png"), "", "", Some(b"png")).is_err());
    }

    #[test]
    fn the_system_is_named() {
        let named = system();
        assert!(named.contains(std::env::consts::ARCH) && !named.contains("not read"), "{named}");
    }
}
