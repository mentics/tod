//! The Settings card that makes this app the one `tod://` links open in.

use std::{sync::mpsc, time::Duration};

use zgx::{compose::prelude::*, reactive::Signal};
use zgx_desktop::{TaskSpawner, WindowContext};

use crate::{
    MUTED, PANEL, control,
    link::SCHEME,
    link_handler,
};

#[derive(Clone)]
pub struct Panel {
    status: Signal<String>,
    notice: Signal<String>,
    busy: Signal<bool>,
    tasks: TaskSpawner,
}

impl Panel {
    pub fn new(cx: &WindowContext) -> Self {
        Self {
            status: cx.ui.signal("Checking…".into()),
            notice: cx.ui.signal(String::new()),
            busy: cx.ui.signal(false),
            tasks: cx.tasks.clone(),
        }
    }

    /// Look up who opens links now, off the UI thread.
    pub fn refresh(&self) {
        self.run(link_handler::status, |panel, result| {
            panel.status.set(match result {
                Ok(status) => status.describe(),
                Err(error) => format!("Could not check. {error}"),
            });
        });
    }

    fn register(&self) {
        self.notice.set(String::new());
        self.run(
            || link_handler::register().and_then(|()| link_handler::status()),
            |panel, result| match result {
                Ok(status) => {
                    panel.status.set(status.describe());
                    panel.notice.set(format!("{SCHEME}:// links now open in this app."));
                }
                Err(error) => {
                    panel.notice.set(error);
                    panel.refresh();
                }
            },
        );
    }

    fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&Panel, Result<T, String>) + 'static,
    ) {
        if self.busy.get() {
            return;
        }
        self.busy.set(true);
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(work());
        });
        let panel = self.clone();
        self.tasks.spawn(async move {
            let result = loop {
                match receive.try_recv() {
                    Ok(result) => break result,
                    Err(mpsc::TryRecvError::Empty) => {
                        zgx::timer::sleep(Duration::from_millis(40)).await
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        break Err("The check stopped before it finished.".into());
                    }
                }
            };
            panel.busy.set(false);
            done(&panel, result);
        });
    }

    pub fn view(&self) -> View {
        let panel = self.clone();
        let status = self.status.clone();
        let notice = self.notice.clone();
        column()
            .id("link-settings")
            .w_full()
            .p(14.)
            .gap(10.)
            .bg(rgb(PANEL))
            .rounded(6.)
            .child(text("Links").text_size(17.))
            .child(
                text(format!(
                    "{SCHEME}://node/<id or slug> opens an item here, from a document, a chat or a ticket."
                ))
                .text_color(rgb(MUTED))
                .text_wrap(true),
            )
            .child(text_signal(move || status.get()).text_wrap(true))
            .child(
                row().gap(10.).items_center().child(
                    control(format!("Open {SCHEME}:// links in this app"))
                        .id("register-link-handler")
                        .on_click(move || panel.register()),
                ),
            )
            .child(text_signal(move || notice.get()).text_color(rgb(MUTED)).text_wrap(true))
    }
}
