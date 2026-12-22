//! The lifecycle editor as Settings pages (`doc/redesign/lifecycles.md`,
//! "Authoring in ZGX"; `panel-types.md`: a manager inside Settings, not a panel
//! type). **Workflows** holds the list, the chosen workflow's graph and the
//! inspector; **Lifecycle** shows the focused task's lifecycle and its agents.
//! Each page loads when it is chosen; nothing here is a tab or a slot panel.

use crate::{App, lifecycle_editor, shell};
use std::rc::Rc;
use zgx::compose::{View, column, prelude::*};
use zgx_desktop::WindowContext;

/// Settings page names, as `Shell::show_settings_page` takes them.
pub const WORKFLOWS: &str = "Workflows";
pub const LIFECYCLE: &str = "Lifecycle";

const PAGE_HEIGHT: f32 = 720.;

/// Add the two pages under Process and load each when it is chosen.
pub fn register(app: &App, shell: &shell::view::Shell, cx: &mut WindowContext, editor_events: App) {
    let editor = app.clone();
    shell.add_settings_page(shell::settings::Page {
        group: "Process",
        name: WORKFLOWS,
        about: "Define lifecycles, gate them on typed values, preview, publish and assign them.",
        keywords: "lifecycle workflow gate route node publish revision assign preview draft import export",
        sections: Vec::new(),
        build: Rc::new(move || {
            let events = editor_events.clone();
            let view = editor.workflow_editor.view(move |event: lifecycle_editor::Event| events.workflow_event(event));
            #[cfg(feature = "live")]
            if editor.backend.is_some() {
                let proposals = editor.clone();
                return page(
                    column()
                        .w_full()
                        .h_full()
                        .gap(10.)
                        .child(column().w_full().grow().min_h(0.).child(view))
                        .child(editor.workflow_proposals.view(move |command| proposals.workflow_proposals_command(command)))
                        .into(),
                );
            }
            page(view)
        }),
    });
    let panel = app.clone();
    shell.add_settings_page(shell::settings::Page {
        group: "Process",
        name: LIFECYCLE,
        about: "The task in focus: where it is in its lifecycle, what blocks it, and each phase's agent.",
        keywords: "lifecycle phase gate agent skills model effort checks task run",
        sections: Vec::new(),
        build: Rc::new(move || page(panel.lifecycle.view(&panel))),
    });
    let kept = app.effects.clone();
    let (load, page_name) = (app.clone(), shell.settings_page_signal());
    let first = std::cell::Cell::new(true);
    let runtime = cx.ui.runtime.clone();
    let effect = cx.ui.runtime.effect(move || {
        let name = page_name.get();
        if first.replace(false) {
            return;
        }
        if name == WORKFLOWS {
            // What a load reads must not load the page again.
            runtime.untracked(|| {
                load.load_workflows();
                #[cfg(feature = "live")]
                load.workflow_proposals_command(crate::workflow_proposals::Command::Load);
            });
        }
    });
    kept.borrow_mut().push(effect);
    // The Lifecycle page loads each time it opens, for the task then in focus,
    // and only then: what a load reads (busy, the focus, the records) must not
    // load it again, or a save would throw away the open form.
    let (load, shown, runtime) = (app.clone(), shell.clone(), cx.ui.runtime.clone());
    let was_open = std::cell::Cell::new(false);
    let effect = cx.ui.runtime.effect(move || {
        let open = shown.shown_settings_page() == Some(LIFECYCLE);
        if open && !was_open.replace(open) {
            runtime.untracked(|| load.load_lifecycle());
        }
        was_open.set(open);
    });
    kept.borrow_mut().push(effect);
    // The proposals follow the workflow the editor has open.
    #[cfg(feature = "live")]
    {
        let (follower, definition) = (app.clone(), app.workflow_editor.workflow_signal());
        let last = std::cell::RefCell::new(String::new());
        let follow = cx.ui.runtime.effect(move || {
            let id = definition.with(|definition| definition.revision.id.clone());
            if *last.borrow() == id {
                return;
            }
            last.replace(id);
            follower.workflow_proposals_command(crate::workflow_proposals::Command::Load);
        });
        app.effects.borrow_mut().push(follow);
    }
}

fn page(view: View) -> View {
    column().w_full().h(PAGE_HEIGHT).child(view).into()
}
