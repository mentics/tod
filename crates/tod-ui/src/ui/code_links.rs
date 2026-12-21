//! `path:line` references in data text become links that open the code.
//!
//! [`selectable_text`](super::selectable_text) and `selectable_markdown` link
//! every reference [`find_code_refs`] finds, so an agent's "see
//! `src/foo.rs:42`" can be clicked wherever it is shown. A click dispatches
//! [`OpenCodeRef`]; the view that knows which node the text is about handles
//! it with [`open_code_ref`], and the shell root is the fallback (the task
//! tree's selection). A relative path is resolved against that node's Files
//! directory.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, AppContext as _, ClickEvent, MouseButton, SharedString, Window};
use tod_store::fleet::{
    CodeLocation, FleetStore, code_editors, open_code_location,
};
use uuid::Uuid;

use tod_agent::devcontainer::{NoSshd, install_sshd};
pub use tod_core::code_links::{linkify_html_line, linkify_markdown};

use crate::ui::toast::{
    dismiss_progress_toast, error_toast, error_toast_with_action, info_toast, progress_toast,
};

/// Open a code reference clicked in text. Dispatched by the link, handled by
/// the view that knows the node; never bound to a key.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = code_links, no_json)]
pub struct OpenCodeRef {
    /// The link target: `path`, `path:line`, or `path:line:column`.
    pub target: SharedString,
}

/// The link handler for text views: a code reference dispatches
/// [`OpenCodeRef`], a URL opens in the browser.
pub fn on_link_click(url: &SharedString, event: &ClickEvent, window: &mut Window, cx: &mut App) {
    let opens = match event {
        ClickEvent::Mouse(click) => click.up.button == MouseButton::Left,
        ClickEvent::Keyboard(_) => true,
        _ => false,
    };
    if !opens {
        return;
    }
    if CodeLocation::parse(url).is_some() {
        window.dispatch_action(
            Box::new(OpenCodeRef {
                target: url.clone(),
            }),
            cx,
        );
    } else {
        cx.open_url(url);
    }
}

const OPEN_CODE_PROGRESS: &str = "open-code-ref";

/// Open `target` in the first available code editor, off the UI thread,
/// resolving a relative path against `node`'s Files directory. Failures show
/// as an error toast.
pub fn open_code_ref(
    fleet: Arc<FleetStore>,
    node: Option<Uuid>,
    target: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(location) = CodeLocation::parse(target) else {
        return;
    };
    let Some(editor) = code_editors().first().copied() else {
        error_toast(window, cx, "No code editor is supported on this machine");
        return;
    };
    // Making the node's files (worktree, container, sandbox) can take a while.
    progress_toast(window, cx, OPEN_CODE_PROGRESS, "Opening the code…");
    let task = cx.background_spawn(async move {
        let node = node.map(|node| node.to_string());
        open_code_location(&fleet, editor, node.as_deref(), &location)
    });
    window
        .spawn(cx, async move |cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| dismiss_progress_toast(window, cx, OPEN_CODE_PROGRESS));
            if let Err(err) = result {
                let _ = cx.update(|window, cx| {
                    let message = format!("Open code failed: {err:#}");
                    let Some(missing) = err.downcast_ref::<NoSshd>() else {
                        return error_toast(window, cx, message);
                    };
                    let container = missing.container.clone();
                    let action: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(move |window, cx| {
                        install_sshd_in(container.clone(), window, cx);
                    });
                    error_toast_with_action(
                        window,
                        cx,
                        message,
                        Some(("Install OpenSSH in the container".into(), action)),
                    );
                });
            }
        })
        .detach();
}

/// Install OpenSSH in `container` off the UI thread, and say how it went.
fn install_sshd_in(container: String, window: &mut Window, cx: &mut App) {
    info_toast(window, cx, "Installing OpenSSH in the container…");
    let task = cx.background_spawn(async move { install_sshd(&container) });
    window
        .spawn(cx, async move |cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| match result {
                Ok(()) => info_toast(window, cx, "OpenSSH installed. Open the code again."),
                Err(err) => error_toast(window, cx, format!("{err:#}")),
            });
        })
        .detach();
}

#[cfg(test)]
mod click_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{
        AppContext as _, Context, FocusHandle, InteractiveElement as _, IntoElement, Modifiers,
        ParentElement as _, Render, Styled as _, TestAppContext, Window, div, point, px,
    };
    use gpui_component::Root;

    use super::OpenCodeRef;
    use crate::ui::selectable_text::selectable_text;

    struct LinkHost {
        focus: FocusHandle,
        opened: Rc<RefCell<Vec<String>>>,
    }

    impl Render for LinkHost {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let opened = self.opened.clone();
            div()
                .track_focus(&self.focus)
                .w(px(240.))
                .on_action(move |action: &OpenCodeRef, _, _| {
                    opened.borrow_mut().push(action.target.to_string());
                })
                .child(selectable_text("link-test", "a.rs:3", window, cx))
        }
    }

    #[gpui::test]
    fn clicking_a_reference_dispatches_open_code_ref(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let opened = Rc::new(RefCell::new(Vec::new()));
        let host_opened = opened.clone();
        let (_, cx) = cx.add_window_view(|window, cx| {
            let host = cx.new(|cx| LinkHost {
                focus: cx.focus_handle(),
                opened: host_opened,
            });
            let focus = host.read(cx).focus.clone();
            window.focus(&focus, cx);
            Root::new(host, window, cx)
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.simulate_click(point(px(6.), px(8.)), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(*opened.borrow(), vec!["a.rs:3".to_string()]);
    }
}
