//! Slow work for Settings (storage, git, Docker, the network) runs on a thread of
//! its own and reports back to the window (CON-RESPONSIVE-01).

use std::{sync::mpsc, time::Duration};
use zgx_desktop::TaskSpawner;

/// Run `work` off the UI thread, then `done` with its result on the window's.
pub fn run<T: Send + 'static>(
    tasks: &TaskSpawner,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
    done: impl FnOnce(Result<T, String>) + 'static,
) {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        if send.send(work()).is_err() {
            // The window closed before the work finished: nobody is left to tell.
        }
    });
    tasks.spawn(async move {
        let result = loop {
            match receive.try_recv() {
                Ok(result) => break result,
                Err(mpsc::TryRecvError::Empty) => zgx::timer::sleep(Duration::from_millis(40)).await,
                Err(mpsc::TryRecvError::Disconnected) => {
                    break Err("The work stopped before it finished.".into());
                }
            }
        };
        done(result);
    });
}

/// What a job with progress sends back.
enum Message<T> {
    Progress(String),
    Done(Result<T, String>),
}

/// [`run`] for work that reports where it is: `work` is given a function to call
/// with each line of progress, which `progress` receives on the window's thread.
pub fn run_progress<T: Send + 'static>(
    tasks: &TaskSpawner,
    work: impl FnOnce(&mut dyn FnMut(&str)) -> Result<T, String> + Send + 'static,
    progress: impl Fn(String) + 'static,
    done: impl FnOnce(Result<T, String>) + 'static,
) {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let reporter = send.clone();
        let result = work(&mut |line| {
            // The window closed: nobody is left to tell.
            let _ = reporter.send(Message::Progress(line.to_string()));
        });
        let _ = send.send(Message::Done(result));
    });
    tasks.spawn(async move {
        let result = loop {
            match receive.try_recv() {
                Ok(Message::Progress(line)) => progress(line),
                Ok(Message::Done(result)) => break result,
                Err(mpsc::TryRecvError::Empty) => zgx::timer::sleep(Duration::from_millis(40)).await,
                Err(mpsc::TryRecvError::Disconnected) => {
                    break Err("The work stopped before it finished.".into());
                }
            }
        };
        done(result);
    });
}
