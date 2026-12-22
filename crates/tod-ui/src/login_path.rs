//! The `PATH` of an app macOS started itself: from the Finder, the Dock, or a
//! `tod://` link. It has only the system's own folders, and the daemon and
//! every agent the app starts inherit it, so `node`, `gh` or `docker` would be
//! missing. This process takes the `PATH` of the user's own shell instead.

use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};

/// A slow shell setup is normal; one that waits for an answer never ends.
const LIMIT: Duration = Duration::from_secs(15);
/// The line before the answer: a shell's setup may print lines of its own.
const MARK: &str = "tod-login-path";

/// Take the user's `PATH`, when `launchd` started this program. Started from a
/// terminal or a script, the process keeps the one it was given.
///
/// Call before any other thread starts: it changes the environment.
pub fn adopt() -> Result<(), String> {
    // SAFETY: getppid has no preconditions.
    if unsafe { libc::getppid() } != 1 {
        return Ok(());
    }
    let failed = |why: String| {
        format!(
            "tod could not read the PATH of your shell, so agents and checks may not find programs such as node or gh. {why} To go on meanwhile, start tod from a terminal."
        )
    };
    let shell = std::env::var("SHELL").map_err(|error| failed(format!("SHELL: {error}.")))?;
    let path = path_of(&shell, LIMIT).map_err(failed)?;
    // SAFETY: the caller has started no other thread.
    unsafe { std::env::set_var("PATH", path) };
    Ok(())
}

/// The `PATH` that `shell` gives a new terminal: as a login shell and an
/// interactive one, since people set it in either's files.
fn path_of(shell: &str, limit: Duration) -> Result<String, String> {
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c", &format!("echo; echo {MARK}; /usr/bin/printenv PATH")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("{shell} did not start: {error}."))?;
    let output = child.stdout.take().expect("stdout is piped");
    let (send, receive) = mpsc::channel();
    // Up to the answer only: something the setup leaves running may keep the
    // output open.
    std::thread::spawn(move || {
        let mut lines = BufReader::new(output).split(b'\n').map_while(Result::ok).map(|line| String::from_utf8_lossy(&line).trim().to_owned());
        let answer = lines.find(|line| line == MARK).and_then(|_| lines.next()).filter(|path| !path.is_empty());
        // The receiver is gone once the limit has passed.
        let _ = send.send(answer);
    });
    let answer = receive.recv_timeout(limit);
    if answer.is_err() {
        child.kill().map_err(|error| format!("{shell} did not answer, and could not be stopped: {error}."))?;
    }
    let status = child.wait().map_err(|error| format!("{shell}: {error}."))?;
    match answer {
        Ok(Some(path)) => Ok(path),
        Ok(None) => Err(format!("{shell} ended without saying it ({status}).")),
        Err(_) => Err(format!("{shell} did not answer in {} seconds.", limit.as_secs())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};

    fn shell(dir: &Path, body: &str) -> String {
        let path = dir.join("shell");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn reads_the_path_past_what_the_setup_prints() {
        let dir = tod_test_util::scratch_dir("tod-login-path-");
        let shell = shell(&dir, "printf 'Welcome'\nPATH=/mine/bin:/usr/bin\nexport PATH\nsleep 30 &\n/bin/sh -c \"$4\"");
        assert_eq!(path_of(&shell, LIMIT), Ok("/mine/bin:/usr/bin".into()));
    }

    #[test]
    fn a_shell_that_fails_or_hangs_is_an_error() {
        let dir = tod_test_util::scratch_dir("tod-login-path-");
        let failing = shell(&dir, "exit 3");
        assert!(path_of(&failing, LIMIT).unwrap_err().contains("exit status: 3"));
        let hanging = shell(&dir, "exec sleep 30");
        assert!(path_of(&hanging, Duration::from_secs(1)).unwrap_err().contains("did not answer"));
        assert!(path_of("/no/such/shell", LIMIT).unwrap_err().contains("did not start"));
    }
}
