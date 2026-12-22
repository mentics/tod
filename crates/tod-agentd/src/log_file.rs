//! Keeps the daemon's log within a size. The log is this process's stdout and
//! stderr, which whoever started it opened on `agentd.log` (and which the
//! programs it starts inherit), so the file cannot be renamed away: its end is
//! copied to `agentd.log.1` and the file emptied in place. Every writer appends,
//! so each goes on from the start of the emptied file.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The log is rolled once it is larger than this.
const ROLL_AT: u64 = 20 * 1024 * 1024;
/// Rolled files kept (`agentd.log.1`, the newest, to `.4`).
const KEPT: u32 = 4;
/// The most of one log that is kept: a log from before there was a limit can
/// be hundreds of megabytes.
const MOST_KEPT: u64 = KEPT as u64 * ROLL_AT;

/// Roll `log` if it has grown past the limit. Whether it did.
pub(crate) fn keep_within_limit(log: &Path) -> std::io::Result<bool> {
    // Nothing this process logs is lost between the copy and the emptying: it
    // all goes through these two.
    let _out = std::io::stdout().lock();
    let _err = std::io::stderr().lock();
    roll(log, ROLL_AT, MOST_KEPT)
}

fn numbered(log: &Path, suffix: impl std::fmt::Display) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(format!(".{suffix}"));
    name.into()
}

fn roll(log: &Path, limit: u64, most: u64) -> std::io::Result<bool> {
    let missing_is_fine = |result: std::io::Result<()>| match result {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    };
    let mut file = match std::fs::OpenOptions::new().read(true).write(true).open(log) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let len = file.metadata()?.len();
    if len <= limit {
        return Ok(false);
    }
    // Under a name the Log panel does not read until it is whole.
    let partial = numbered(log, "partial");
    let mut copy = std::fs::File::create(&partial)?;
    let from = len.saturating_sub(most);
    file.seek(SeekFrom::Start(from))?;
    let mut reader = std::io::BufReader::new((&file).take(len - from));
    if from > 0 {
        // Start at a whole line.
        std::io::BufRead::skip_until(&mut reader, b'\n')?;
    }
    std::io::copy(&mut reader, &mut copy)?;
    copy.flush()?;
    drop(copy);
    missing_is_fine(std::fs::remove_file(numbered(log, KEPT)))?;
    for n in (1..KEPT).rev() {
        missing_is_fine(std::fs::rename(numbered(log, n), numbered(log, n + 1)))?;
    }
    // Emptied before the copy takes its name, so no line is ever in two files
    // the Log panel reads.
    file.set_len(0)?;
    std::fs::rename(&partial, numbered(log, 1))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: PathBuf) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn a_full_log_is_rolled_and_its_open_writers_go_on() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("agentd.log");
        assert!(!roll(&log, 10, 1000).unwrap(), "no log yet");
        let mut writer = std::fs::OpenOptions::new().create(true).append(true).open(&log).unwrap();
        writer.write_all(b"short\n").unwrap();
        assert!(!roll(&log, 10, 1000).unwrap(), "within the limit");
        for round in 1..=6 {
            writer.write_all(format!("round {round} is long\n").as_bytes()).unwrap();
            assert!(roll(&log, 10, 1000).unwrap());
        }
        writer.write_all(b"after\n").unwrap();
        assert_eq!(read(log.clone()), "after\n", "the same handle appends to the emptied file");
        assert_eq!(read(numbered(&log, 1)), "round 6 is long\n");
        assert_eq!(read(numbered(&log, KEPT)), "round 3 is long\n");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), KEPT as usize + 1, "the oldest are gone");
    }

    #[test]
    fn only_the_end_of_a_huge_log_is_kept_from_a_whole_line() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("agentd.log");
        std::fs::write(&log, "first line\nsecond line\nthird line\n").unwrap();
        assert!(roll(&log, 10, 15).unwrap());
        assert_eq!(read(numbered(&log, 1)), "third line\n");
        assert_eq!(read(log), "");
    }
}
