//! Which application the operating system opens `tod://` links with, and
//! making it this one. A failure is an error that says what failed: nothing
//! here falls back to some other way of registering.

use std::path::{Path, PathBuf};

use crate::link::SCHEME;
#[cfg(target_os = "linux")]
use crate::link::APP_ID;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// This running application opens the links.
    This,
    /// Another application (its path, or its command) does.
    Elsewhere(String),
    /// Nothing is registered.
    Nobody,
}

impl Status {
    pub fn describe(&self) -> String {
        match self {
            Status::This => format!("{SCHEME}:// links open in this app."),
            Status::Elsewhere(who) => format!("{SCHEME}:// links open in {who}, not this app."),
            Status::Nobody => format!("No app is registered for {SCHEME}:// links."),
        }
    }
}

/// The `.app` that holds `exe` (`X.app/Contents/MacOS/exe`), if it is in one.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let bundle = exe.parent()?.parent()?.parent()?;
    (bundle.extension()? == "app" && exe.parent()?.file_name()? == "MacOS")
        .then(|| bundle.to_path_buf())
}

/// Take the links clicked in tod's notifications
/// (`tod_core::notifications::link_socket`) into `links`, so they reach this
/// window however it was started. The newest window takes the socket.
#[cfg(all(feature = "live", unix))]
pub fn listen(path: &Path, links: std::sync::Arc<std::sync::Mutex<Vec<String>>>) -> Result<(), String> {
    use std::{io::Read, os::unix::net::UnixListener, time::Duration};
    let failed = |error: std::io::Error| format!("Clicking a notification cannot reach this window: {}: {error}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(failed(error)),
        _ => {}
    }
    let listener = UnixListener::bind(path).map_err(failed)?;
    std::thread::Builder::new()
        .name("tod-links".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let read = stream.and_then(|stream| {
                    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                    let mut url = String::new();
                    stream.take(4096).read_to_string(&mut url)?;
                    Ok(url)
                });
                match read {
                    Ok(url) => links.lock().unwrap().push(url.trim().to_string()),
                    Err(error) => eprintln!("could not read a clicked link: {error}"),
                }
            }
        })
        .map(|_| ())
        .map_err(failed)
}

pub fn status() -> Result<Status, String> {
    platform::status()
}

pub fn register() -> Result<(), String> {
    platform::register()?;
    match status()? {
        Status::This => Ok(()),
        other => Err(format!(
            "The system accepted the change, but {}{}",
            other.describe().to_lowercase(),
            match &other {
                Status::Elsewhere(who) => platform::competing_copy(who),
                _ => String::new(),
            }
        )),
    }
}

fn this_exe() -> Result<PathBuf, String> {
    std::env::current_exe()
        .and_then(|exe| exe.canonicalize())
        .map_err(|error| format!("Could not find this program's path. {error}"))
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSError, NSString, NSURL};
    use std::{os::unix::fs::MetadataExt, process::Command, sync::mpsc, time::Duration};

    const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

    fn bundle() -> Result<PathBuf, String> {
        let exe = this_exe()?;
        bundle_of(&exe).ok_or_else(|| {
            format!(
                "This copy is not running from an .app bundle ({}), and macOS only hands links to bundles. Install one with scripts/install.sh, or build one with scripts/macos-app.sh, and run that.",
                exe.display()
            )
        })
    }

    /// macOS keeps the choice by bundle identifier, so another copy of this
    /// app that is still registered keeps the links until it is unregistered.
    pub fn competing_copy(who: &str) -> String {
        format!(
            " Another copy of this app is registered there. Remove its registration with: {LSREGISTER} -u \"{who}\""
        )
    }

    pub fn status() -> Result<Status, String> {
        let probe = NSURL::URLWithString(&NSString::from_str(&format!("{SCHEME}://node/x")))
            .ok_or("Could not form a link to look up.")?;
        let handler = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&probe);
        let Some(handler) = handler.and_then(|url| url.path()) else {
            return Ok(Status::Nobody);
        };
        let handler = PathBuf::from(handler.to_string());
        // Compare the folders themselves: the system may report the path in another case.
        let same = |a: &Path, b: &Path| {
            matches!((std::fs::metadata(a), std::fs::metadata(b)),
                (Ok(a), Ok(b)) if (a.dev(), a.ino()) == (b.dev(), b.ino()))
        };
        Ok(match bundle() {
            Ok(mine) if same(&mine, &handler) => Status::This,
            _ => Status::Elsewhere(handler.display().to_string()),
        })
    }

    pub fn register() -> Result<(), String> {
        let bundle = bundle()?;
        let output = Command::new(LSREGISTER)
            .arg("-f")
            .arg(&bundle)
            .output()
            .map_err(|error| format!("Could not run lsregister. {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "lsregister could not register {}. {}",
                bundle.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        // By the bundle's path, not its identifier: other builds share the
        // identifier, and the system would pick one of them.
        let app = NSURL::fileURLWithPath(&NSString::from_str(&bundle.to_string_lossy()));
        let (send, receive) = mpsc::channel();
        let done = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: the system passes null or a live NSError for the duration of the call.
            let error = unsafe { Retained::retain(error) }
                .map(|error| error.localizedDescription().to_string());
            let _ = send.send(error);
        });
        NSWorkspace::sharedWorkspace().setDefaultApplicationAtURL_toOpenURLsWithScheme_completionHandler(
            &app,
            &NSString::from_str(SCHEME),
            Some(&done),
        );
        match receive.recv_timeout(Duration::from_secs(30)) {
            Ok(None) => {}
            Ok(Some(error)) => return Err(format!("macOS refused to set the {SCHEME}:// handler. {error}")),
            Err(_) => return Err(format!("macOS did not answer the request to set the {SCHEME}:// handler.")),
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::process::Command;

    fn desktop_name() -> String {
        format!("{APP_ID}.desktop")
    }

    pub(super) fn desktop_file(exe: &Path) -> String {
        format!(
            "[Desktop Entry]\nType=Application\nName=tod\nExec=\"{}\" %u\nMimeType=x-scheme-handler/{SCHEME};\nNoDisplay=true\n",
            exe.display()
        )
    }

    pub fn status() -> Result<Status, String> {
        let output = Command::new("xdg-mime")
            .args(["query", "default", &format!("x-scheme-handler/{SCHEME}")])
            .output()
            .map_err(|error| format!("Could not run xdg-mime. {error}"))?;
        let handler = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        Ok(if handler.is_empty() {
            Status::Nobody
        } else if handler == desktop_name() && registered_exe_is_this()? {
            Status::This
        } else {
            Status::Elsewhere(handler)
        })
    }

    fn desktop_path() -> Result<PathBuf, String> {
        let home = std::env::var_os("HOME").ok_or("HOME is not set.")?;
        Ok(PathBuf::from(home).join(".local/share/applications").join(desktop_name()))
    }

    fn registered_exe_is_this() -> Result<bool, String> {
        let text = std::fs::read_to_string(desktop_path()?).unwrap_or_default();
        Ok(text == desktop_file(&this_exe()?))
    }

    pub fn competing_copy(_: &str) -> String {
        String::new()
    }

    pub fn register() -> Result<(), String> {
        let path = desktop_path()?;
        std::fs::create_dir_all(path.parent().expect("a file path has a parent"))
            .and_then(|()| std::fs::write(&path, desktop_file(&this_exe()?.as_path())))
            .map_err(|error| format!("Could not write {}. {error}", path.display()))?;
        let output = Command::new("xdg-mime")
            .args(["default", &desktop_name(), &format!("x-scheme-handler/{SCHEME}")])
            .output()
            .map_err(|error| format!("Could not run xdg-mime. {error}"))?;
        if !output.status.success() {
            return Err(format!("xdg-mime failed. {}", String::from_utf8_lossy(&output.stderr).trim()));
        }
        Ok(())
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use std::process::Command;

    fn key() -> String {
        format!(r"HKCU\Software\Classes\{SCHEME}")
    }

    fn command_line(exe: &Path) -> String {
        format!("\"{}\" \"%1\"", exe.display())
    }

    fn reg(args: &[&str]) -> Result<std::process::Output, String> {
        Command::new("reg")
            .args(args)
            .output()
            .map_err(|error| format!("Could not run reg. {error}"))
    }

    pub fn status() -> Result<Status, String> {
        let output = reg(&["query", &format!(r"{}\shell\open\command", key()), "/ve"])?;
        if !output.status.success() {
            return Ok(Status::Nobody);
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let command = text
            .lines()
            .find_map(|line| line.split("REG_SZ").nth(1))
            .map(|value| value.trim().to_owned())
            .unwrap_or_default();
        Ok(if command == command_line(&this_exe()?) {
            Status::This
        } else {
            Status::Elsewhere(command)
        })
    }

    pub fn competing_copy(_: &str) -> String {
        String::new()
    }

    pub fn register() -> Result<(), String> {
        let command = command_line(&this_exe()?);
        for args in [
            vec!["add", &key(), "/ve", "/d", "URL:tod link", "/f"],
            vec!["add", &key(), "/v", "URL Protocol", "/d", "", "/f"],
            vec!["add", &format!(r"{}\shell\open\command", key()), "/ve", "/d", &command, "/f"],
        ] {
            let output = reg(&args)?;
            if !output.status.success() {
                return Err(format!("reg failed. {}", String::from_utf8_lossy(&output.stderr).trim()));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_bundle_holding_an_executable() {
        assert_eq!(
            bundle_of(Path::new("/Apps/tod.app/Contents/MacOS/tod")),
            Some(PathBuf::from("/Apps/tod.app"))
        );
        assert_eq!(bundle_of(Path::new("/repo/target/release/tod")), None);
        assert_eq!(bundle_of(Path::new("/x/Foo.app/Contents/Other/tod")), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn outside_a_bundle_registering_says_so() {
        let error = register().unwrap_err();
        assert!(error.contains("not running from an .app bundle"), "{error}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_desktop_file_claims_the_scheme() {
        let text = platform::desktop_file(Path::new("/opt/my tod"));
        assert!(text.contains("Exec=\"/opt/my tod\" %u"));
        assert!(text.contains("x-scheme-handler/tod;"));
    }
}
