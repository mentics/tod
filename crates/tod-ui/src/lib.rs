mod app_icon;
mod chat;
#[cfg(feature = "agent-socket")]
mod driver;
mod icons;
mod list;
mod collection;
mod markdown;
mod links;
mod appearance;
mod shell;
mod text_box;
mod theme;
mod lifecycle;
mod link;
mod link_handler;
mod link_settings;
#[cfg(feature = "live")]
mod settings;
mod graph_view;
mod lifecycle_editor;
mod undo_scope;
mod lifecycle_form;
mod lifecycle_settings;
mod form;
#[cfg(feature = "live")]
mod files_impact;
mod first_run;
#[cfg(feature = "live")]
mod task_setup;
#[cfg(feature = "live")]
mod improvement_settings;
#[cfg(feature = "live")]
mod live;
mod log;
#[cfg(target_os = "macos")]
mod login_path;
#[cfg(feature = "live")]
mod live_outline;
#[cfg(feature = "live")]
mod workflow_assets;
#[cfg(feature = "live")]
mod workflow_proposals;
mod report;
mod saved;
#[cfg(feature = "live")]
mod smoke_support;
mod workflow_runs;
mod workspace;

use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};
use tod_palette::{Context, Effect, Palette, ResultRow};
use workspace::Workspace;
use zgx::text_layout::TextOverflow;
use zgx::{
    compose::{NodeHandle, ViewHandle, prelude::*},
    input::{EventContext, EventPhase, InputEvent, Key, Modifiers, PointerButton},
    reactive::Signal,
};
use zgx_desktop::{Application, ApplicationEvent, WindowContext, WindowOptions};

const COLLECTIONS: &str = collection::ID;
use zgx::theme::{ColorToken, tok};

// Panel colours are zgx theme tokens, so Settings › Appearance restyles them live.
const INK: ColorToken = tok::TEXT_PRIMARY;
const MUTED: ColorToken = tok::TEXT_SECONDARY;
/// An inset field or card inside a panel.
const BACKGROUND: ColorToken = tok::INPUT_BG;
const PANEL: ColorToken = tok::SURFACE_RAISED;
const LINE: ColorToken = tok::BORDER;
/// The selected or active row.
const ACCENT: ColorToken = tok::SELECTION_ITEM;
const ROW_HEIGHT: f32 = 30.;
const HEADING_HEIGHT: f32 = 24.;
const RESULTS_HEIGHT: f32 = 300.;

#[derive(Clone, Copy, PartialEq)]
enum Surface {
    Collections,
    WorkflowRun,
    #[cfg(feature = "live")]
    WorkflowActions,
    Settings,
}

#[derive(Clone)]
struct App {
    workspace: Signal<Workspace>,
    chat: chat::Chats,
    collections: Option<collection::Panels>,
    lifecycle: lifecycle::Panel,
    workflow_editor: lifecycle_editor::Editor,
    workflow_runs: workflow_runs::Panel,
    #[cfg(feature = "live")]
    workflow_proposals: workflow_proposals::Panel,
    #[cfg(feature = "live")]
    workflow_assets: workflow_assets::Panel,
    link_settings: link_settings::Panel,
    #[cfg(feature = "live")]
    improvement_settings: improvement_settings::Panel,
    #[cfg(feature = "live")]
    draft_generation: Rc<RefCell<Option<(String, u64)>>>,
    #[cfg(feature = "live")]
    workflow_busy: Signal<bool>,
    #[cfg(feature = "live")]
    outline: Option<collection::OutlinePanel>,
    surface: Signal<Surface>,
    effects: Rc<RefCell<Vec<zgx::reactive::Effect>>>,
    /// The window's shell, once mounted.
    shell: Rc<RefCell<Option<shell::view::Shell>>>,
    palette: Signal<Option<Palette>>,
    /// The palette command waiting for the keys to give it (Shift+Enter on it).
    assigning: Signal<Option<Assigning>>,
    /// Command shortcuts, given from the palette or in Settings; the window runs a command by its key.
    #[cfg(feature = "live")]
    command_keys: Rc<RefCell<Option<settings::CommandKeysUi>>>,
    open: Signal<bool>,
    draft: Signal<String>,
    scroll: Signal<f32>,
    error: Signal<String>,
    input: Rc<RefCell<Option<NodeHandle>>>,
    /// The window's Report a problem dialog.
    report: report::Report,
    usage_path: Option<PathBuf>,
    /// The command use counts already written to `tod.db`: only what this
    /// window counted beyond them is added, so two windows never overwrite each other.
    #[cfg(feature = "live")]
    written_uses: Rc<RefCell<BTreeMap<String, u32>>>,
    #[cfg(feature = "live")]
    backend: Option<live::Backend>,
    /// The window's one dialog for a change that removes a task's files.
    #[cfg(feature = "live")]
    files_impact: Option<files_impact::FilesImpact>,
    /// The task the Lifecycle page is to show next, when it is not the one in focus.
    #[cfg(feature = "live")]
    lifecycle_target: Rc<RefCell<Option<String>>>,
    #[cfg(feature = "live")]
    tasks: zgx_desktop::TaskSpawner,
}

/// A palette command being given a key: which, and what the last key pressed said.
#[derive(Clone, PartialEq)]
struct Assigning {
    id: String,
    label: String,
    /// Why the last key was refused; empty while waiting for the first.
    message: String,
}

impl App {
    /// The key of palette command `id` as the person set it, else `built_in`.
    fn shortcut_of(&self, id: &str, built_in: &str) -> String {
        #[cfg(feature = "live")]
        if let Some(label) = self.command_keys.borrow().as_ref().and_then(|keys| keys.label_of(id)) {
            return label;
        }
        let _ = id;
        built_in.to_string()
    }

    fn open(&self, invoked: Option<&str>, actions: bool) {
        self.draft.set(String::new());
        self.error.set(String::new());
        self.assigning.set(None);
        self.scroll.set(0.);
        let Some(palette) = self.build_palette(invoked, actions) else { return };
        self.palette.set(Some(palette));
        self.open.set(true);
    }

    /// The palette as it would open now, for the focused panel and selection.
    fn build_palette(&self, invoked: Option<&str>, actions: bool) -> Option<Palette> {
        let mut extra: Vec<tod_palette::Item> = self
            .collections
            .as_ref()
            .map_or_else(Vec::new, |panels| panels.search_items().collect());
        // The shell's own: layout and panel commands, the views, Settings pages.
        let mut commands = Vec::new();
        if let Some(shell) = self.shell.borrow().as_ref() {
            let offer = shell.palette_offer();
            commands = offer
                .commands
                .iter()
                .map(|command| tod_palette::Command {
                    id: intern(&command.id),
                    label: intern(&command.label),
                    plural: None,
                    aliases: intern(&command.aliases),
                    detail: "",
                    shortcut: intern(&self.shortcut_of(&command.id, &command.shortcut)),
                    target: tod_palette::Target::Global,
                })
                .collect();
            extra.extend(offer.views.iter().enumerate().map(|(index, name)| tod_palette::Item {
                id: format!("view:{index}"),
                title: name.clone(),
                kind: tod_palette::Kind::View,
                scope: None,
            }));
            extra.extend(offer.pages.iter().map(|(name, group)| tod_palette::Item {
                id: format!("settings:{name}"),
                title: (*name).to_string(),
                kind: tod_palette::Kind::SettingsPage,
                scope: Some((*group).to_string()),
            }));
            extra.extend(offer.sections.iter().map(|(page, section)| tod_palette::Item {
                id: format!("settings:{page}#{section}"),
                title: (*section).to_string(),
                kind: tod_palette::Kind::SettingsSection,
                scope: Some((*page).to_string()),
            }));
        }
        let context = if self.surface.get() == Surface::Collections {
            // A task's own commands act on the current one; with none, on the collection.
            self.collections.as_ref().map(|panels| {
                let task = panels.current_item().filter(|item| item.kind == "Task");
                // The panels may hold a task the workspace's records do not yet:
                // the palette offers its commands only for an item it knows.
                if let Some(task) = &task
                    && self.workspace.with(|workspace| workspace.record(&task.id).is_none())
                {
                    extra.push(tod_palette::Item {
                        id: task.id.to_string(),
                        title: task.name.to_string(),
                        kind: tod_palette::Kind::Task,
                        scope: None,
                    });
                }
                Context {
                    focused: Some(task.map_or_else(|| collection::ID.to_string(), |task| task.id.to_string())),
                    ..Default::default()
                }
            })
        } else {
            None
        };
        #[cfg(feature = "live")]
        let context = context.or_else(|| {
            if self.surface.get() != Surface::Collections {
                return None;
            }
            self.outline.as_ref()?.palette_context()
        });
        let shortcuts = self.workspace_command_keys();
        Some(self.workspace.with(|workspace| workspace.palette(invoked, actions, extra, commands, context, &shortcuts)))
    }

    /// The keys of the commands the workspace defines, by command id.
    fn workspace_command_keys(&self) -> BTreeMap<&'static str, &'static str> {
        let mut keys = BTreeMap::new();
        #[cfg(feature = "live")]
        if let Some(ui) = self.command_keys.borrow().as_ref() {
            for id in workspace::command_ids() {
                if let Some(label) = ui.label_of(id) {
                    keys.insert(id, intern(&label));
                }
            }
        }
        keys
    }

    fn current(&self) -> Option<Palette> {
        let mut palette = self.palette.get()?;
        palette.set_query(self.draft.get());
        Some(palette)
    }

    fn show_collections(&self) {
        if let Some(panels) = &self.collections {
            self.surface.set(Surface::Collections);
            panels.focus();
        }
    }

    #[cfg(feature = "live")]
    fn open_saved_outline(&self, id: &str) -> bool {
        let (Some(outline), Some(backend)) = (&self.outline, &self.backend) else {
            return false;
        };
        let title = self.workspace.with(|workspace| {
            workspace
                .record(id)
                .filter(|record| record.item.kind == tod_palette::Kind::Collection)
                .map(|record| record.item.title.clone())
        });
        let Some(title) = title else {
            return false;
        };
        let mut workspace = self.workspace.get();
        if let Err(error) = workspace.apply(Effect::Open(id.into())) {
            self.error.set(error);
            return true;
        }
        self.workspace.set(workspace);
        self.open.set(false);
        let request = outline.begin(title);
        self.surface.set(Surface::Collections);
        let task = backend.load_outline(id.into());
        let app = self.clone();
        let outline = outline.clone();
        self.tasks.spawn(async move {
            let result = task
                .await
                .unwrap_or_else(|error| Err(format!("Outline worker failed. {error}")));
            if outline.finish(request, result)
                && app.surface.get() == Surface::Collections
                && !app.open.get()
            {
                outline.focus();
            }
        });
        true
    }

    /// Keep the shell showing what the app's surface and chat ask for.
    /// A command ran, from the palette, a menu or its key: it counts toward ranking
    /// (`doc/ui/command-palette.md`: by command, whatever the target).
    fn record_command_use(&self, id: &str) {
        let mut workspace = self.workspace.get();
        workspace.record_use(id);
        self.save_frequency(&mut workspace);
        self.workspace.set(workspace);
    }

    fn attach_shell(&self, shell: &shell::view::Shell, cx: &mut WindowContext) {
        *self.shell.borrow_mut() = Some(shell.clone());
        let used = self.clone();
        shell.set_command_used(Rc::new(move |id| used.record_command_use(id)));
        let surface = self.surface.clone();
        let has_collection = self.collections.is_some() || {
            #[cfg(feature = "live")]
            {
                self.outline.is_some()
            }
            #[cfg(not(feature = "live"))]
            {
                false
            }
        };
        let first = std::cell::Cell::new(true);
        let follow = shell.clone();
        // The Collections button shows the first saved collection.
        let first_collection = self
            .collections
            .as_ref()
            .and_then(|panels| panels.collections().into_iter().next().map(|(id, _)| id))
            .unwrap_or_else(|| COLLECTIONS.to_string());
        let first_collection: Rc<str> = first_collection.into();
        let panel_for = Rc::new(move |surface: Surface| match surface {
            Surface::Collections if has_collection => Some(shell::layout::Panel::Collection(first_collection.to_string())),
            _ => None,
        });
        let panel_for_effect = panel_for.clone();
        let surface_effect = {
            let surface = surface.clone();
            cx.ui.runtime.effect(move || {
                let current = surface.get();
                // The starting surface is set from the saved view, below.
                if first.replace(false) {
                    return;
                }
                if let Some(panel) = panel_for_effect(current) {
                    follow.reveal(&panel);
                }
            })
        };
        // The focused slot's panel decides the surface, so the palette's context and the
        // old `show_*` commands keep describing what the user is looking at.
        let focus_shell = shell.clone();
        let surface_of_focus = self.surface.clone();
        let last = std::cell::RefCell::new(None::<shell::layout::Panel>);
        let focus_effect = cx.ui.runtime.effect(move || {
            let layout = focus_shell.state.with(|state| state.views.layout().clone());
            let focused = layout.panel(layout.focus()).cloned();
            if *last.borrow() == focused {
                return;
            }
            last.replace(focused.clone());
            let wanted = match focused {
                Some(shell::layout::Panel::Collection(_)) if has_collection => Surface::Collections,
                _ => return,
            };
            let current = surface_of_focus.with_untracked(|surface| *surface);
            let matches = panel_for(current) == panel_for(wanted);
            if !matches {
                surface_of_focus.set(wanted);
            }
        });
        self.effects.borrow_mut().extend([surface_effect, focus_effect]);
        let state = shell.state.clone();
        self.effects.borrow_mut().push(self.chat.follow_layout(Rc::new(move || state.with(|s| s.views.layout().clone()))));
        // Each conversation follows what its own slot is pinned to
        // (REQ-FOLLOW-01): it opens the chat for the item it shows, as that changes.
        if let Some(panels) = self.collections.clone() {
            let (app, state, tasks) = (self.clone(), shell.state.clone(), cx.tasks.clone());
            let last = RefCell::new(std::collections::HashMap::<shell::layout::SlotId, String>::new());
            let effect = cx.ui.runtime.effect(move || {
                let layout = state.with(|s| s.views.layout().clone());
                let slots: Vec<_> =
                    layout.slots().filter(|s| layout.panel(*s) == Some(&shell::layout::Panel::Conversation)).collect();
                last.borrow_mut().retain(|slot, _| slots.contains(slot));
                for slot in slots {
                    let Some(id) = panels.shown(&layout, slot) else { continue };
                    if last.borrow().get(&slot) == Some(&id) {
                        continue;
                    }
                    last.borrow_mut().insert(slot, id.clone());
                    let app = app.clone();
                    tasks.spawn(async move { app.follow_chat(slot, &id) });
                }
            });
            self.effects.borrow_mut().push(effect);
        }
    }

    /// Keep the palette's items and the Tasks panel current as the data root
    /// changes: reload the records on each change notice. A failure is shown
    /// in the Tasks panel's message line, never dropped.
    #[cfg(feature = "live")]
    fn follow_data(&self) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        let workspace = self.workspace.clone();
        let lifecycle = self.lifecycle.clone();
        let mut changes = backend.changes();
        self.tasks.spawn(async move {
            const FAILED: &str = "Could not refresh from the data. ";
            while let Some(event) = changes.recv().await {
                let result = match event {
                    Ok(()) => backend
                        .reload_records()
                        .await
                        .unwrap_or_else(|error| Err(format!("The reload worker failed. {error}"))),
                    Err(error) => Err(error),
                };
                // The lifecycle panel's node, if one is open.
                if let Some(node) = lifecycle.data.with(|data| data.node.clone())
                    && result.is_ok()
                {
                    match backend.load_lifecycle(node).await {
                        Ok(Ok(data)) => lifecycle.refresh(data),
                        Ok(Err(error)) => {
                            lifecycle.notice.set(error);
                        }
                        Err(error) => {
                            lifecycle
                                .notice
                                .set(format!("Could not refresh lifecycle details. {error}"));
                        }
                    }
                }
                workspace.update(|workspace| match result {
                    Ok(records) => {
                        workspace.replace_records(records);
                        if workspace.message.starts_with(FAILED) {
                            workspace.message.clear();
                        }
                    }
                    Err(error) => workspace.message = format!("{FAILED}{error}"),
                });
            }
        });
    }

    /// Open the Lifecycle settings page on `node`.
    #[cfg(feature = "live")]
    fn open_lifecycle_of(&self, node: uuid::Uuid, shell: &shell::view::Shell) {
        self.lifecycle_target.replace(Some(node.to_string()));
        shell.open_settings_page(lifecycle_settings::LIFECYCLE);
        // The page was open already, or loads later: either way it is asked for once.
        if self.lifecycle_target.borrow().is_some() {
            self.load_lifecycle();
        }
    }

    /// Load the Lifecycle settings page for the task in focus.
    fn load_lifecycle(&self) {
        if self.lifecycle.busy.get() {
            return;
        }
        #[cfg(feature = "live")]
        let outlined = self
            .outline
            .as_ref()
            .and_then(|outline| outline.palette_context()?.focused);
        #[cfg(feature = "live")]
        let outlined = self.lifecycle_target.take().or(outlined);
        #[cfg(not(feature = "live"))]
        let outlined: Option<String> = None;
        #[cfg(feature = "live")]
        let live = self.backend.is_some();
        #[cfg(not(feature = "live"))]
        let live = false;
        let snapshot = self.workspace.with(|workspace| {
            let id = outlined.as_deref().unwrap_or_default();
            workspace
                .record(id)
                .filter(|record| {
                    use tod_palette::Kind::*;
                    record.item.kind == Task
                        || (live && matches!(record.item.kind, Node | ProductDefinition))
                })
                .map(|record| (id.to_owned(), record.item.title.clone()))
        });
        #[cfg(feature = "live")]
        if let (Some(backend), Some((id, title))) = (&self.backend, snapshot.as_ref()) {
            self.lifecycle.open(lifecycle::Data {
                node: Some(id.clone()),
                title: title.clone(),
                ..Default::default()
            });
            self.lifecycle.busy.set(true);
            self.lifecycle
                .notice
                .set("Loading lifecycle details…".into());
            let task = backend.load_lifecycle(id.clone());
            let (panel, app) = (self.lifecycle.clone(), self.clone());
            self.tasks.spawn(async move {
                let result = task.await;
                panel.busy.set(false);
                match result {
                    Ok(Ok(data)) => panel.open(data),
                    Ok(Err(error)) => {
                        panel.notice.set(error);
                    }
                    Err(error) => {
                        panel
                            .notice
                            .set(format!("Could not load lifecycle details. {error}"));
                    }
                }
                // Another task was asked for while this one loaded.
                if app.lifecycle_target.borrow().is_some() {
                    app.load_lifecycle();
                }
            });
            return;
        }
        let mut data = lifecycle::Data::default();
        if let Some((_, title)) = snapshot {
            data.title = title;
            data.phase = "review".into();
        }
        self.lifecycle.open(data);
    }

    /// Load the Workflows settings page: the library and the open draft.
    fn load_workflows(&self) {
        self.workflow_event(lifecycle_editor::Event::Refresh);
    }

    fn workflow_event(&self, event: lifecycle_editor::Event) {
        #[cfg(feature = "live")]
        if matches!(event, lifecycle_editor::Event::ManageActions) && self.backend.is_some() {
            self.surface.set(Surface::WorkflowActions);
            self.workflow_assets_command(workflow_assets::Command::Load);
            return;
        }
        #[cfg(feature = "live")]
        if let Some(backend) = &self.backend {
            if self.workflow_busy.get() {
                return;
            }
            let submitted = match &event {
                lifecycle_editor::Event::Save { definition, .. }
                | lifecycle_editor::Event::Publish { definition, .. } => Some(definition.clone()),
                _ => None,
            };
            let generation = submitted.as_ref().and_then(|definition| {
                self.draft_generation
                    .borrow()
                    .as_ref()
                    .filter(|(id, _)| id == &definition.revision.id)
                    .map(|(_, generation)| *generation)
            });
            self.workflow_busy.set(true);
            self.workflow_editor.set_busy(true);
            let task = backend.workflow_catalog(event, generation);
            let app = self.clone();
            self.tasks.spawn(async move {
                let result = task.await;
                app.workflow_busy.set(false);
                app.workflow_editor.set_busy(false);
                match result {
                    Ok(Ok(update)) => {
                        if let Some(draft) = update.draft {
                            app.draft_generation.replace(Some((
                                draft.definition.revision.id.clone(),
                                draft.generation,
                            )));
                            if let Some(submitted) = submitted {
                                app.workflow_editor.accept_saved(
                                    draft.title,
                                    draft.definition,
                                    submitted,
                                );
                            } else {
                                app.workflow_editor.open(draft.title, draft.definition);
                            }
                        }
                        app.workflow_editor.update_library(update.library);
                        app.workflow_editor.set_actions(update.actions);
                        app.workflow_editor.status(update.notice);
                    }
                    Ok(Err(error)) => app.workflow_editor.status(error),
                    Err(error) => app
                        .workflow_editor
                        .status(format!("Workflow catalog failed. {error}")),
                }
            });
            return;
        }
        if !matches!(event, lifecycle_editor::Event::Refresh) {
            self.workflow_editor
                .status("Open a live TOD data root to save workflow drafts.".into());
        }
    }

    #[cfg(feature = "live")]
    #[cfg(feature = "live")]
    fn workflow_proposals_command(&self, command: workflow_proposals::Command) {
        let Some(backend) = &self.backend else {
            self.workflow_proposals
                .notice
                .set("Open a live TOD data root to record proposals.".into());
            return;
        };
        let panel = self.workflow_proposals.clone();
        if panel.busy.get() {
            return;
        }
        let workflow = self.workflow_editor.workflow_id();
        panel.workflow.set(workflow.clone());
        if workflow.is_empty() {
            return;
        }
        panel.busy.set(true);
        let task = backend.workflow_proposals(workflow, command);
        self.tasks.spawn(async move {
            let result = task.await;
            panel.busy.set(false);
            match result {
                Ok(Ok(update)) => panel.accept(update.proposals, update.candidates, update.measurements, update.notice),
                Ok(Err(error)) => {
                    panel.notice.set(error);
                }
                Err(error) => {
                    panel.notice.set(format!("Workflow proposals failed. {error}"));
                }
            }
        });
    }

    fn workflow_assets_command(&self, command: workflow_assets::Command) {
        let Some(backend) = &self.backend else { return };
        if self.workflow_assets.busy.get() {
            return;
        }
        let panel = self.workflow_assets.clone();
        let editor = self.workflow_editor.clone();
        panel.busy.set(true);
        panel.status.set(String::new());
        let task = backend.workflow_assets(command);
        self.tasks.spawn(async move {
            let result = task.await;
            panel.busy.set(false);
            match result {
                Ok(Ok(update)) => {
                    editor.set_actions(
                        update
                            .library
                            .iter()
                            .map(|asset| (asset.spec.title.clone(), asset.revision.clone()))
                            .collect(),
                    );
                    panel.library.set(update.library);
                    if let Some(history) = update.history {
                        panel.history.set(history);
                    }
                    if let Some(saved) = update.saved {
                        panel.status.set(format!(
                            "Published action revision {}.",
                            saved.revision.number
                        ));
                        panel.open_published(saved);
                    }
                }
                Ok(Err(error)) => {
                    panel.status.set(error);
                }
                Err(error) => {
                    panel.status.set(format!("Agent actions failed. {error}"));
                }
            }
        });
    }

    fn show_workflow_run(&self) {
        let task = self
            .lifecycle
            .data
            .with(|data| data.node.clone().map(|id| (id, data.title.clone())));
        self.open_workflow_run(task);
    }

    fn open_workflow_run(&self, task: Option<(String, String)>) {
        if self.workflow_runs.busy.get() {
            return;
        }
        self.surface.set(Surface::WorkflowRun);
        self.workflow_runs.open(task);
        self.workflow_run_command(workflow_runs::Command::Load);
    }

    fn workflow_run_command(&self, command: workflow_runs::Command) {
        #[cfg(feature = "live")]
        if let (Some(backend), Some((task, title))) = (&self.backend, self.workflow_runs.task.get())
        {
            if self.workflow_runs.busy.get() {
                return;
            }
            let panel = self.workflow_runs.clone();
            panel.command_revision.set(panel.command_revision.get() + 1);
            let progress = match &command {
                workflow_runs::Command::PrepareFiles => "Preparing the worktree and its submodules…",
                workflow_runs::Command::RunAgent(_) => "Starting the runner…",
                _ => "",
            };
            panel.notice.set(progress.into());
            panel.busy.set(true);
            let expected = task.clone();
            let operation = backend.workflow_run(task, title, command);
            self.tasks.spawn(async move {
                let outcome = operation.await;
                panel.busy.set(false);
                if !panel
                    .task
                    .with(|task| task.as_ref().is_some_and(|(id, _)| id == &expected))
                {
                    return;
                }
                match outcome {
                    Ok(Ok((snapshot, notice))) => {
                        panel.state.set(snapshot);
                        panel.notice.set(notice);
                    }
                    Ok(Err(error)) => {
                        panel.notice.set(error);
                    }
                    Err(error) => {
                        panel.notice.set(format!("Workflow action failed. {error}"));
                    }
                }
            });
            return;
        }
        let _ = command;
    }

    #[cfg(feature = "live")]
    fn follow_workflow_run(&self) {
        let Some(backend) = self.backend.clone() else { return };
        let surface = self.surface.clone();
        let panel = self.workflow_runs.clone();
        let mut changes = backend.changes();
        self.tasks.spawn(async move {
            while let Some(event) = changes.recv().await {
                if let Err(error) = event {
                    panel.notice.set(format!("Could not follow the run. {error}"));
                    continue;
                }
                if surface.get() != Surface::WorkflowRun || !panel.follows_progress() {
                    continue;
                }
                let Some((task, title)) = panel.task.get() else { continue };
                let revision = panel.command_revision.get();
                let result = backend.workflow_run(task, title, workflow_runs::Command::Load).await;
                if let Ok(Ok((snapshot, _))) = result
                    && surface.get() == Surface::WorkflowRun
                    && panel.command_revision.get() == revision
                    && panel.follows_progress()
                    && panel.state.with(|state| *state != snapshot)
                {
                    panel.state.set(snapshot);
                    panel.notice.set(String::new());
                }
            }
        });
    }

    fn save_lifecycle(&self, edit: lifecycle_form::Edit) {
        #[cfg(feature = "live")]
        if let (Some(backend), Some(id)) = (&self.backend, self.lifecycle.data.with(|data| data.node.clone())) {
            if self.lifecycle.busy.get() {
                return;
            }
            let panel = self.lifecycle.clone();
            panel.busy.set(true);
            panel.notice.set("Saving…".into());
            let task = backend.save_lifecycle(id, edit);
            self.tasks.spawn(async move {
                let result = task.await;
                panel.busy.set(false);
                match result {
                    Ok(Ok(data)) => {
                        panel.data.set(data);
                        panel.saved();
                    }
                    Ok(Err(error)) => {
                        panel.notice.set(error);
                    }
                    Err(error) => {
                        panel.notice.set(format!("Could not save lifecycle settings. {error}"));
                    }
                }
            });
            return;
        }
        #[cfg(not(feature = "live"))]
        drop(edit);
        self.lifecycle.notice.set("Open a live TOD data root to change the lifecycle config.".into());
    }

    fn escape(&self) {
        if let Some(mut palette) = self.current()
            && palette.back()
        {
            self.show_page(palette);
        } else {
            self.open.set(false);
        }
    }

    fn show_page(&self, palette: Palette) {
        self.draft.set(palette.query().to_owned());
        self.error.set(String::new());
        self.scroll.set(0.);
        self.reveal(&palette);
        self.palette.set(Some(palette));
        if let Some(input) = self.input.borrow().as_ref() {
            input.focus();
        }
    }

    fn reveal(&self, palette: &Palette) {
        let Some(index) = palette.active() else {
            return;
        };
        let headings = palette
            .sections()
            .partition_point(|section| section.start <= index);
        let bottom = (index + 1) as f32 * ROW_HEIGHT + headings as f32 * HEADING_HEIGHT;
        let top = bottom - ROW_HEIGHT;
        let offset = self.scroll.get();
        if top < offset {
            self.scroll.set((top - HEADING_HEIGHT).max(0.));
        }
        if bottom > offset + RESULTS_HEIGHT {
            self.scroll.set(bottom - RESULTS_HEIGHT);
        }
    }

    fn commit(&self, mut palette: Palette, index: usize) {
        let Some(effect) = palette.activate(index) else {
            self.show_page(palette);
            return;
        };
        // The shell's own: a layout or panel command, a view, a Settings page.
        let shell_effect = match &effect {
            Effect::Run { command, .. } if command.starts_with("shell:") => Some(command.to_string()),
            Effect::Open(id) if id.starts_with("view:") || id.starts_with("settings:") => Some(id.clone()),
            _ => None,
        };
        if let Some(what) = shell_effect {
            let shell = self.shell.borrow().clone();
            self.open.set(false);
            let Some(shell) = shell else {
                self.error.set("This window has no shell to run that in.".into());
                return;
            };
            if let Some(view) = what.strip_prefix("view:") {
                match view.parse::<usize>() {
                    Ok(index) => shell.switch_view(index),
                    Err(error) => {
                        self.error.set(format!("That view cannot be found ({view}: {error})."));
                    }
                }
            } else if let Some(target) = what.strip_prefix("settings:") {
                match target.split_once('#') {
                    Some((page, section)) => {
                        if !shell.open_settings_section(page, section) {
                            self.error.set(format!("There is no section {section} on the Settings page {page}."));
                        }
                    }
                    None => {
                        if !shell.open_settings_page(target) {
                            self.error.set(format!("There is no Settings page called {target}."));
                        }
                    }
                }
            } else if !shell.run_palette_command(&what) {
                self.error.set(format!("Unknown command {what}."));
            }
            return;
        }
        if let Effect::Run { command: "conversation", targets } = &effect
            && let [id] = targets.as_slice()
        {
            let mut workspace = self.workspace.get();
            workspace.record_use("conversation");
            self.save_frequency(&mut workspace);
            self.workspace.set(workspace);
            self.open.set(false);
            self.open_chat(id);
            return;
        }
        #[cfg(feature = "live")]
        if let Effect::Run { command, targets } = &effect
            && let [id] = targets.as_slice()
            && collection::runner::PALETTE.iter().any(|(own, ..)| own == command)
        {
            self.record_command_use(command);
            self.open.set(false);
            match self.collections.as_ref().and_then(collection::Panels::runner).map(|runner| runner.command(command, id)) {
                Some(Ok(_)) => {}
                Some(Err(why)) => {
                    self.error.set(why);
                }
                None => {
                    self.error.set("This window has no collection panels.".into());
                }
            }
            return;
        }
        if let Effect::Run {
            command: command @ ("new-collection" | "open-collection" | "create-collection-from-selection"),
            ..
        } = &effect
        {
            let command = *command;
            let mut workspace = self.workspace.get();
            workspace.record_use(command);
            self.save_frequency(&mut workspace);
            self.workspace.set(workspace);
            self.open.set(false);
            let shell = self.shell.borrow().clone();
            match (shell, &self.collections) {
                (Some(shell), Some(_)) => match command {
                    "new-collection" => shell.new_collection(),
                    "open-collection" => shell.open_menu(shell::view::Menu::OpenCollection),
                    _ => shell.create_from_selection(),
                },
                _ => {
                    self.error.set("This window has no collection panels.".into());
                }
            }
            return;
        }
        if let Effect::Run { command, .. } = &effect
            && let Some(edit) = collection::outline_edit::Edit::command(command)
        {
            let mut workspace = self.workspace.get();
            workspace.record_use(command);
            self.save_frequency(&mut workspace);
            self.workspace.set(workspace);
            self.open.set(false);
            if !self.collections.as_ref().is_some_and(|panels| panels.edit_current(edit)) {
                self.error.set("The outline cannot be edited in this window.".into());
            }
            return;
        }
        if matches!(&effect, Effect::Run { command: "refresh-list", .. }) {
            self.record_command_use("refresh-list");
            self.open.set(false);
            let app = self.clone();
            match &self.collections {
                Some(panels) => panels.refresh_list(move |result| match (result, app.shell.borrow().clone()) {
                    (Ok(words), Some(shell)) => shell.toast(words),
                    (Ok(_), None) => {}
                    (Err(why), _) => {
                        app.error.set(why);
                    }
                }),
                None => {
                    self.error.set("This window has no collection panels.".into());
                }
            }
            return;
        }
        if let Some(panels) = &self.collections {
            match &effect {
                Effect::Open(id) if panels.contains(id) => {
                    self.open.set(false);
                    self.surface.set(Surface::Collections);
                    panels.open_item(id);
                    return;
                }
                Effect::Run {
                    command: "edit-collection",
                    targets,
                } if matches!(targets.as_slice(), [id] if panels.has_collection(id)) => {
                    let mut workspace = self.workspace.get();
                    workspace.record_use("edit-collection");
                    self.save_frequency(&mut workspace);
                    self.workspace.set(workspace);
                    self.open.set(false);
                    self.surface.set(Surface::Collections);
                    panels.edit_collection(&targets[0]);
                    return;
                }
                _ => {}
            }
        }
        #[cfg(feature = "live")]
        if let Effect::Open(id) = &effect
            && self.open_saved_outline(id)
        {
            return;
        }
        let opened = match &effect {
            Effect::Open(id) => Some(id.clone()),
            _ => None,
        };
        let mut workspace = self.workspace.get();
        match workspace.apply(effect) {
            Ok(()) => {
                if opened.is_none() {
                    self.save_frequency(&mut workspace);
                }
                self.workspace.set(workspace);
                self.open.set(false);
                if let Some(id) = opened {
                    self.show_item(&id);
                }
            }
            Err(error) => {
                self.error.set(error);
            }
        }
    }

    fn save_frequency(&self, workspace: &mut Workspace) {
        #[cfg(feature = "live")]
        if let Some(backend) = &self.backend {
            self.add_uses(backend, &workspace.frequency);
            return;
        }
        if let Some(path) = &self.usage_path
            && let Err(error) = save_usage(path, &workspace.frequency)
        {
            workspace.message = format!(
                "{} Could not save command frequency. {error}",
                workspace.message
            );
        }
    }

    /// Write what this window counted and has not written to `tod.db`, off the
    /// UI thread, and say so when it could not. A read-only window counts for
    /// its own session only.
    #[cfg(feature = "live")]
    fn add_uses(&self, backend: &live::Backend, frequency: &BTreeMap<String, u32>) {
        let new = unwritten_uses(&mut self.written_uses.borrow_mut(), frequency);
        if new.is_empty() {
            return;
        }
        if live::read_only() {
            return;
        }
        let task = backend.add_uses(new);
        let app = self.clone();
        self.tasks.spawn(async move {
            let failed = match task.await {
                Ok(Ok(())) => return,
                Ok(Err(error)) => error,
                Err(error) => format!("The worker stopped. {error}"),
            };
            app.workspace.update(|workspace| {
                workspace.message = format!("{} Could not save command use counts. {failed}", workspace.message);
            });
        });
    }

    fn actions(&self) {
        if let Some(mut palette) = self.current()
            && palette.actions()
        {
            self.show_page(palette);
        }
    }

    fn palette_key(&self, event: &mut EventContext) {
        if event.phase == EventPhase::Bubble {
            return;
        }
        let InputEvent::KeyDown {
            key,
            modifiers,
            repeat,
        } = &event.event
        else {
            return;
        };
        if self.assigning.with_untracked(Option::is_some) {
            // The keys go to the command being given one, not to the search field.
            if !*repeat && self.assign_key(key, *modifiers) {
                event.prevent_default();
                event.stop_propagation();
            }
            return;
        }
        let Some(mut palette) = self.current() else {
            return;
        };
        match key {
            Key::ArrowUp | Key::ArrowDown => {
                palette.move_highlight(*key == Key::ArrowDown, modifiers.alt);
                self.reveal(&palette);
                self.palette.set(Some(palette));
            }
            Key::Enter if !repeat => {
                if modifiers.shift {
                    if palette.active().is_some_and(|index| matches!(palette.rows()[index].effect, Effect::Run { .. }) && palette.rows()[index].kind == "Command") {
                        self.start_assigning(&palette);
                    } else {
                        self.actions();
                    }
                } else if let Some(index) = palette.active() {
                    self.commit(palette, index);
                }
            }
            Key::Escape if !repeat => self.escape(),
            _ => return,
        }
        event.prevent_default();
        event.stop_propagation();
    }

    /// Shift+Enter on a command: wait for the keys to give it
    /// (`settings.md`: giving a shortcut to any palette command, from the palette).
    fn start_assigning(&self, palette: &Palette) {
        let Some(index) = palette.active() else { return };
        let row = &palette.rows()[index];
        let Effect::Run { command, .. } = &row.effect else { return };
        #[cfg(feature = "live")]
        if self.command_keys.borrow().is_none() {
            self.error.set("This window has no data root to keep shortcuts in.".into());
            return;
        }
        #[cfg(not(feature = "live"))]
        {
            let _ = command;
            self.error.set("This window has no data root to keep shortcuts in.".into());
            return;
        }
        #[cfg(feature = "live")]
        {
            self.error.set(String::new());
            self.assigning.set(Some(Assigning { id: (*command).to_string(), label: row.title.clone(), message: String::new() }));
        }
    }

    /// A key pressed while a command waits for its keys: Esc keeps what it had,
    /// Delete takes its key away, a letter or digit with ⌘ or ⌥ gives it, or
    /// says why not (a key in use names its owner). True when the key was used.
    fn assign_key(&self, key: &Key, modifiers: Modifiers) -> bool {
        let Some(Assigning { id, label, .. }) = self.assigning.with_untracked(Clone::clone) else { return false };
        #[cfg(not(feature = "live"))]
        {
            let _ = (key, modifiers, id, label);
            self.assigning.set(None);
            return true;
        }
        #[cfg(feature = "live")]
        {
            let Some(keys) = self.command_keys.borrow().clone() else {
                self.assigning.set(None);
                return true;
            };
            let refuse = |message: String| {
                self.assigning.set(Some(Assigning { id: id.clone(), label: label.clone(), message }));
            };
            match key {
                Key::Escape => {
                    self.assigning.set(None);
                }
                Key::Delete | Key::Backspace => match keys.take_away(&id) {
                    Ok(()) => {
                        self.assigning.set(None);
                    }
                    Err(error) => refuse(error),
                },
                Key::Character(c) => {
                    match appearance::Shortcut::record(c, modifiers.primary_shortcut(), modifiers.alt, modifiers.shift)
                        .and_then(|shortcut| keys.give(&id, shortcut))
                    {
                        Ok(()) => {
                            self.assigning.set(None);
                        }
                        Err(error) => refuse(error),
                    }
                }
                // A modifier alone waits for the letter.
                _ => {}
            }
            true
        }
    }

    /// Run the command whose key was pressed, as the palette would run it from
    /// here: for the focused panel and the selected items, asking which when a
    /// task is ambiguous. A command that does not apply here says so.
    #[cfg(feature = "live")]
    fn run_command_key(&self, id: &str) {
        let Some(palette) = self.build_palette(None, false) else { return };
        let found = palette
            .rows()
            .iter()
            .position(|row| row.kind == "Command" && matches!(&row.effect, Effect::Run { command, .. } if *command == id));
        let Some(index) = found else {
            let name = self
                .shell
                .borrow()
                .as_ref()
                .and_then(|shell| shell.palette_offer().commands.into_iter().find(|command| command.id == id).map(|command| command.label))
                .unwrap_or_else(|| id.to_string());
            self.workspace.update(|workspace| workspace.message = format!("{name} does not apply here: select what it acts on first."));
            return;
        };
        let more_than_one = palette.rows()[index].detail.starts_with("Choose one task");
        if more_than_one {
            // Which task is a question: the palette shows it.
            self.draft.set(String::new());
            self.open.set(true);
        }
        self.commit(palette, index);
    }

    /// The conversation's pin moved it to `id`. An item with no record has no
    /// conversation to show; the one open stays.
    fn follow_chat(&self, slot: shell::layout::SlotId, id: &str) {
        if self.workspace.with_untracked(|workspace| workspace.record(id).is_none()) {
            return;
        }
        if let Ok(node) = uuid::Uuid::parse_str(id) {
            self.chat.panel(slot).open(chat::Ask::about(node));
        }
    }

    /// The user asked for the conversation about `id`: its panel gets the keyboard.
    fn open_chat(&self, id: &str) {
        self.open_chat_at(id, None, None, None);
    }

    /// The conversation panel, focused; `None` with no shell.
    fn reveal_chat(&self) -> Option<chat::Panel> {
        let shell = self.shell.borrow().clone()?;
        shell.reveal(&shell::layout::Panel::Conversation);
        Some(self.chat.panel(shell.layout().focus()))
    }

    /// The conversation about `id`, at `session` when it has it, with `note`
    /// saying why it was opened there.
    fn open_chat_at(&self, id: &str, session: Option<uuid::Uuid>, turn: Option<i64>, note: Option<String>) {
        let known = self.workspace.with(|workspace| workspace.record(id).is_some());
        let Some(node) = uuid::Uuid::parse_str(id).ok().filter(|_| known) else {
            self.workspace.update(|workspace| workspace.message = "This item is no longer available.".into());
            return;
        };
        if let Some(panel) = self.reveal_chat() {
            panel.open(chat::Ask { conversation: session, turn, note, ..chat::Ask::about(node) });
        }
    }

    /// Ask, in the conversation that read a request, about its confusing words.
    fn ask_about_request(&self, flagged: tod_core::confusing::Flagged) {
        let tod_core::confusing::Flagged::Ask { node, request, conversation, message } = flagged else { return };
        if let Some(panel) = self.reveal_chat() {
            let about = chat::About { node, request: Some(request) };
            panel.say(chat::Ask { about, conversation: Some(conversation), ..chat::Ask::about(node) }, message);
        }
    }

    #[cfg(feature = "live")]
    fn open_decision_chat(&self, decision: uuid::Uuid) {
        let Some((task, _)) = self.workflow_runs.task.get() else { return };
        let node = match uuid::Uuid::parse_str(&task) {
            Ok(node) => node,
            Err(error) => {
                self.workflow_runs.notice.set(format!("Could not open the discussion: the task's id cannot be read. {error}"));
                return;
            }
        };
        if let Some(panel) = self.reveal_chat() {
            let about = chat::About { node, request: Some(decision) };
            panel.open(chat::Ask { about, ..chat::Ask::about(node) });
        }
    }

    /// Show what a `tod://` link names. A link only navigates.
    fn open_link(&self, url: &str) {
        let shell = self.shell.borrow().clone();
        let target = link::Link::parse(url).and_then(|link| match link {
            link::Link::Node(key) => self
                .workspace
                .with(|workspace| workspace.resolve_link(&key))
                .ok_or_else(|| format!("No item matches {url}."))
                .map(Some),
            link::Link::Notices => Ok(None),
        });
        match target {
            // A task shows as a clicked notice does, whatever collection is open.
            Ok(Some(id)) => {
                let task = self.workspace.with(|workspace| workspace.record(&id).is_some_and(|record| record.item.kind == tod_palette::Kind::Task));
                match shell.filter(|_| task) {
                    Some(shell) => {
                        shell.close_menu();
                        shell.show_task(id);
                    }
                    None => self.open_item(id),
                }
            }
            Ok(None) => {
                if let Some(shell) = shell {
                    shell.open_menu(shell::view::Menu::Notices);
                }
            }
            Err(error) => {
                let mut workspace = self.workspace.get();
                workspace.message = error;
                self.workspace.set(workspace);
            }
        }
    }

    /// Select `id` in the open collection panel, or say it is not there.
    fn show_item(&self, id: &str) {
        let Some(panels) = &self.collections else {
            self.error.set("This window has no collection panels.".into());
            return;
        };
        self.surface.set(Surface::Collections);
        if !panels.open_item(id) {
            self.error.set("That item is not in the open collection.".into());
        }
    }

    fn open_item(&self, id: String) {
        #[cfg(feature = "live")]
        if self.open_saved_outline(&id) {
            return;
        }
        let mut workspace = self.workspace.get();
        match workspace.apply(Effect::Open(id.clone())) {
            Ok(()) => {
                self.workspace.set(workspace);
                self.show_item(&id);
            }
            Err(error) => {
                workspace.message = error;
                self.workspace.set(workspace);
            }
        }
    }
}

fn control(label: impl Into<String>) -> View {
    button()
        .h(30.)
        .px(10.)
        .rounded(5.)
        .bg(PANEL)
        .hover(|style| style.bg(ACCENT))
        .child(text(label.into()))
}

/// The icon a result's kind shows (`CommandPalette`: commands a prompt, items
/// their type).
/// A label or id kept for the life of the program: a palette command's name
/// is `&'static str`, and the shell's commands are named when it opens.
fn intern(text: &str) -> &'static str {
    thread_local! {
        static NAMES: RefCell<BTreeMap<String, &'static str>> = const { RefCell::new(BTreeMap::new()) };
    }
    NAMES.with(|names| {
        let mut names = names.borrow_mut();
        if let Some(known) = names.get(text) {
            return *known;
        }
        let kept: &'static str = Box::leak(text.to_string().into_boxed_str());
        names.insert(text.to_string(), kept);
        kept
    })
}

fn result_icon(kind: &str) -> &'static str {
    match kind {
        "Command" => "terminal",
        "Collection" | "Outline" => "list",
        "Task" => "checklist",
        "View" => "split-columns",
        "Settings" => "settings",
        "Lesson" | "Process improvement" => "lightbulb-minimalistic",
        _ => "document",
    }
}

/// One result row, built once for its place: typing and the arrow keys change
/// what it says and how it is marked.
fn result(app: &App, index: usize, row: Signal<PaletteLine>) -> View {
    let click = app.clone();
    let read = move |row: &Signal<PaletteLine>| match row.get() {
        PaletteLine::Result { row, active } => (Some(row), active),
        _ => (None, false),
    };
    let part = |say: fn(&ResultRow) -> String| {
        let row = row.clone();
        move || read(&row).0.as_ref().map(say).unwrap_or_default()
    };
    let shown_if = |filled: fn(&ResultRow) -> bool| {
        let row = row.clone();
        move || if read(&row).0.as_ref().is_some_and(filled) { Styles::new() } else { Styles::new().hidden() }
    };
    let (marked, icon) = (row.clone(), row.clone());
    button()
        .id(format!("palette-result-{index}"))
        .accessible_label_when(part(|row| format!("{} {} {} {}", row.title, row.detail, row.shortcut, row.kind)))
        .h(ROW_HEIGHT)
        .w_full()
        .px(8.)
        .rounded(6.)
        .bg(rgba(0))
        .hover(|style| style.bg(tok::HOVER))
        .reactive_style(move || if read(&marked).1 { Styles::new().bg(tok::SELECTION_ITEM) } else { Styles::new() })
        .child(
            zgx::compose::row()
                .w_full()
                .gap(10.)
                .items_center()
                .child(div().text_color(tok::TEXT_SECONDARY).child(switch(
                    move || read(&icon).0.map_or("", |row| row.kind),
                    |kind, _| icons::icon(result_icon(kind), 14.),
                )))
                .child(
                    zgx::compose::row()
                        .grow()
                        .min_w(0.)
                        .items_center()
                        .child(text_signal(part(|row| row.title.clone())).shrink_0().max_w(360.).text_size(13.).text_overflow(TextOverflow::Ellipsis))
                        .child(
                            text_signal(part(|row| if row.detail.is_empty() { String::new() } else { format!(" · {}", row.detail) }))
                                .min_w(0.)
                                .text_size(13.)
                                .text_color(tok::TEXT_TERTIARY)
                                .text_overflow(TextOverflow::Ellipsis),
                        ),
                )
                .child(
                    text_signal(part(|row| row.shortcut.clone()))
                        .id(format!("palette-result-{index}-shortcut"))
                        .shrink_0()
                        .px(4.)
                        .h(16.)
                        .rounded(4.)
                        .border(1.)
                        .border_color(tok::BORDER_STRONG)
                        .text_size(10.)
                        .text_color(tok::TEXT_SECONDARY)
                        .reactive_style(shown_if(|row| !row.shortcut.is_empty())),
                )
                .child(text_signal(part(|row| row.kind.to_string())).shrink_0().text_size(11.).text_color(tok::TEXT_TERTIARY)),
        )
        .on_click(move || {
            if let Some(palette) = click.current() {
                click.commit(palette, index);
            }
        })
}

/// A line of the palette's grouped list.
#[derive(Clone, PartialEq)]
enum PaletteLine {
    /// A section's heading; empty where only its space is kept.
    Heading(String),
    Result { row: ResultRow, active: bool },
    Nothing(&'static str),
}

/// Which line is which: a section's heading, or a result's place.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum PaletteKey {
    Heading(usize),
    Result(usize),
    Nothing,
}

fn palette_lines(palette: &Palette) -> Vec<(PaletteKey, PaletteLine)> {
    let headed = palette.sections().len() > 1 || palette.title() == "Search tod";
    let mut lines = Vec::new();
    for (at, section) in palette.sections().iter().enumerate() {
        let heading = if headed { section.heading.to_uppercase() } else { String::new() };
        lines.push((PaletteKey::Heading(at), PaletteLine::Heading(heading)));
        let end = palette.sections().get(at + 1).map_or(palette.rows().len(), |next| next.start);
        for index in section.start..end {
            let line = PaletteLine::Result { row: palette.rows()[index].clone(), active: palette.active() == Some(index) };
            lines.push((PaletteKey::Result(index), line));
        }
    }
    if palette.rows().is_empty() {
        let empty = if palette.title().starts_with("Actions for") { "No actions for this item" } else { "No matches" };
        lines.push((PaletteKey::Nothing, PaletteLine::Nothing(empty)));
    }
    lines
}

/// A key and what it does, in the palette's footer.
fn key_hint(keys: &str, does: &str) -> View {
    zgx::compose::row()
        .gap(5.)
        .items_center()
        .child(
            text(keys.to_string())
                .px(4.)
                .h(16.)
                .rounded(4.)
                .border(1.)
                .border_color(tok::BORDER_STRONG)
                .text_size(10.)
                .text_color(tok::TEXT_SECONDARY),
        )
        .child(text(does.to_string()).text_size(11.).text_color(tok::TEXT_TERTIARY))
}

fn results(app: App) -> View {
    component(move |cx| {
    let app = app.clone();
    let current = app.clone();
    let runtime = cx.runtime();
    crate::list::scrolled(app.scroll.clone())
        .id("palette-results")
        .w_full()
        .h(RESULTS_HEIGHT)
        .child(
            crate::list::live(
                &runtime,
                move || current.current().map(|palette| palette_lines(&palette)).unwrap_or_default(),
                move |key, line| {
                    let say_line = line.clone();
                    let say = move || match line.get() {
                        PaletteLine::Heading(text) => text,
                        PaletteLine::Nothing(text) => text.to_string(),
                        PaletteLine::Result { .. } => String::new(),
                    };
                    match key {
                        PaletteKey::Result(index) => return result(&app, index, say_line),
                        PaletteKey::Heading(at) => text_signal(say)
                            .id(format!("palette-section-{at}"))
                            .h(HEADING_HEIGHT)
                            .px(8.)
                            .pt(8.)
                            .text_size(10.)
                            .text_color(tok::TEXT_TERTIARY),
                        PaletteKey::Nothing => text_signal(say).p(10.).text_color(MUTED),
                    }
                },
            )
            .flex_col()
            .w_full(),
        )
    })
}

/// Search tod opens over a dimmed window (`CommandPalette`).
fn palette_backdrop(app: &App) -> View {
    let open = app.open.clone();
    div()
        .id("palette-backdrop")
        .absolute()
        .top(0.)
        .left(0.)
        .right(0.)
        .bottom(0.)
        .bg(tok::BACKDROP)
        .pointer_events(false)
        .reactive_style(move || if open.get() { Styles::new() } else { Styles::new().hidden() })
}

/// A dialog over the window, on the solid surface everything that opens over
/// other content has: the raised and field surfaces are tints, see-through
/// here. Every dialog starts from this.
fn dialog(label: impl Into<String>, open: Signal<bool>) -> View {
    modal(label.into(), open)
        .rounded(10.)
        .bg(tok::MENU_BG)
        .border(1.)
        .border_color(tok::BORDER_STRONG)
}

fn palette_view(app: &App) -> View {
    let title = app.clone();
    let active = app.clone();
    let input = app.input.clone();
    let reset_scroll = app.scroll.clone();
    let keys = app.clone();
    let actions = app.clone();
    let show_actions = app.clone();
    let show_key = app.clone();
    let error = app.error.clone();
    let assigning = app.assigning.clone();
    dialog("Command palette", app.open.clone())
        .id("command-palette")
        .modal_placement(zgx::compose::ModalPlacement {
            x: zgx::compose::PlacementEdge::Center,
            y: zgx::compose::PlacementEdge::Start,
            insets: [56., 0., 0., 0.],
        })
        .w(560.)
        .p(0.)
        .gap(0.)
        .rounded(12.)
        .overflow_hidden()
        .text_color(tok::TEXT_PRIMARY)
        .font_family("Geist")
        .dismiss_on_backdrop(false)
        .on_event(move |event| keys.palette_key(event))
        .child(
            row()
                .h(44.)
                .px(14.)
                .gap(10.)
                .items_center()
                .child(div().text_color(tok::TEXT_TERTIARY).child(icons::icon("magnifer", 16.)))
                // Inside an item's actions, the item is named before the field.
                .child(switch_or_none(
                    move || title.current().map(|palette| palette.title()).filter(|title| title != "Search tod"),
                    |title, _| {
                        title.map(|title| {
                            text(title)
                                .id("palette-title")
                                .shrink_0()
                                .max_w(220.)
                                .px(6.)
                                .h(20.)
                                .rounded(4.)
                                .bg(tok::HOVER)
                                .text_size(12.)
                                .text_color(tok::TEXT_SECONDARY)
                                .text_overflow(TextOverflow::Ellipsis)
                        })
                    },
                ))
                .child(
                    text_input("Search tod", app.draft.clone())
                        .id("palette-query")
                        .grow()
                        .h_full()
                        .bg(rgba(0))
                        .border(0.)
                        .focus(|style| style.border(0.).bg(rgba(0)))
                        .text_size(14.)
                        .placeholder("Search tod")
                        .active_descendant(move || {
                            active
                                .current()?
                                .active()
                                .map(|index| format!("palette-result-{index}"))
                        })
                        .on_mount(move |node| {
                            input.replace(Some(node));
                        })
                        .on_event(move |event| {
                            if matches!(
                                event.event,
                                InputEvent::Text(_)
                                    | InputEvent::ImeCommit(_)
                                    | InputEvent::KeyDown {
                                        key: Key::Backspace | Key::Delete,
                                        ..
                                    }
                            ) {
                                reset_scroll.set(0.);
                            }
                        }),
                ),
        )
        .child(div().w_full().h(1.).bg(tok::BORDER))
        .child(column().w_full().px(6.).pb(6.).child(results(app.clone())))
        .child(
            text_signal(move || error.get())
                .px(14.)
                .text_size(12.)
                .text_color(zgx::theme::tok::DANGER),
        )
        .child(switch_or_none(
            move || assigning.get(),
            |assigning, _| {
                assigning.map(|Assigning { label, message, .. }| {
                    zgx::compose::column()
                        .id("palette-assigning")
                        .w_full()
                        .px(14.)
                        .py(6.)
                        .gap(2.)
                        .bg(tok::HOVER)
                        .child(
                            text(format!("Press the keys for {label}: ⌘ or ⌥ with a letter or digit. Esc keeps what it had, Delete removes its key."))
                                .id("palette-assigning-say")
                                .w_full()
                                .text_wrap(true)
                                .text_size(12.)
                                .text_color(tok::TEXT_SECONDARY),
                        )
                        .children((!message.is_empty()).then(|| {
                            text(message).id("palette-assigning-error").w_full().text_wrap(true).selectable(true).text_size(12.).text_color(tok::DANGER)
                        }))
                })
            },
        ))
        .child(div().w_full().h(1.).bg(tok::BORDER))
        .child(
            row()
                .h(34.)
                .px(14.)
                .gap(14.)
                .items_center()
                .child(key_hint("↑↓", "move"))
                .child(key_hint("⌥↑↓", "section"))
                .child(key_hint("↵", "open or run"))
                .child(switch_or_none(
                    {
                        let command = show_key.clone();
                        move || command.current().is_some_and(|palette| palette.active().is_some_and(|index| palette.rows()[index].kind == "Command"))
                    },
                    |show, _| show.then(|| key_hint("⇧↵", "give it a key")),
                ))
                .child(switch_or_none(
                    move || {
                        show_actions.current().is_some_and(|palette| {
                            palette
                                .active()
                                .is_some_and(|index| palette.rows()[index].offers_actions)
                        })
                    },
                    move |show, _| {
                        let actions = actions.clone();
                        show.then(|| {
                            button()
                                .id("palette-actions")
                                .focusable(false)
                                .bg(rgba(0))
                                .child(key_hint("⇧↵", "actions"))
                                .on_click(move || actions.actions())
                        })
                    },
                ))
                .child(key_hint("esc", "back")),
        )
}

/// Pages that cover the slots (below the title bar) while their surface shows.
fn pages_layer(pages: View, surface: Signal<Surface>) -> View {
    column()
        .absolute()
        .w_full()
        .h_full()
        .pt(theme::TITLEBAR_HEIGHT)
        .bg(tok::BACKGROUND)
        .child(pages)
        .reactive_style(move || {
            let page = match surface.get() {
                Surface::WorkflowRun => true,
                #[cfg(feature = "live")]
                Surface::WorkflowActions | Surface::Settings => true,
                _ => false,
            };
            if page { Styles::new() } else { Styles::new().hidden() }
        })
}

fn message_bar(message: Signal<Workspace>) -> View {
    switch_or_none(
        move || message.with(|workspace| workspace.message.clone()),
        |message, _| {
            (!message.is_empty()).then(|| {
                text(message)
                    .absolute()
                    .left(12.)
                    .bottom(12.)
                    .p(8.)
                    .rounded(theme::RADIUS_MD)
                    .bg(tok::MENU_BG)
                    .text_color(tok::TEXT_SECONDARY)
                    .text_wrap(true)
            })
        },
    )
}

fn surface_style(active: &Signal<Surface>, surface: Surface) -> Styles {
    if active.get() == surface {
        Styles::new()
    } else {
        Styles::new().hidden()
    }
}

fn mount(
    cx: &mut WindowContext,
    chat: chat::Chats,
    workspace: Workspace,
    usage_path: Option<PathBuf>,
    views_path: Option<PathBuf>,
    saved: Option<Rc<saved::Saved>>,
    collection_data: Option<&collection::Data>,
    #[cfg(feature = "live")] backend: Option<live::Backend>,
    // A window other than the first: the views it opens on (its own view current).
    window: Option<shell::views::Views>,
    feed: log::feed::Feed,
) -> (App, ViewHandle) {
    #[cfg(feature = "live")]
    let outline = (backend.is_some() && workspace.collections().next().is_some())
        .then(|| collection::OutlinePanel::new(cx));
    #[cfg(feature = "live")]
    let written_uses = Rc::new(RefCell::new(workspace.frequency.clone()));
    let app = App {
        chat,
        workspace: cx.ui.signal(workspace),
        collections: collection_data.map(|data| collection::Panels::new(cx, data)),
        lifecycle: lifecycle::Panel::new(cx),
        workflow_editor: lifecycle_editor::Editor::new(cx),
        workflow_runs: workflow_runs::Panel::new(cx),
        #[cfg(feature = "live")]
        workflow_proposals: workflow_proposals::Panel::new(cx),
        #[cfg(feature = "live")]
        workflow_assets: workflow_assets::Panel::new(cx),
        link_settings: link_settings::Panel::new(cx),
        #[cfg(feature = "live")]
        improvement_settings: improvement_settings::Panel::new(cx),
        #[cfg(feature = "live")]
        draft_generation: Default::default(),
        #[cfg(feature = "live")]
        workflow_busy: cx.ui.signal(false),
        #[cfg(feature = "live")]
        outline,
        surface: cx.ui.signal(Surface::Collections),
        effects: Default::default(),
        shell: Default::default(),
        palette: cx.ui.signal(None),
        assigning: cx.ui.signal(None),
        #[cfg(feature = "live")]
        command_keys: Default::default(),
        open: cx.ui.signal(false),
        draft: cx.ui.signal(String::new()),
        scroll: cx.ui.signal(0.),
        error: cx.ui.signal(String::new()),
        input: Default::default(),
        report: report::Report::new(cx, feed.clone()),
        usage_path,
        #[cfg(feature = "live")]
        written_uses,
        #[cfg(feature = "live")]
        lifecycle_target: Default::default(),
        #[cfg(feature = "live")]
        files_impact: backend.as_ref().map(|backend| files_impact::FilesImpact::new(cx, backend.fleet_access())),
        #[cfg(feature = "live")]
        backend,
        #[cfg(feature = "live")]
        tasks: cx.tasks.clone(),
    };
    #[cfg(feature = "live")]
    app.follow_data();
    #[cfg(feature = "live")]
    app.follow_workflow_run();
    app.workflow_editor
        .set_starter(tod_core::lifecycle::workflow::builtin::review_workflow());
    let workflow_actions = app.clone();
    let shortcut = app.clone();
    let message = app.workspace.clone();
    let page_surface = |app: &App, surface: Surface, view: View| {
        let active = app.surface.clone();
        view.reactive_style(move || surface_style(&active, surface))
    };
    // Panels the shell positions in slots; each is mounted once.
    let mut hosted: Vec<shell::view::Hosted> = Vec::new();
    // Full-window pages that cover the slots while their surface is shown.
    let mut pages = overlay().w_full().grow().min_h(0.);
    let workflow_run = page_surface(&app, Surface::WorkflowRun, app.workflow_runs.view(&app));
    pages = pages.child(workflow_run);
    #[cfg(feature = "live")]
    {
        let actions = app.clone();
        let back = app.clone();
        let assets = app.workflow_assets.view(
            move |action| actions.workflow_assets_command(action),
            move || {
                back.surface.set(Surface::Collections);
            },
        );
        pages = pages.child(page_surface(&app, Surface::WorkflowActions, assets));
    }
    {
        let mut settings = column()
            .id("settings")
            .w_full()
            .h_full()
            .p(12.)
            .gap(12.)
            .child(app.link_settings.view());
        #[cfg(feature = "live")]
        if app.backend.is_some() {
            settings = settings.child(
                column().w_full().grow().min_h(0.).child(app.improvement_settings.view(&app)),
            );
        }
        pages = pages.child(page_surface(&app, Surface::Settings, settings.into()));
    }
    #[cfg(feature = "live")]
    let live_screen = app.outline.as_ref().map(|outline| {
        let focused = outline.clone();
        let action = app.clone();
        let target = outline.clone();
        column().w_full().h_full().gap(6.)
            .child(switch_or_none(move || focused.focused_item(), move |id, _| {
                id.map(|id| {
                    let app = action.clone();
                    row().child(control("Chat with an agent about this").id("outline-chat-about-this")
                        .on_click(move || app.open_chat(&id)))
                })
            }))
            .child(overlay().grow().min_h(0.).child(target.view(cx)))
    });
    #[cfg(not(feature = "live"))]
    let live_screen: Option<View> = None;
    // Collections and inspectors have their own state in each slot (REQ-FOLLOW-01).
    if let Some(panels) = &app.collections {
        let panes = panels.clone();
        hosted.push(shell::view::Hosted {
            panel: shell::layout::Panel::Collection(
                panels.collections().into_iter().next().map_or_else(|| COLLECTIONS.to_string(), |(id, _)| id),
            ),
            title: "Collection".into(),
            body: shell::view::Body::PerSlot(Rc::new(move |slot| panes.pane_view(slot))),
        });
        let inspectors = panels.clone();
        hosted.push(shell::view::Hosted {
            panel: shell::layout::Panel::Inspector,
            title: "Inspector".into(),
            body: shell::view::Body::PerSlot(Rc::new(move |slot| inspectors.inspector_view(slot))),
        });
        let discuss = app.clone();
        panels.set_discuss(Rc::new(move |id| discuss.open_chat(id)));
        let chats = app.chat.clone();
        panels.set_chat_mark(Rc::new(move |id| chats.mark(id)));
        let follow = app.clone();
        let follow_chat: Rc<dyn Fn(collection::improve::ChatLink)> = Rc::new(move |link| {
            let session = match link.session.as_deref().map(uuid::Uuid::parse_str).transpose() {
                Ok(session) => session,
                Err(error) => {
                    follow.workspace.update(|workspace| workspace.message = format!("That lesson's session id cannot be read. {error}"));
                    return;
                }
            };
            let note = match (link.turn, link.excerpt.trim()) {
                (Some(turn), "") => Some(format!("A lesson was captured here at message {turn}.")),
                (Some(turn), excerpt) => Some(format!("A lesson was captured here at message {turn}, after: \u{201c}{excerpt}\u{201d}")),
                (None, _) => None,
            };
            follow.open_chat_at(&link.item, session, link.turn, note);
        });
        match app.backend.clone() {
            Some(backend) => {
                let (detail, act, capture, analyze, watch, commit) =
                    (backend.clone(), backend.clone(), backend.clone(), backend.clone(), backend.clone(), backend.clone());
                let for_chat = backend.clone();
                let capture_for_chat: chat::ChatImprove =
                    Rc::new(move |c| collection::draft::joined(for_chat.improvement_capture(c)));
                app.chat.set_improve(capture_for_chat);
                panels.set_improvement(
                    collection::improve::Ops {
                        detail: Rc::new(move |id| collection::draft::joined(detail.improvement_detail(id))),
                        act: Rc::new(move |action| collection::draft::joined(act.improvement_act(action))),
                        capture: Rc::new(move |c| collection::draft::joined(capture.improvement_capture(c))),
                        analyze: Rc::new(move |a| collection::draft::joined(analyze.improvement_analyze(a))),
                        watch: Rc::new(move |w| collection::draft::joined(watch.improvement_watch(w))),
                        commit: Rc::new(move |node, sha| collection::draft::joined(commit.improvement_commit(node, sha))),
                    },
                    follow_chat,
                );
            }
            None => panels.set_improvement(smoke_support::improvement(), Rc::new(|_| {})),
        }
        #[cfg(feature = "live")]
        if let (Some(backend), Some(files)) = (&app.backend, app.files_impact.clone()) {
            let go = app.clone();
            let setup = task_setup::TaskSetup::new(cx, backend.fleet_access(), files, move |to| {
                let shell = go.shell.borrow().clone().expect("shell attached");
                match to {
                    task_setup::Goto::Locations => {
                        shell.open_settings_page("Locations");
                    }
                    task_setup::Goto::Lifecycle(node) => go.open_lifecycle_of(node, &shell),
                }
            });
            panels.set_setup(Rc::new(move |id, node, changed| setup.section(move |name| id(name), node, changed)));
        }
        match app.backend.clone() {
            Some(backend) => {
                let (load, ready, back) = (backend.clone(), backend.clone(), backend);
                panels.set_drafts(collection::draft::Drafts {
                    load: Rc::new(move |task| collection::draft::joined(load.load_draft(task))),
                    mark_ready: Rc::new(move |task, reviewer, priority| {
                        collection::draft::joined(ready.mark_draft_ready(task, reviewer, priority))
                    }),
                    send_back: Rc::new(move |task, note| collection::draft::joined(back.send_draft_back(task, note))),
                });
            }
            None => panels.set_drafts(smoke_support::drafts()),
        }
        panels.set_suggestions(app.backend.as_ref().map_or_else(smoke_support::suggestions, live::Backend::suggestion_ops));
        panels.set_pull_requests(app.backend.as_ref().map_or_else(smoke_support::pull_requests, live::Backend::pull_request_ops));
        panels.set_guidance(app.backend.as_ref().map_or_else(smoke_support::guidance, live::Backend::guidance_ops));
        panels.set_generated(app.backend.as_ref().map_or_else(smoke_support::generated, live::Backend::generated_ops));
        let told = app.clone();
        app.chat.set_opens(app.backend.as_ref().map_or_else(smoke_support::opens, live::Backend::opens));
        panels.set_open_work(
            app.backend.as_ref().map_or_else(smoke_support::opens, live::Backend::opens),
            Rc::new(move |words| told.shell.borrow().clone().expect("shell attached").toast(words)),
        );
        let asker = app.clone();
        panels.set_confusing(
            app.backend.as_ref().map_or_else(smoke_support::flags, live::Backend::flags),
            Rc::new(move |flagged| asker.ask_about_request(flagged)),
            cx.ui.downgrade(),
        );
        panels.set_stuck(app.backend.as_ref().map_or_else(smoke_support::stuck, live::Backend::stuck_ops));
        match app.backend.clone() {
            Some(backend) => {
                let (load, act) = (backend.clone(), backend);
                panels.set_shepherd(collection::shepherd::ShepherdOps {
                    load: Rc::new(move || collection::draft::joined(load.load_shepherd())),
                    act: Rc::new(move |op| collection::draft::joined(act.shepherd_act(op))),
                });
            }
            None => panels.set_shepherd(smoke_support::shepherd()),
        }
        let shepherds = panels.clone();
        hosted.push(shell::view::Hosted {
            panel: shell::layout::Panel::Shepherd,
            title: "Shepherd".into(),
            body: shell::view::Body::PerSlot(Rc::new(move |slot| shepherds.shepherd_view(slot))),
        });
        let blockers = panels.clone();
        hosted.push(shell::view::Hosted {
            panel: shell::layout::Panel::Blockers,
            title: "Resolve blockers".into(),
            body: shell::view::Body::PerSlot(Rc::new(move |slot| blockers.blockers_view(slot))),
        });
        let incidents = panels.clone();
        hosted.push(shell::view::Hosted {
            panel: shell::layout::Panel::Incidents,
            title: "Incidents".into(),
            body: shell::view::Body::PerSlot(Rc::new(move |slot| incidents.incidents_view(slot))),
        });
    } else if let Some(live_screen) = live_screen {
        hosted.push(shell::view::Hosted {
            panel: shell::layout::Panel::Collection(COLLECTIONS.into()),
            title: "Collections".into(),
            body: shell::view::Body::Once(overlay().w_full().h_full().child(live_screen)),
        });
    }
    let logs = {
        let report = app.report.clone();
        log::Logs::new(cx.ui.runtime.clone(), cx.tasks.clone(), feed, Rc::new(move || report.open()))
    };
    let log_panels = logs.clone();
    hosted.push(shell::view::Hosted {
        panel: shell::layout::Panel::Log,
        title: "Log".into(),
        body: shell::view::Body::PerSlot(Rc::new(move |slot| log_panels.view(slot))),
    });
    let has_inspector = app.collections.is_some();
    hosted.push(shell::view::Hosted {
        panel: shell::layout::Panel::Conversation,
        title: "Conversation".into(),
        body: {
            let chats = app.chat.clone();
            shell::view::Body::PerSlot(Rc::new(move |slot| chats.panel(slot).view()))
        },
    });
    let available: Vec<(shell::layout::Panel, String)> =
        hosted.iter().map(|host| (host.panel.clone(), host.title.clone())).collect();
    // Views are configuration in the data root (`defaults/views.json` is what a
    // new one starts with). Only the smoke test, with no data root, builds one.
    let mut views = match (&window, &saved) {
        (Some(views), Some(saved)) => views.clone().saving_to(saved::sink(&saved.write)),
        (Some(views), None) => views.clone(),
        (None, Some(saved)) => saved.views.clone().saving_to(saved::sink(&saved.write)),
        (None, None) if has_inspector => shell::views::Views::new(smoke_starter()),
        (None, None) => shell::views::Views::new(shell::layout::Layout::empty()),
    };
    // Why a change to views or collections could not be saved, as it happens.
    // Every window registers its error bar; the first starts the one listener.
    if let Some(saved) = saved.as_ref() {
        saved.error_bars.borrow_mut().push(app.error.clone());
        if let Some(mut errors) = saved.errors.borrow_mut().take() {
            let bars = saved.error_bars.clone();
            cx.tasks.spawn(async move {
                while let Some(why) = errors.recv().await {
                    for bar in bars.borrow().iter() {
                        bar.set(why.clone());
                    }
                }
            });
        }
    }
    if saved.is_some()
        && let Some(panels) = &app.collections
    {
        let known: Vec<String> = panels.collections().into_iter().map(|(id, _)| id).collect();
        let upgraded = match known.first() {
            Some(first) => views.upgrade(
                &known,
                first,
                &[(shell::layout::Panel::Blockers, "needs-my-decision")]
                .into_iter()
                .filter(|(_, id)| known.iter().any(|own| own == id))
                .collect::<Vec<_>>(),
            ),
            None => Ok(()),
        };
        if let Err(error) = upgraded {
            app.error.set(format!("Could not save the views. {error}"));
        }
    }
    // A read-only window keeps its appearance for the session only: it writes nothing into the data root.
    #[cfg(feature = "live")]
    let views_path = views_path.filter(|_| !live::read_only());
    let appearance_path = views_path.as_ref().map(|path| path.with_file_name("appearance.json"));
    let (appearance, appearance_path) = match appearance_path {
        Some(path) => match renamed(&path.with_file_name("zgx-appearance.json"), &path).and_then(|()| appearance::Appearance::load(&path)) {
            Ok(loaded) => (loaded, Some(path)),
            // Never overwrite a file that could not be read: run on defaults, unsaved.
            Err(error) => {
                app.error.set(format!("Could not read appearance settings. {error}"));
                (appearance::Appearance::default(), None)
            }
        },
        None => (appearance::Appearance::default(), None),
    };
    let shown_of: Option<shell::view::ShownOf> = app.collections.clone().map(|panels| {
        Rc::new(move |layout: &shell::layout::Layout, slot| panels.shown(layout, slot)) as shell::view::ShownOf
    });
    let shell = shell::view::Shell::new(cx, views, available, appearance, appearance_path, shown_of);
    let outline_dialog = match (&app.collections, &app.backend, &app.files_impact) {
        (Some(panels), Some(backend), Some(files)) if !backend.is_read_only() => {
            let (say, files) = (shell.clone(), files.clone());
            let clear = Rc::new(move |affected, edit: &str, name: &str, then: Box<dyn FnOnce()>| {
                let ask = files_impact::Ask {
                    affected,
                    title: format!("{edit} {name}?"),
                    intro: "These are removed first. Each branch is pushed before that.".into(),
                    confirm: format!("Remove and {}", edit.to_lowercase()),
                };
                files.confirm(ask, then);
            });
            Some(panels.outline_editor(Rc::new(backend.clone()), Rc::new(move |words| say.toast(words)), clear))
        }
        _ => None,
    };
    #[cfg(feature = "live")]
    if let (Some(saved), Some(backend)) = (&saved, &app.backend) {
        saved::follow(saved, backend.clone(), &cx.tasks, shell.clone(), app.collections.clone(), app.error.clone());
    }
    logs.attach(&shell);
    let report = app.report.clone();
    shell.add_command(
        shell::view::ShellCommand {
            id: "shell:app:report-problem".into(),
            label: "Report a problem…".into(),
            shortcut: String::new(),
            aliases: "bug issue error log feedback help save file screenshot".into(),
        },
        Rc::new(move || report.open()),
    );
    {
        let (messages, state) = (app.error.clone(), shell.state.clone());
        let runtime = &cx.ui.runtime;
        app.effects.borrow_mut().extend([
            log::record_errors(runtime, move || messages.get()),
            log::record_errors(runtime, move || state.with(|s| s.error.clone())),
        ]);
    }
    if let Some(panels) = &app.collections {
        let state = shell.state.clone();
        let effect = panels.attach_layout(Rc::new(move || state.with(|s| s.views.layout().clone())));
        app.effects.borrow_mut().push(effect);
        let chat = app.chat.clone();
        shell.set_title(&shell::layout::Panel::Conversation, Rc::new(move |slot| chat.panel(slot).title_view()));
        let titles = panels.clone();
        shell.set_title(&shell::layout::Panel::Collection(String::new()), Rc::new(move |slot| titles.pane_title(slot)));
        let titles = panels.clone();
        let titles_s = panels.clone();
        shell.set_title(&shell::layout::Panel::Shepherd, Rc::new(move |slot| titles_s.shepherd_title(slot)));
        let titles_b = panels.clone();
        shell.set_title(&shell::layout::Panel::Blockers, Rc::new(move |slot| titles_b.blockers_title(slot)));
        shell.set_title(&shell::layout::Panel::Inspector, Rc::new(move |slot| titles.inspector_title(slot)));
        let settings = panels.clone();
        shell.add_settings_page(shell::settings::Page {
            group: "Process",
            name: "Shepherding",
            about: "The Shepherd gets stalled tasks moving again, in tod-agentd, with no model.",
            keywords: "shepherd stalled limits budget triage agent try first",
            sections: vec!["Shepherd", "Blockers"],
            build: Rc::new(move || settings.shepherd_settings()),
        });
        let record = shell.clone();
        panels.set_recorder(Rc::new(move |action| record.record_action(action)));
        // ⌘Z also reaches the user's data changes on the store's undo stack.
        if let Some(backend) = app.backend.clone() {
            let (steps, run) = (backend.clone(), backend);
            shell.set_data_history(Some(shell::view::DataHistory {
                steps: Rc::new(move || steps.data_steps()),
                run: Rc::new(move |id, back, resolution| {
                    let job = run.data_step(id, back, resolution);
                    Box::pin(async move { job.await.map_err(|error| format!("The worker failed. {error}"))? })
                }),
            }));
        }
        let counts = panels.clone();
        shell.set_status(Rc::new(move || counts.status_counts()));
        let reveal = panels.clone();
        shell.set_reveal_links(Rc::new(move |item| reveal.reveal_links(item)));
        match app.backend.clone() {
            Some(backend) => {
                let (load, act) = (backend.clone(), backend);
                panels.set_notices(collection::notices::Ops {
                    load: Rc::new(move || collection::draft::joined(load.load_notices())),
                    act: Rc::new(move |act_| collection::draft::joined(act.notices_act(act_))),
                });
            }
            None => panels.set_notices(smoke_support::notices()),
        }
        let (show, open) = (shell.clone(), shell.clone());
        panels.set_incidents(
            app.backend.as_ref().map_or_else(smoke_support::incidents, |backend| backend.incident_ops()),
            Rc::new(move |task| show.show_task(task)),
            Rc::new(move || open.open_count(&shell::view::CountTarget::Panel(shell::layout::Panel::Incidents))),
        );
        let ops = match app.backend.clone() {
            Some(backend) => {
                let (load, confirm, act) = (backend.clone(), backend.clone(), backend);
                let files = app.files_impact.clone().expect("a window with a data root has the files dialog");
                collection::runner::Ops {
                    load: Rc::new(move |node| collection::draft::joined(load.runner_board(node))),
                    confirm: Rc::new(move |node, verb, location| collection::draft::joined(confirm.runner_confirm(node, verb, location))),
                    act: Rc::new(move |node, what, progress| collection::draft::joined(act.runner_act(node, what, progress))),
                    remove: Rc::new(move |asked, then| {
                        let ask = files_impact::Ask { affected: asked.affected, title: asked.question, intro: asked.impact.join(" "), confirm: asked.apply.into() };
                        files.confirm(ask, then);
                    }),
                }
            }
            None => smoke_support::runner(),
        };
        let (show, hide, shown, toast) = (shell.clone(), shell.clone(), shell.clone(), shell.clone());
        panels.set_runner(
            ops,
            collection::runner::Host {
                show: Rc::new(move || show.show_runner()),
                hide: Rc::new(move || hide.hide_runner()),
                shown: Rc::new(move || shown.runner_shown()),
                toast: Rc::new(move |message| toast.toast(message)),
            },
        );
        if let Some(runner) = panels.runner() {
            let keys = runner.clone();
            shell.set_runner(shell::view::RunnerHook { view: Rc::new(move |area, surface| runner.view(area, surface)), key: Rc::new(move |key| keys.key(key)) });
        }
        panels.set_designer(match &app.backend {
            Some(backend) => backend.designer_ops(collection::designer::dock_reader(cx.window_info.clone())),
            None => smoke_support::designer(),
        });
        let (unread, lines, read) = (panels.clone(), panels.clone(), panels.clone());
        shell.set_notices(shell::view::NoticesHook {
            unread: Rc::new(move || unread.notice_unread()),
            lines: Rc::new(move || lines.notice_lines()),
            read: Rc::new(move |key| read.read_notice(key)),
        });
        let listed = panels.clone();
        shell.set_collections(Rc::new(move || listed.collections()));
        let (read, write) = (panels.clone(), panels.clone());
        shell.set_shepherd_source(
            Rc::new(move || read.shepherd_source()),
            Rc::new(move |source| {
                write.set_shepherd_source(source);
            }),
        );
        let bind = shell.clone();
        panels.set_bind(Rc::new(move |slot, id| {
            // A peek is no slot of the tree: it changes what it shows, unsaved.
            if !bind.set_float_panel(slot, shell::layout::Panel::Collection(id.clone())) {
                bind.change(|layout| layout.set_panel(slot, Some(shell::layout::Panel::Collection(id))))
            }
        }));
        let beside = shell.clone();
        panels.set_beside(Rc::new(move |slot| beside.slot_beside(slot)));
        let pick_collection = shell.clone();
        panels.set_pick_collection(Rc::new(move |slot| {
            pick_collection.focus(slot);
            pick_collection.open_menu(shell::view::Menu::OpenCollection);
        }));
        let guard = shell.clone();
        panels.set_guard(Rc::new(move |slots, then| guard.guarded(slots, Rc::new(move |_| then()))));
        {
            let (unsaved, save, discard, new, open, selection, active, unsaved_chips) =
                (panels.clone(), panels.clone(), panels.clone(), panels.clone(), panels.clone(), panels.clone(), panels.clone(), panels.clone());
            shell.set_collection_ops(shell::view::CollectionOps {
                unsaved: Rc::new(move |slot, closing| unsaved.shows_unsaved(slot, closing)),
                save: Rc::new(move |slot, name| save.save_unsaved(slot, name)),
                discard: Rc::new(move |slot| discard.discard_unsaved(slot)),
                new_collection: Rc::new(move |slot| new.new_collection(slot)),
                open_collection: Rc::new(move |slot, id| open.open_collection(slot, id)),
                from_selection: Rc::new(move |slot| selection.create_from_selection(slot)),
                open_unsaved: Rc::new(move |slot, chips| unsaved_chips.open_unsaved(slot, chips)),
                active: Rc::new(move || active.active_slot()),
            });
        }
        let widths = shell.clone();
        panels.set_width(Rc::new(move |slot, column, width| {
            widths.change(|layout| layout.set_column_width(slot, column, width));
        }));
        let pick = shell.clone();
        panels.set_pick_source(Rc::new(move |slot| pick.open_menu(shell::view::Menu::Source(slot))));
        let links = shell.clone();
        panels.set_open_link(Rc::new(move |slot, id| links.link_item(slot, id)));
        let navigate = shell.clone();
        panels.set_navigate(Rc::new(move |item| navigate.open_navigate(item)));
        let (lists, select) = (panels.clone(), panels.clone());
        shell.set_navigate(shell::view::NavigateHook {
            lists: Rc::new(move |collection, item| lists.lists(collection, item)),
            select: Rc::new(move |slot, item| select.select_in(slot, item)),
        });
        let inspect = shell.clone();
        panels.set_inspect(Rc::new(move |slot| inspect.focus_follower(slot)));
    }
    {
        let links = app.clone();
        let links_view: Rc<dyn Fn() -> View> = Rc::new(move || {
            links.link_settings.refresh();
            links.link_settings.view()
        });
        #[cfg(feature = "live")]
        let registered = if let Some(backend) = &app.backend {
            let keys = settings::register(&shell, cx, backend.root().to_path_buf(), Some(backend.fleet_access()), app.files_impact.clone(), links_view.clone());
            keys.load();
            *app.command_keys.borrow_mut() = Some(keys);
            true
        } else {
            false
        };
        #[cfg(not(feature = "live"))]
        let registered = false;
        if !registered {
            shell.add_settings_page(shell::settings::Page {
                group: "You",
                name: "General",
                about: "How tod opens links to its items.",
                keywords: "link tod:// scheme open",
                sections: vec!["Links"],
                build: links_view,
            });
        }
    }
    #[cfg(feature = "live")]
    if app.backend.is_some() {
        let improve = app.clone();
        shell.add_settings_page(shell::settings::Page {
            group: "Process",
            name: "Self-improvement",
            about: "How tod reviews its own process and learns from what went wrong.",
            keywords: "lessons process review improve",
            sections: Vec::new(),
            build: Rc::new(move || {
                improve.improvement_settings.load(&improve);
                column().w_full().h(560.).child(improve.improvement_settings.view(&improve)).into()
            }),
        });
    }
    lifecycle_settings::register(&app, &shell, cx, workflow_actions);
    app.attach_shell(&shell, cx);
    let open_search = app.clone();
    let shell_view = shell.view(hosted, move || open_search.open(None, false));
    #[cfg(feature = "live")]
    let files_dialog = app.files_impact.as_ref().map(files_impact::FilesImpact::view);
    #[cfg(not(feature = "live"))]
    let files_dialog: Option<View> = None;
    let view = cx.render(
        overlay()
            .w_full()
            .h_full()
            .bg(tok::BACKGROUND)
            .on_event(move |event| {
                // The driver (agent socket builds) tells the user's input from
                // the agent's before anything acts on it.
                if let Some(shell) = shortcut.shell.borrow().clone()
                    && shell.watch_input(event)
                {
                    return;
                }
                if event.phase != EventPhase::Bubble
                    && let InputEvent::KeyDown {
                        key: Key::Character(key),
                        modifiers,
                        repeat: false,
                    } = &event.event
                    && modifiers.primary_shortcut()
                    && !modifiers.alt
                    && key.eq_ignore_ascii_case("k")
                    && !shortcut.open.get()
                {
                    shortcut.open(None, false);
                    event.prevent_default();
                    event.stop_propagation();
                    return;
                }
                // A command given a key runs by it, unless a shortcut is being recorded.
                #[cfg(feature = "live")]
                if event.phase != EventPhase::Bubble
                    && let InputEvent::KeyDown { key: Key::Character(key), modifiers, repeat: false } = &event.event
                    && (modifiers.primary_shortcut() || modifiers.alt)
                    && !shortcut.open.get()
                    && !shortcut.shell.borrow().as_ref().is_some_and(|shell| shell.is_recording_keys())
                {
                    let command = shortcut
                        .command_keys
                        .borrow()
                        .as_ref()
                        .and_then(|keys| keys.command_for(key, modifiers.primary_shortcut(), modifiers.alt, modifiers.shift));
                    if let Some(command) = command {
                        shortcut.run_command_key(&command);
                        event.prevent_default();
                        event.stop_propagation();
                    }
                }
            })
            .font_family("Geist")
            .child(shell_view)
            .child(pages_layer(pages, app.surface.clone()))
            .child(message_bar(message))
            .children(outline_dialog)
            .children(files_dialog)
            .child(app.report.view())
            .child(palette_backdrop(&app))
            .child(palette_view(&app)),
    );
    text_box::register_window(&cx.ui, &view);
    (app, view)
}

/// Click the element called `id`, where the user would see it (for the smoke tests).
fn click_on(ui: &zgx::widgets::WeakUi, view: &ViewHandle, id: &str) -> Result<(), String> {
    use zgx::input::PointerButton;
    let mut ui = ui.upgrade().ok_or("the window closed")?;
    ui.prepare_frame();
    let node = view.find(id).ok_or(format!("no {id}"))?;
    let bounds = ui.scene.borrow().visible_bounds(node).ok_or(format!("{id} is not on screen"))?;
    let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
    ui.dispatch(InputEvent::PointerDown { x, y, button: PointerButton::Primary });
    ui.dispatch(InputEvent::PointerUp { x, y, button: PointerButton::Primary });
    ui.prepare_frame();
    Ok(())
}

/// A window the smoke test opened and drives.
struct Observed {
    app: App,
    view: ViewHandle,
    ui: zgx::widgets::WeakUi,
    window: zgx_desktop::WindowHandle,
}

/// What every window of the app is built from.
struct Env {
    chat_state: PathBuf,
    workspace: Workspace,
    usage_path: Option<PathBuf>,
    views_path: Option<PathBuf>,
    saved: Option<Rc<saved::Saved>>,
    /// Each window reads the collection data for itself.
    make_data: Rc<dyn Fn() -> Result<collection::Data, Box<dyn std::error::Error>>>,
    /// How many windows besides the first have been opened.
    opened: std::cell::Cell<usize>,
    /// The windows opened besides the first, kept for the smoke test to
    /// drive (`None` outside it).
    observed: Option<RefCell<Vec<Observed>>>,
    #[cfg(feature = "live")]
    backend: Option<live::Backend>,
    /// The data root's logs, followed once for every window.
    feed: log::feed::Feed,
    /// The log's own window, one for the whole app.
    log_window: log::window::LogWindow,
    /// The windows open now, the log's aside.
    showing: std::cell::Cell<usize>,
}

/// One window's chat and content. Every window shows one of the data root's
/// views and saves into them; any other than the first (`window`: the views it
/// opens on) keeps its own chat state under the first's.
fn build_window(
    cx: &mut WindowContext,
    env: &Rc<Env>,
    data: Option<&collection::Data>,
    window: Option<(shell::views::Views, usize)>,
) -> Result<(App, ViewHandle), String> {
    let state = match &window {
        Some((_, number)) => env.chat_state.join("windows").join(number.to_string()),
        None => env.chat_state.clone(),
    };
    #[cfg(feature = "live")]
    let source: Rc<dyn chat::Source> = match &env.backend {
        Some(backend) => Rc::new(backend.clone()),
        None => Rc::new(chat::Memory::default()),
    };
    #[cfg(not(feature = "live"))]
    let source: Rc<dyn chat::Source> = Rc::new(chat::Memory::default());
    let chat = chat::Chats::new(cx, source, state);
    #[cfg(feature = "live")]
    if let Some(backend) = &env.backend {
        chat.follow(backend.conversations(), backend.changes());
    }
    let own;
    let data = match (&window, data) {
        (None, data) => data,
        (Some(_), _) => {
            own = (env.make_data)().map_err(|error| format!("Could not read the data for a new window. {error}"))?;
            Some(&own)
        }
    };
    let (app, view) = mount(
        cx,
        chat,
        env.workspace.clone(),
        env.usage_path.clone(),
        env.views_path.clone(),
        env.saved.clone(),
        data,
        #[cfg(feature = "live")]
        env.backend.clone(),
        window.as_ref().map(|(views, _)| views.clone()),
        env.feed.clone(),
    );
    // New Window and Pop Out Panel open a window from here.
    let shell = app.shell.borrow().clone().expect("shell attached");
    let windows = cx.windows.clone();
    let opener = env.clone();
    let report = shell.clone();
    shell.set_window_opener(Rc::new(move |views| {
        let number = opener.opened.get() + 1;
        opener.opened.set(number);
        let (env, report) = (opener.clone(), report.clone());
        windows.open(
            WindowOptions {
                title: "tod".into(),
                width: 1000.,
                height: 700.,
                min_size: Some((640., 400.)),
                ..Default::default()
            },
            move |cx| match build_window(cx, &env, None, Some((views, number))) {
                Ok((app, view)) => {
                    if let Some(observed) = &env.observed {
                        observed.borrow_mut().push(Observed { app: app.clone(), view, ui: cx.ui.downgrade(), window: cx.window.clone() });
                    }
                    // The window's content lives in its UI; keep the app with it.
                    cx.tasks.spawn(async move {
                        let _app = app;
                        std::future::pending::<()>().await;
                    });
                }
                Err(error) => {
                    cx.window.close();
                    report.state.update(|state| state.error = format!("Could not open the window. {error}"));
                }
            },
        );
    }));
    let (windows, opener) = (cx.windows.clone(), env.clone());
    shell.set_log_window(Rc::new(move || opener.log_window.show(&windows, &opener.feed)));
    // The log's window goes with the last of the others: it would keep tod
    // running with no way back to them.
    env.showing.set(env.showing.get() + 1);
    let left = env.clone();
    cx.on_closed(move || {
        left.showing.set(left.showing.get() - 1);
        if left.showing.get() == 0 {
            left.log_window.close();
        }
    });
    Ok((app, view))
}

/// What `frequency` counts beyond `written` (command, extra uses), taking it as
/// written: only that is added to the stored counts, so windows never overwrite each other.
#[cfg(feature = "live")]
fn unwritten_uses(written: &mut BTreeMap<String, u32>, frequency: &BTreeMap<String, u32>) -> Vec<(String, u32)> {
    let mut new = Vec::new();
    for (command, count) in frequency {
        let had = written.get(command).copied().unwrap_or(0);
        if *count > had {
            new.push((command.clone(), count - had));
            written.insert(command.clone(), *count);
        }
    }
    new
}

fn load_usage(path: &Path) -> Result<BTreeMap<String, u32>, Box<dyn std::error::Error>> {
    match std::fs::read(path) {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(error.into()),
    }
}

fn save_usage(
    path: &Path,
    usage: &BTreeMap<String, u32>,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    let next = path.with_extension(format!("tmp.{}", std::process::id()));
    std::fs::write(&next, serde_json::to_vec(usage)?)?;
    std::fs::rename(next, path)?;
    Ok(())
}

#[cfg(feature = "agent-socket")]
fn start_socket(cx: &mut WindowContext, view: ViewHandle, app: &App) -> std::io::Result<()> {
    use zgx_script::{ScriptHost, inspect};
    let host = ScriptHost::inline(&cx.ui.runtime, "tod", "");
    let session = inspect::Session::new(&cx.ui, view, &host, None);
    let shell = app.shell.borrow().clone().ok_or_else(|| std::io::Error::other("the window has no shell"))?;
    // The socket is served here, not by `inspect::serve`, so that a command
    // can wait while the user has the window (`driver.rs`).
    let driver = driver::Driver::new(shell, app.collections.clone(), cx.ui.downgrade(), Default::default());
    let server = driver::serve(driver.clone(), session, "tod", cx.tasks.clone())?;
    cx.tasks.spawn(driver::run_ticks(driver));
    eprintln!("ZGX inspection socket at {}", server.path().display());
    cx.on_closed(move || drop(server));
    Ok(())
}

/// Finds the bundled process docs and skills, says where they are, and opens nothing.
fn verify_process_bundle() -> Result<(), Box<dyn std::error::Error>> {
    let install = tod_core::process_bundle::TodInstallPaths::discover()?;
    tod_core::process_bundle::ProcessManifest::load(&install)?;
    println!("ok process_root={}", install.process_root().display());
    println!("ok skills_root={}", tod_core::skills::SkillsPaths::discover()?.root().display());
    Ok(())
}

/// The `tod` program: its launch options, the data root, and the first window.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let launched = chrono::Utc::now();
    // Work that waits on git says so, rather than freeze the window.
    tod_store::fleet::worktree::mark_current_thread_as_ui();
    // Before anything starts a thread, or the daemon, which inherits it.
    #[cfg(target_os = "macos")]
    let path_problem = login_path::adopt().err();
    #[cfg(not(target_os = "macos"))]
    let path_problem = None;
    // This process can make a node's sandbox (opening its shell or editor).
    tod_core::cloud_sync::register_sandbox_host();
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/agent/scratchpad/tod/palette-usage.json");
    let mut smoke = false;
    let mut first_run_smoke: Option<first_run::Smoke> = None;
    let mut data_root: Option<PathBuf> = None;
    let mut chat_state = None;
    let mut log_level: Option<tod_store::LogLevel> = None;
    // Read the data root only: no daemon is started or contacted, every write is refused.
    let mut read_only = std::env::var("TOD_READ_ONLY").is_ok_and(|value| !value.is_empty() && value != "0");
    // Links waiting to be shown: from the operating system's open-URL event
    // (which can arrive before the window exists) or from the command line.
    let links: Arc<Mutex<Vec<String>>> = Default::default();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--smoke-test" {
            smoke = true;
        } else if arg == "--register-links" {
            // The Settings button's action, for installers and scripts.
            link_handler::register().map_err(|error| format!("Could not register {}:// links. {error}", link::SCHEME))?;
            println!("{}", link_handler::status()?.describe());
            return Ok(());
        } else if arg == "--verify-process-bundle" {
            return verify_process_bundle();
        } else if arg == "--seed-smoke-root" {
            // Fill a new, empty directory with the smoke test's data, to run
            // `--smoke-test --data-root <dir>` on, and stop.
            let dir = PathBuf::from(args.next().ok_or("--seed-smoke-root needs a directory")?);
            smoke_support::seed_new_root(&dir)?;
            println!("Seeded {}", dir.display());
            return Ok(());
        } else if arg == "--smoke-first-run" {
            first_run_smoke = Some(first_run::Smoke::parse(&args.next().ok_or("--smoke-first-run needs quit or a data root")?)?);
        } else if arg == "--read-only" {
            read_only = true;
        } else if arg == "--log-level" {
            // This run's detail, over the setting (`tod.yml`, `log_level`).
            let level = args.next().ok_or("--log-level needs error, info, debug or trace")?;
            log_level = Some(level.to_string_lossy().parse()?);
        } else if arg == "--data-root" {
            data_root = Some(args.next().ok_or("--data-root needs a directory")?.into());
        } else if arg == "--state" {
            path = args.next().ok_or("--state needs a file")?.into();
        } else if arg == "--chat-state" {
            chat_state = Some(PathBuf::from(args.next().ok_or("--chat-state needs a directory")?));
        } else if arg.to_string_lossy().starts_with(&format!("{}:", link::SCHEME)) {
            // A link the operating system passed on the command line.
            links.lock().unwrap().push(arg.to_string_lossy().into_owned());
        } else {
            return Err(format!("Unknown argument {}", arg.to_string_lossy()).into());
        }
    }
    // The smoke test runs on a scratch data root it seeds itself (removed when
    // the run ends), unless it is given a data root to check.
    let scratch_run = smoke && data_root.is_none();
    let scratch = if scratch_run { Some(smoke_support::Scratch::new()?) } else { None };
    // What the scratch root holds, read back through the app's own loaders.
    let smoke_loaded = match &scratch {
        Some(scratch) => {
            smoke_support::install(smoke_support::seed(scratch.path())?);
            let reader = live::Backend::open_scratch(scratch.path())?;
            Some(reader.load_collection()?)
        }
        None => None,
    };
    let launch = Launch { launched, path, chat_state, smoke, read_only, log_level, links, path_problem };
    let outcome: Rc<Outcome> = Default::default();
    if !scratch_run && data_root.is_none() {
        // The same order as `tod-cli`'s: --data-root, TOD_DATA_ROOT, install.toml.
        data_root = tod_store::paths::resolve_startup_data_root(None).map_err(|error| format!("{error:#}"))?;
    }
    let event_links = launch.links.clone();
    let asking = !scratch_run && data_root.is_none();
    let show: Show = if !asking {
        if first_run_smoke.is_some() {
            return Err("--smoke-first-run needs a start with no data root configured.".into());
        }
        let backend = data_root.as_deref().map(|root| live::Backend::open(root, read_only)).transpose()?;
        if let Some(root) = &data_root {
            start_log(&launch, root)?;
        }
        prepare(&launch, data_root, backend, scratch.as_ref().map(|scratch| scratch.path()), smoke_loaded, outcome.clone())?
    } else if read_only || smoke {
        return Err("No data root. Pass --data-root <dir>, set TOD_DATA_ROOT, or start tod without --read-only to choose one.".into());
    } else {
        ask_first(launch, first_run_smoke.clone(), outcome.clone())
    };
    let options = if asking { first_run::window() } else { main_window() };
    let ran = chat::with_fonts(Application::new())?
        .application_id(link::APP_ID)?
        .on_application_event(move |event, _| {
            if let ApplicationEvent::OpenUrls(urls) = event {
                event_links.lock().unwrap().extend(urls);
            }
        })
        .window(options)
        .run(move |cx| {
            app_icon::set_dock_icon();
            show(cx);
        });
    if let Some(backend) = outcome.backend.take() {
        backend.quit_designer();
    }
    ran?;
    if let Some(error) = outcome.error.take() {
        return Err(error.into());
    }
    if (smoke || first_run_smoke.is_some()) && !outcome.passed.get() {
        return Err("Native ZGX smoke test failed".into());
    }
    #[cfg(feature = "live")]
    if scratch_run {
        // The checks that need a data root (Settings controls, a shortcut given
        // from the palette) run on a second scratch root, in a new process of
        // this same program: `--seed-smoke-root`, then `--smoke-test --data-root
        // <it> --read-only`. Nothing else is read or written.
        let dir = std::env::temp_dir().join(format!("tod-ui-smoke-{}", std::process::id()));
        let guard = scopeguard_remove(dir.clone());
        let exe = std::env::current_exe()?;
        let run = |args: &[&std::ffi::OsStr]| std::process::Command::new(&exe).args(args).status();
        if !run(&["--seed-smoke-root".as_ref(), dir.as_os_str()])?.success() {
            return Err("Could not seed the second scratch data root".into());
        }
        if !run(&["--smoke-test".as_ref(), "--data-root".as_ref(), dir.as_os_str(), "--read-only".as_ref()])?.success() {
            return Err("Native ZGX smoke test failed on the seeded scratch data root".into());
        }
        // The first run, on that same root: a configuration directory of its own.
        let first = smoke_support::Scratch::new()?;
        first_run::smoke_test(&exe, first.path(), &dir)?;
        drop(guard);
    }
    Ok(())
}

/// What the program was started with, for whichever data root it opens.
struct Launch {
    launched: chrono::DateTime<chrono::Utc>,
    /// `--state`.
    path: PathBuf,
    chat_state: Option<PathBuf>,
    smoke: bool,
    read_only: bool,
    log_level: Option<tod_store::LogLevel>,
    links: Arc<Mutex<Vec<String>>>,
    /// Why the login shell's `PATH` could not be taken, for the log.
    path_problem: Option<String>,
}

/// What the windows leave for `run` to report once they are closed.
#[derive(Default)]
struct Outcome {
    error: RefCell<Option<String>>,
    passed: std::cell::Cell<bool>,
    backend: RefCell<Option<live::Backend>>,
    /// Reads the log for as long as the app runs.
    log_runtime: RefCell<Option<tokio::runtime::Runtime>>,
}

/// Fills the first window.
type Show = Box<dyn FnOnce(&mut WindowContext)>;

/// The items and waiting decisions the smoke test's scratch root holds.
type SmokeLoaded = (Vec<collection::Item>, Vec<collection::decision::Decision>);

fn main_window() -> WindowOptions {
    WindowOptions {
        title: "tod".into(),
        width: 1160.,
        height: 750.,
        min_size: Some((960., 550.)),
        ..Default::default()
    }
}

/// Keep what an older build saved at `old`, now that it is kept at `new`:
/// moved the first time, and never over what is there.
fn renamed(old: &Path, new: &Path) -> std::io::Result<()> {
    if new.exists() || !old.exists() {
        return Ok(());
    }
    if let Some(folder) = new.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::rename(old, new)
        .map_err(|error| std::io::Error::new(error.kind(), format!("Could not move {} to {}: {error}", old.display(), new.display())))
}

/// `log/tod.log` in the data root, as every process of tod reads it. A read-only run
/// and the smoke test write nothing there.
fn start_log(launch: &Launch, root: &Path) -> Result<(), String> {
    if launch.read_only || launch.smoke {
        return Ok(());
    }
    tod_core::logging::init_app(&tod_store::TodPaths::at(root), launch.log_level).map_err(|error| format!("Could not start the log. {error:#}"))?;
    tod_core::logging::log_panics();
    tracing::info!("tod started");
    if let Some(error) = &launch.path_problem {
        tracing::error!("{error}");
    }
    Ok(())
}

/// Read what the app shows from the data root (`scratch`: the smoke test's own,
/// with what it holds), and return what fills the first window with it.
fn prepare(
    launch: &Launch,
    data_root: Option<PathBuf>,
    backend: Option<live::Backend>,
    scratch: Option<&Path>,
    smoke_loaded: Option<SmokeLoaded>,
    outcome: Rc<Outcome>,
) -> Result<Show, Box<dyn std::error::Error>> {
    let (path, smoke, read_only, links) = (launch.path.clone(), launch.smoke, launch.read_only, launch.links.clone());
    // The palette's use counts live in the data root's tod.db; a window with no
    // data root keeps them in its `--state` file as before.
    let frequency = match &backend {
        Some(_) if smoke => BTreeMap::new(),
        Some(backend) => backend.load_usage(&path)?,
        None if smoke => BTreeMap::new(),
        None => load_usage(&path)?,
    };
    let workspace = match &backend {
        Some(backend) => backend.load(frequency)?,
        None => Workspace::local(frequency),
    };
    // Views and saved collections are configuration in the data root's tod.db.
    let saved: Option<Rc<saved::Saved>> = match (&backend, &data_root) {
        (Some(backend), Some(root)) => Some(Rc::new(saved::open(backend, root)?)),
        _ => None,
    };
    // Each window reads the collection data for itself: its own change feed and
    // its own copy of the saved collections.
    let make_data: Rc<dyn Fn() -> Result<collection::Data, Box<dyn std::error::Error>>> = {
        let (backend, saved) = (backend.clone(), saved.clone());
        let smoke_loaded = smoke_loaded.clone();
        Rc::new(move || match (&backend, &saved) {
            (Some(backend), Some(saved)) => {
                let (items, decisions) = backend.load_collection()?;
                let answers = backend.clone();
                let ask = saved.ask.clone();
                Ok(collection::Data::from_store(
                    items,
                    decisions,
                    Rc::new(move |id, option| answers.answer_decision(id, option)),
                    saved.configs.clone(),
                    Rc::new(move |write| {
                        ask(match write {
                            collection::ConfigWrite::Put(config) => {
                                tod_store::saved_views::Op::PutCollection { collection: saved::row_of(&config), at: saved::now() }
                            }
                            collection::ConfigWrite::Delete(id) => tod_store::saved_views::Op::DeleteCollection { id },
                        })
                    }),
                )?
                .with_inspector(Rc::new(backend.clone()))
                .following(collection::Refresh {
                    events: backend.changes(),
                    load: {
                        let backend = backend.clone();
                        Rc::new(move || backend.reload_collection())
                    },
                }))
            }
            _ => {
                let (items, decisions) = smoke_loaded.clone().ok_or("No data root to read the collection from.")?;
                Ok(collection::Data::recording(items, decisions, smoke_support::config_writer(), smoke_support::inspector()))
            }
        })
    };
    let collection_data = Some(make_data()?);
    let demo = scratch.is_some();
    #[cfg(feature = "agent-socket")]
    let socket = zgx_script::inspect::asked();
    #[cfg(feature = "agent-socket")]
    if socket {
        zgx_script::inspect::prepare();
    }
    let chat_state = launch.chat_state.clone().unwrap_or_else(|| match (&data_root, scratch) {
        (Some(root), _) => root.join("chat-panel"),
        // The smoke test's conversations are part of its scratch data.
        (None, Some(scratch)) => scratch.join("chat-panel"),
        (None, None) => path.with_extension("chats"),
    });
    if let (Some(root), false) = (&data_root, launch.read_only) {
        renamed(&root.join("zgx-chats/panel-state"), &root.join("chat-panel/panel-state"))?;
    }
    let views_path = data_root
        .as_ref()
        .map_or_else(|| path.with_extension("views.json"), |root| root.join("zgx-views.json"));
    // The log window's reads.
    let log_runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
    let logs_of = data_root.as_deref().or(scratch).ok_or("No data root to read the log of.")?;
    let feed = log::feed::Feed::start(logs_of, launch.launched, log_runtime.handle().clone());
    outcome.log_runtime.replace(Some(log_runtime));
    Ok(Box::new(move |cx| {
        let env = Rc::new(Env {
            chat_state: chat_state.clone(),
            workspace: workspace.clone(),
            usage_path: (!smoke && backend.is_none()).then(|| path.clone()),
            views_path: (!smoke).then(|| views_path.clone()),
            saved: saved.clone(),
            make_data: make_data.clone(),
            opened: Default::default(),
            observed: smoke.then(Default::default),
            #[cfg(feature = "live")]
            backend: backend.clone(),
            feed: feed.clone(),
            log_window: Default::default(),
            showing: Default::default(),
        });
        outcome.backend.replace(backend.clone());
        let (app, view) = match build_window(cx, &env, collection_data.as_ref(), None) {
            Ok(built) => built,
            Err(error) => {
                outcome.error.replace(Some(format!("Could not load the chat panel. {error}")));
                cx.window.close();
                return;
            }
        };
        if !smoke {
            let app = app.clone();
            let links = links.clone();
            let window = cx.window.clone();
            #[cfg(all(feature = "live", unix))]
            if let Some(backend) = app.backend.as_ref().filter(|_| !read_only)
                && let Err(error) = link_handler::listen(&tod_core::notifications::link_socket(backend.root()), links.clone())
            {
                app.error.set(error);
            }
            cx.tasks.spawn(async move {
                loop {
                    let waiting = std::mem::take(&mut *links.lock().unwrap());
                    for url in &waiting {
                        app.open_link(url);
                    }
                    if !waiting.is_empty() {
                        window.set_minimized(false);
                        window.request_focus();
                    }
                    zgx::timer::sleep(Duration::from_millis(100)).await;
                }
            });
        }
        #[cfg(feature = "agent-socket")]
        if socket && let Err(error) = start_socket(cx, view.clone(), &app) {
            outcome.error.replace(Some(error.to_string()));
            cx.window.close();
            return;
        }
        if smoke {
            let window = cx.window.clone();
            let ui = cx.ui.downgrade();
            let outcome = outcome.clone();
            let env = env.clone();
            cx.tasks.spawn(async move {
                zgx::timer::sleep(Duration::from_millis(350)).await;
                let mut passed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let ui = &mut ui.upgrade().expect("native ZGX window");
                    if demo {
                        combined_smoke_test(ui, &app, &view);
                    } else {
                        live_smoke_test(ui, &app, &view);
                    }
                }))
                .is_ok();
                #[cfg(feature = "live")]
                if passed && demo {
                    passed = chat_focus_smoke_test(&ui, &app, &view).await;
                }
                #[cfg(feature = "live")]
                if passed && demo {
                    passed = chat::smoke::run(&ui, &app.reveal_chat().expect("a shell"), &view).await;
                }
                #[cfg(feature = "live")]
                if passed && demo {
                    let shell = app.shell.borrow().clone().expect("shell attached");
                    let (panels, chat) = (app.collections.clone().expect("collections"), app.reveal_chat().expect("a shell"));
                    if let Err(why) = collection::confusing::smoke(&ui, &panels, &chat, &view, |item| shell.show_task(item.into())).await {
                        eprintln!("Flagging a request failed: {why}");
                        passed = false;
                    }
                }
                if passed && demo {
                    let shell = app.shell.borrow().clone().expect("shell attached");
                    passed = log::smoke_test(&env.feed, &env.log_window, &ui, &shell, &view).await;
                }
                if passed {
                    passed = second_window_smoke_test(&env, &ui, &app, &view).await;
                }
                outcome.passed.set(passed);
                if passed {
                    println!(
                        "Native ZGX {} checks passed",
                        if demo {
                            "palette and collection"
                        } else {
                            "live palette"
                        }
                    );
                }
                window.close();
            });
        }
    }))
}

/// What fills the first window when no data root is configured: the first-run
/// question, and the app's own window once a folder is chosen.
fn ask_first(launch: Launch, smoke: Option<first_run::Smoke>, outcome: Rc<Outcome>) -> Show {
    Box::new(move |cx| {
        let (windows, window) = (cx.windows.clone(), cx.window.clone());
        #[cfg(feature = "agent-socket")]
        let socket: Rc<RefCell<Option<zgx_script::inspect::Server>>> = Default::default();
        // The smoke test chooses a seeded root and starts no daemon for it.
        let launch = Launch { read_only: smoke.is_some(), ..launch };
        let read_only = launch.read_only;
        let (checked, opened) = (smoke.is_some(), Rc::new(std::cell::Cell::new(false)));
        let enter: first_run::Enter = {
            let (outcome, opened) = (outcome.clone(), opened.clone());
            #[cfg(feature = "agent-socket")]
            let socket = socket.clone();
            Rc::new(move |backend| {
                use first_run::Stopped::{Refused, Saved};
                let root = backend.root().to_path_buf();
                let could_not_open = |error: String| Refused(format!("tod could not open {}. {error}", root.display()));
                // Everything that can fail is tried before the choice is saved.
                tod_store::TodSettings::load(&tod_store::TodPaths::at(&root)).map_err(|error| could_not_open(format!("{error:#}")))?;
                let show = prepare(&launch, Some(root.clone()), Some(backend), None, None, outcome.clone()).map_err(|error| could_not_open(error.to_string()))?;
                tod_core::install::save_data_root(&root).map_err(|error| Refused(format!("Could not save the choice. {error:#}")))?;
                start_log(&launch, &root).map_err(|error| Saved(format!("The choice is saved, but tod could not start. {error}")))?;
                // The main window serves its own socket at the same path.
                #[cfg(feature = "agent-socket")]
                drop(socket.take());
                let (window, outcome, opened) = (window.clone(), outcome.clone(), opened.clone());
                windows.open(main_window(), move |cx| {
                    show(cx);
                    window.close();
                    opened.set(true);
                    if checked {
                        outcome.passed.set(outcome.error.borrow().is_none());
                        cx.window.close();
                    }
                });
                Ok(())
            })
        };
        let (view, said) = first_run::show(cx, read_only, enter);
        #[cfg(feature = "agent-socket")]
        if zgx_script::inspect::asked() {
            use zgx_script::{ScriptHost, inspect};
            inspect::prepare();
            let host = ScriptHost::inline(&cx.ui.runtime, "tod", "");
            let tasks = cx.tasks.clone();
            match inspect::serve(inspect::Session::new(&cx.ui, view.clone(), &host, None), "tod", move |serving| tasks.spawn(serving)) {
                Ok(server) => {
                    eprintln!("ZGX inspection socket at {}", server.path().display());
                    socket.replace(Some(server));
                }
                Err(error) => {
                    outcome.error.replace(Some(error.to_string()));
                    cx.window.close();
                    return;
                }
            }
        }
        match smoke {
            Some(smoke) => first_run::drive(cx, view, said, smoke, outcome, opened),
            // The window's content lives in its UI.
            None => drop(view),
        }
    })
}

/// Removes a scratch directory when dropped.
#[cfg(feature = "live")]
struct RemoveOnDrop(PathBuf);

#[cfg(feature = "live")]
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!("Could not remove the scratch data root {}. {error}", self.0.display());
        }
    }
}

#[cfg(feature = "live")]
fn scopeguard_remove(dir: PathBuf) -> RemoveOnDrop {
    RemoveOnDrop(dir)
}

/// A lesson's conversation link (`open_chat_at` with a message): the chat opens
/// that conversation and its transcript scrolls to the named message
/// (`tod.chat.focus`, answered in `chat/ds/transcript.luau`), which is mounted
/// and on screen while the first message is not.
#[cfg(feature = "live")]
async fn chat_focus_smoke_test(ui: &zgx::widgets::WeakUi, app: &App, view: &ViewHandle) -> bool {
    const KEY_TURNS: usize = 60;
    const WANTED: i64 = 45;
    // (The demo workspace has no records for `open_chat_at` to find, so this
    // shows the panel a transcript directly.)
    let Some(panel) = app.reveal_chat() else { return false };
    let page = smoke_support::conversation(KEY_TURNS);
    let node = page.chat.as_ref().and_then(|chat| chat.focus.node_id()).expect("the page is about an item");
    let session = page.id;
    panel.show_page(chat::Ask { conversation: session, turn: Some(WANTED), ..chat::Ask::about(node) }, page);
    let message = |n: i64| format!("message-turn-{n}");
    let shown = |ui: &mut zgx::widgets::Ui, n: i64| {
        ui.prepare_frame();
        view.find(&message(n)).is_some_and(|node| ui.scene.borrow().visible_bounds(node).is_some_and(|bounds| bounds.height > 0.))
    };
    let mut waited = 0;
    loop {
        zgx::timer::sleep(Duration::from_millis(100)).await;
        waited += 1;
        let Some(mut ui) = ui.upgrade() else { return false };
        if shown(&mut ui, WANTED) || waited >= 50 {
            break;
        }
    }
    let Some(mut ui) = ui.upgrade() else { return false };
    let on_screen = shown(&mut ui, WANTED);
    let first_on_screen = shown(&mut ui, 1);
    if !on_screen || first_on_screen {
        let present: Vec<i64> = (1..=KEY_TURNS as i64).filter(|n| view.find(&message(*n)).is_some()).collect();
        eprintln!("mounted messages: {present:?}");
        eprintln!("The transcript did not scroll to message {WANTED}: it is {}on screen and message 1 is {}.", if on_screen { "" } else { "not " }, if first_on_screen { "on screen" } else { "not" });
        return false;
    }
    true
}

/// A second window, opened as the user would (Layout › New Window), shows the
/// same data root with a layout of its own, can be acted in, and closes.
/// Fails by returning false (the panic's message is printed by the harness).
async fn second_window_smoke_test(env: &Rc<Env>, ui: &zgx::widgets::WeakUi, app: &App, view: &ViewHandle) -> bool {
    let run = |check: &mut dyn FnMut()| std::panic::catch_unwind(std::panic::AssertUnwindSafe(check)).is_ok();
    let click = |ui: &mut zgx::widgets::Ui, view: &ViewHandle, id: &str| {
        ui.prepare_frame();
        let node = view.find(id).unwrap_or_else(|| panic!("missing {id}"));
        let bounds = ui.scene.borrow().visible_bounds(node).unwrap_or_else(|| panic!("{id} is hidden"));
        let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
        let button = PointerButton::Primary;
        ui.dispatch(InputEvent::PointerDown { x, y, button });
        ui.dispatch(InputEvent::PointerUp { x, y, button });
        ui.prepare_frame();
    };
    let primary = Modifiers {
        meta: cfg!(target_os = "macos"),
        control: !cfg!(target_os = "macos"),
        ..Default::default()
    };
    let shell = app.shell.borrow().clone().expect("shell attached");
    let layout_of = |shell: &shell::view::Shell| {
        let layout = shell.layout();
        layout.slots().map(|slot| (slot, layout.panel(slot).cloned())).collect::<Vec<_>>()
    };
    let before = layout_of(&shell);
    let first_view = shell.state.with_untracked(|s| s.views.current_name().to_string());
    // As the user: the Layout menu's New Window.
    if !run(&mut || {
        let ui = &mut ui.upgrade().expect("native ZGX window");
        shell.close_menu();
        press(ui, Key::Character("l".into()), Modifiers { alt: true, ..primary });
        click(ui, view, "layout-new-window");
    }) {
        return false;
    }
    let mut waited = 0;
    while env.observed.as_ref().is_some_and(|list| list.borrow().is_empty()) && waited < 100 {
        zgx::timer::sleep(Duration::from_millis(50)).await;
        waited += 1;
    }
    let Some(second) = env.observed.as_ref().and_then(|list| list.borrow_mut().pop()) else {
        eprintln!("New Window opened no window");
        return false;
    };
    zgx::timer::sleep(Duration::from_millis(300)).await;
    let ok = run(&mut || {
        let ui2 = &mut second.ui.upgrade().expect("the second window's UI");
        ui2.prepare_frame();
        let shell2 = second.app.shell.borrow().clone().expect("the second window has a shell");
        // Its own layout and view; the first window's is untouched.
        assert_eq!(shell2.layout().len(), 1, "a new window starts with one empty slot");
        assert_eq!(shell2.layout().panel(0), None);
        assert_ne!(shell2.state.with_untracked(|s| s.views.current_name().to_string()), first_view, "on a view of its own");
        assert_eq!(layout_of(&shell), before, "opening it changed nothing in the first window");
        // The same data root: it reads the same items and collections, and the same standing.
        let (one, two) = (app.collections.as_ref().expect("collections"), second.app.collections.as_ref().expect("collections"));
        // A saved collection is in the data root's tod.db, so a window on a
        // data root sees what this one saved; the scratch run keeps them in memory.
        #[cfg(feature = "live")]
        if app.backend.is_some() {
            assert_eq!(one.collections(), two.collections(), "the same saved collections");
        }
        assert!(one.smoke_item_count() > 0 && two.smoke_item_count() > 0, "both read items");
        #[cfg(feature = "live")]
        if app.backend.is_some() {
            assert_eq!(one.smoke_item_count(), two.smoke_item_count(), "the same items");
            assert_eq!(one.status_counts().into_iter().map(|(label, _)| label).collect::<Vec<_>>(), two.status_counts().into_iter().map(|(label, _)| label).collect::<Vec<_>>(), "the same counts");
        }
        #[cfg(feature = "live")]
        assert_eq!(
            app.backend.as_ref().map(|b| b.root().to_path_buf()),
            second.app.backend.as_ref().map(|b| b.root().to_path_buf()),
            "the same data root"
        );
        // Act in it: open a saved collection in its slot (⌘P, Open collection).
        press(ui2, Key::Character("p".into()), primary);
        click(ui2, &second.view, "set-panel-open-collection");
        click(ui2, &second.view, "open-collection-0");
        assert!(
            matches!(shell2.layout().panel(0), Some(shell::layout::Panel::Collection(_))),
            "the slot shows the collection: {:?} {:?} {:?}",
            shell2.layout().panel(0),
            two.smoke_error(0),
            shell2.state.with_untracked(|s| (s.error.clone(), s.menu.is_some()))
        );
        assert!(second.view.find("s0-collection-pane").is_some(), "and its list is on screen");
        assert_eq!(layout_of(&shell), before, "what it did stayed in it");
    });
    // Close it, as the window's own close does.
    second.window.close();
    let mut waited = 0;
    while !second.window.is_closed() && waited < 100 {
        zgx::timer::sleep(Duration::from_millis(50)).await;
        waited += 1;
    }
    if !second.window.is_closed() {
        eprintln!("the second window did not close");
        return false;
    }
    ok
}

/// Layout and shell: span, dragging a divider, the floating inspector, Keys kept
/// in a slot, the conversation's pin, outlining a followed panel, and the window
/// commands. Each leaves the layout as it found it.
fn layout_smoke_test(ui: &mut zgx::widgets::Ui, app: &App, view: &ViewHandle, primary: Modifiers) {
    use shell::layout::{Dir, Follow, Panel};
    let shell = app.shell.borrow().clone().expect("shell attached");
    let start = shell.layout();
    let start_views = shell.state.with_untracked(|s| s.views.len());
    let history = shell.state.with_untracked(|s| s.history.clone());
    let ordinary = Modifiers::default();
    let button = PointerButton::Primary;
    let centre = |ui: &zgx::widgets::Ui, id: &str| {
        let node = view.find(id).unwrap_or_else(|| panic!("{id} is on screen"));
        let bounds = ui.scene.borrow().visible_bounds(node).unwrap_or_else(|| panic!("{id} has bounds"));
        (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.)
    };

    // Span: offered only where it can be done, one undo step, and the slots still tile.
    let span = start
        .slots()
        .flat_map(|slot| [Dir::Left, Dir::Right, Dir::Up, Dir::Down].map(move |dir| (slot, dir)))
        .find(|(slot, dir)| {
            let mut probe = start.clone();
            probe.set_focus(*slot);
            probe.can_span(*dir)
        });
    let (slot, dir) = span.expect("the starter view has a slot that can span");
    shell.focus(slot);
    shell.open_menu(shell::view::Menu::Layout);
    ui.prepare_frame();
    let id = |dir| match dir {
        Dir::Left => "layout-span-left",
        Dir::Right => "layout-span-right",
        Dir::Up => "layout-span-up",
        Dir::Down => "layout-span-down",
    };
    for d in [Dir::Left, Dir::Right, Dir::Up, Dir::Down] {
        assert_eq!(view.find(id(d)).is_some(), shell.layout().can_span(d), "Span {d:?} is offered only where possible");
    }
    shell.close_menu();
    let before = shell.layout();
    shell.span(dir);
    ui.prepare_frame();
    let after = shell.layout();
    assert_ne!(after.rects(), before.rects(), "the span moved slots");
    assert_eq!(after.focus(), slot, "focus stays in the spanned slot");
    let area: f32 = after.rects().values().map(|r| r.w * r.h).sum();
    assert!((area - 1.).abs() < 1e-3, "the slots still tile the window");
    shell.undo();
    ui.prepare_frame();
    assert_eq!(shell.layout().rects(), before.rects(), "a span undoes in one step");
    shell.focus(start.focus());

    // Dragging a divider with the mouse: it follows the pointer and is one undo step.
    let (x, y) = centre(ui, "divider-root");
    let ratio = |layout: &shell::layout::Layout| layout.dividers()[0].ratio;
    let before = shell.layout();
    ui.dispatch(InputEvent::PointerMove { x, y });
    ui.dispatch(InputEvent::PointerDown { x, y, button });
    ui.dispatch(InputEvent::PointerMove { x: x - 80., y });
    ui.dispatch(InputEvent::PointerMove { x: x - 120., y });
    assert!(ratio(&shell.layout()) < ratio(&before), "the arrangement updates as you drag");
    ui.dispatch(InputEvent::PointerUp { x: x - 120., y, button });
    ui.prepare_frame();
    // Ended, not held; the divider followed the pointer, so it may still be hovered.
    assert!(shell.state.with_untracked(|s| !matches!(s.divider, Some((_, true)))), "the drag ended");
    assert!(ratio(&shell.layout()) < ratio(&before));
    shell.undo();
    ui.prepare_frame();
    assert_eq!(shell.layout().rects(), before.rects(), "the whole drag undoes as one step");

    // The floating inspector: an item no inspector shows opens one over the window.
    shell.focus(0);
    shell.set_follow(1, Follow::Item("pinned-a".into()));
    shell.set_follow(4, Follow::Item("pinned-b".into()));
    let spec = smoke_support::id(smoke_support::SPEC_1);
    let child = smoke_support::id(smoke_support::CHILD_A);
    shell.show_item(spec.to_string());
    ui.prepare_frame();
    assert!(view.find("float-inspector").is_some(), "no inspector shows it, so it floats");
    assert!(shell.layout().float_focused());
    // Opening it puts keyboard focus in its body, so 1-9 answer without a click.
    let float_slot = shell.layout().float().expect("open").slot;
    assert_eq!(ui.input.focused(), view.find(&format!("s{float_slot}-inspector")), "the floating inspector takes keyboard focus");
    // A link inside it opens in it; a pinned inspector's link opens the floating one.
    shell.show_item(smoke_support::id(smoke_support::PARENT).to_string());
    ui.prepare_frame();
    ui.prepare_frame();
    let first_link = [child.clone()].iter().map(|t| format!("s{float_slot}-link-{t}")).find(|id| view.find(id).is_some());
    let link = first_link.expect("the seeded item has a link in the floating inspector");
    {
        let (x, y) = centre(ui, &link);
        ui.dispatch(InputEvent::PointerDown { x, y, button });
        ui.dispatch(InputEvent::PointerUp { x, y, button });
        ui.prepare_frame();
        let float = shell.layout().float().cloned().expect("still open");
        assert_eq!(float.slot, float_slot, "a link inside the floating inspector opens in it");
        assert_eq!(float.item.as_deref(), Some(child.as_ref()), "it now shows the link's item");
        assert_eq!(ui.input.focused(), view.find(&format!("s{float_slot}-inspector")), "and keeps focus");
    }
    shell.close_float();
    ui.prepare_frame();
    assert!(!shell.link_item(0, &child), "an inspector that follows a panel leaves a link to its selection");
    assert!(shell.link_item(1, &child), "a pinned inspector opens the floating one");
    ui.prepare_frame();
    assert_eq!(shell.layout().float().and_then(|f| f.item.clone()).as_deref(), Some(child.as_ref()));
    shell.close_float();
    ui.prepare_frame();
    shell.show_item(spec.to_string());
    ui.prepare_frame();
    press(ui, Key::Escape, ordinary);
    assert!(view.find("float-inspector").is_none(), "Escape closes it");
    assert_eq!(shell.layout().focus(), 0, "focus returns to where it was");
    // Navigate to: the title of a floating inspector lists the views whose
    // collections list its item; picking one selects it there.
    shell.show_item(child.to_string());
    ui.prepare_frame();
    let float_slot = shell.layout().float().expect("open").slot;
    let (x, y) = centre(ui, &format!("s{float_slot}-navigate"));
    ui.dispatch(InputEvent::PointerDown { x, y, button });
    ui.dispatch(InputEvent::PointerUp { x, y, button });
    ui.prepare_frame();
    assert!(view.find("navigate-0").is_some(), "a view lists the task");
    press(ui, Key::Enter, ordinary);
    ui.prepare_frame();
    ui.prepare_frame();
    assert!(view.find("float-inspector").is_none(), "going there closes the floating panel");
    let listing = shell.layout().focus();
    assert!(matches!(shell.layout().panel(listing), Some(shell::layout::Panel::Collection(_))), "the collection panel has focus");
    // To another view: the floating panel does not come along.
    let original = shell.state.with_untracked(|s| s.views.current_index());
    shell.state.update(|s| {
        let _ = s.views.create("Navigate copy", Some(original));
    });
    let copy = shell.state.with_untracked(|s| s.views.current_index());
    shell.switch_view(original);
    ui.prepare_frame();
    shell.show_task(child.to_string());
    ui.prepare_frame();
    shell.open_navigate(child.to_string());
    ui.prepare_frame();
    press(ui, Key::ArrowDown, ordinary);
    press(ui, Key::Enter, ordinary);
    ui.prepare_frame();
    ui.prepare_frame();
    assert_eq!(shell.state.with_untracked(|s| s.views.current_index()), copy, "the second entry is the other view");
    assert!(view.find("float-inspector").is_none(), "no floating panel in the view gone to");
    shell.delete_view();
    shell.switch_view(original);
    ui.prepare_frame();
    shell.open_navigate("no-such-item".into());
    ui.prepare_frame();
    assert!(view.find("navigate-none").is_some(), "it says when no view lists the item");
    press(ui, Key::Escape, ordinary);
    assert!(view.find("navigate-none").is_none(), "Escape closes it");
    shell.focus(0);
    shell.undo();
    shell.undo();
    ui.prepare_frame();

    // Keys kept in a slot with Shift+F1, following the focused panel.
    shell.focus(2);
    press(ui, Key::Function(1), Modifiers { shift: true, ..ordinary });
    assert!(view.find("keys-slot").is_some(), "Shift+F1 keeps Keys in a slot");
    assert_eq!(shell.layout().focus(), 2, "focus stays");
    press(ui, Key::Function(1), Modifiers { shift: true, ..ordinary });
    assert!(view.find("keys-slot").is_none(), "again closes it");
    shell.undo();
    shell.undo();
    ui.prepare_frame();
    assert_eq!(shell.layout().rects(), start.rects());

    // The conversation has a pin, and its menu.
    assert!(view.find("pin-2").is_some(), "a conversation has a pin");
    shell.focus(2);
    press(ui, Key::Character("p".into()), Modifiers { alt: true, ..primary });
    assert!(view.find("follow-0").is_some(), "Command-Option-P opens the conversation's Follow menu");
    press(ui, Key::Escape, ordinary);
    shell.set_follow(2, Follow::Slot(0));
    ui.prepare_frame();
    assert_eq!(shell.layout().follow(2), Follow::Slot(0));
    // Pointing at the pin outlines the panel it follows.
    let (x, y) = centre(ui, "pin-2");
    ui.dispatch(InputEvent::PointerMove { x, y });
    ui.prepare_frame();
    assert_eq!(shell.state.with_untracked(|s| s.hover_slot), Some(0), "pointing at the name outlines the panel");
    ui.dispatch(InputEvent::PointerMove { x: 2., y: 2. });
    ui.prepare_frame();
    assert_eq!(shell.state.with_untracked(|s| s.hover_slot), None);
    shell.undo();
    ui.prepare_frame();

    // New Window and Pop Out Panel hand a layout to whatever opens windows.
    let opened: Rc<RefCell<Vec<shell::views::Views>>> = Default::default();
    let log = opened.clone();
    let real_opener = shell.window_opener();
    shell.set_window_opener(Rc::new(move |views| log.borrow_mut().push(views)));
    shell.new_window();
    shell.focus(1);
    shell.pop_out();
    let opened = opened.borrow();
    assert_eq!((opened[0].layout().len(), opened[0].layout().panel(0)), (1, None), "a new window has one empty slot");
    assert_eq!(opened[0].current_name(), "View 2", "a new window shows a new view of its own");
    assert_eq!(opened[1].layout().panel(0), Some(&Panel::Inspector), "a popped-out panel keeps its kind");
    assert_eq!(opened[1].current_name(), "View 2", "named from this window's own views, which are not changed");
    assert_eq!(shell.state.with_untracked(|s| s.views.len()), start_views, "the source window keeps its views");
    assert_eq!(shell.layout().panel(1), Some(&Panel::Inspector), "the source keeps its panel");
    if let Some(real) = real_opener {
        shell.set_window_opener(real);
    }
    shell.focus(start.focus());
    shell.state.update(|s| s.history = history.clone());

    // ⌘Z takes the newer of the window's last step and the store's last data
    // change, and the Layout menu names it (REQ-UNDO-01).
    let now = shell::layout::now_ms();
    let fake = |at: i64| shell::view::DataHistory {
        steps: Rc::new(move || {
            vec![shell::view::DataStep { id: "d".into(), label: "Renamed \"A\" to \"B\"".into(), at, undone_at: None, target: None }]
        }),
        run: Rc::new(|_, _, _| panic!("only named here, not run")),
    };
    let real = shell.set_data_history(Some(fake(now + 60_000)));
    assert_eq!(shell.next_label(true).as_deref(), Some("Renamed \"A\" to \"B\""), "the newer data change comes first");
    shell.set_data_history(Some(fake(0)));
    shell.state.update(|s| s.history.record(start.clone()));
    assert_eq!(shell.next_label(true).as_deref(), Some("Layout change"), "the newer layout change comes first");
    // ⌘Z pressed again while a data change is being undone undoes the next one
    // when that is done; a failure drops what waited.
    {
        let stack: Rc<RefCell<Vec<shell::view::DataStep>>> = Rc::new(RefCell::new(
            ["1", "2", "3"]
                .iter()
                .zip(1..)
                .map(|(id, n)| shell::view::DataStep { id: id.to_string(), label: format!("Edit {id}"), at: now + 60_000 + n, undone_at: None, target: None })
                .collect(),
        ));
        let ran: Rc<RefCell<Vec<String>>> = Default::default();
        let (steps, log) = (stack.clone(), ran.clone());
        shell.set_data_history(Some(shell::view::DataHistory {
            steps: Rc::new(move || steps.borrow().clone()),
            run: Rc::new(move |id, _, _| {
                log.borrow_mut().push(id);
                Box::pin(std::future::pending())
            }),
        }));
        let z = |repeat| InputEvent::KeyDown { key: Key::Character("z".into()), modifiers: primary, repeat };
        for repeat in [false, false, false, true, true] {
            ui.dispatch(z(repeat));
        }
        assert_eq!(*ran.borrow(), ["3"], "one at a time");
        let done = stack.borrow_mut().pop().unwrap();
        shell.data_step_ended(done, true, Ok(shell::view::StepResult::Done("Edit 3".into())));
        assert_eq!(*ran.borrow(), ["3", "2"], "the second press undoes the change before");
        let failed = stack.borrow().last().unwrap().clone();
        shell.data_step_ended(failed, true, Err("no".into()));
        assert_eq!(*ran.borrow(), ["3", "2"], "a failure drops the third press, and a held key never waits");
        shell.state.update(|s| s.error.clear());
    }
    // An undo that meets a later change asks (REQ-UNDO-01, "ask per
    // conflict"): an in-window prompt with the three choices and Cancel,
    // operated by keys; nothing runs until one is chosen.
    {
        use tod_store::fleet::command_log::{Change, Conflict, ConflictKind, Resolution};
        let asked: Rc<RefCell<Vec<Option<Resolution>>>> = Default::default();
        let log = asked.clone();
        shell.set_data_history(Some(shell::view::DataHistory {
            steps: Rc::new(|| Vec::new()),
            run: Rc::new(move |_, _, resolution| {
                log.borrow_mut().push(resolution);
                Box::pin(async { Ok(shell::view::StepResult::Done("Renamed".into())) })
            }),
        }));
        let step = shell::view::DataStep { id: "d".into(), label: "Renamed \"A\" to \"B\"".into(), at: now, undone_at: None, target: None };
        let conflict = Conflict {
            entry_id: uuid::Uuid::new_v4(),
            label: step.label.clone(),
            back: true,
            kind: ConflictKind::Newer,
            since: vec![Change { who: "agent:claude".into(), at: now, label: "Renamed \"B\" to \"C\"".into() }],
            reason: "\"Renamed B to C\" came after it and has to be undone first.".into(),
            before: "A".into(),
            after: "C".into(),
            choices: vec![Resolution::KeepTheirs, Resolution::TakeMine, Resolution::Both],
        };
        shell.close_menu();
        shell.show_conflict(step, true, conflict);
        ui.prepare_frame();
        assert!(view.find("undo-conflict").is_some(), "the prompt is in the window");
        assert!(view.find("undo-conflict-since-0").is_some(), "it says who changed what since");
        for choice in 0..4 {
            assert!(view.find(&format!("undo-conflict-choice-{choice}")).is_some(), "three choices and Cancel");
        }
        // Esc keeps everything as it is: nothing was run.
        press(ui, Key::Escape, Modifiers::default());
        ui.prepare_frame();
        assert!(view.find("undo-conflict").is_none() && asked.borrow().is_empty(), "Esc cancels and changes nothing");
        // ⌘Z while it is open does not stack another question; the number keys choose.
        let step = shell::view::DataStep { id: "d".into(), label: "x".into(), at: now, undone_at: None, target: None };
        let again = Conflict { choices: vec![Resolution::KeepTheirs, Resolution::TakeMine, Resolution::Both], ..shell_conflict_for_smoke(now) };
        shell.show_conflict(step, true, again);
        ui.prepare_frame();
        press(ui, Key::Character("z".into()), primary);
        assert!(asked.borrow().is_empty(), "the prompt owns the keyboard");
        press(ui, Key::ArrowDown, Modifiers::default());
        press(ui, Key::Enter, Modifiers::default());
        assert_eq!(asked.borrow().as_slice(), &[Some(Resolution::TakeMine)], "the arrow and Enter chose Take mine");
        shell.close_conflict_for_smoke();
        // A workflow run that already acted outside tod says what undo cannot
        // reverse and offers to leave it or restore the rows anyway.
        let step = shell::view::DataStep { id: "d".into(), label: "Started a workflow run".into(), at: now, undone_at: None, target: None };
        let external = Conflict {
            kind: ConflictKind::External,
            since: Vec::new(),
            reason: "it cannot reverse what the run already did outside tod. Step \"implement\" was handed to an agent; anything it pushed, posted or ran stays done".into(),
            choices: vec![Resolution::KeepTheirs, Resolution::TakeMine],
            ..shell_conflict_for_smoke(now)
        };
        shell.show_conflict(step, true, external);
        ui.prepare_frame();
        assert!(view.find("undo-conflict-choice-2").is_some() && view.find("undo-conflict-choice-3").is_none(), "two choices (leave it, restore anyway) and Cancel");
        assert!(view.find("undo-conflict-since-0").is_none() && view.find("undo-conflict-detail").is_some(), "no later change, and it says what stays done");
        shell.close_conflict_for_smoke();
    }
    shell.set_data_history(real);
    shell.state.update(|s| s.history = history);
}

fn shell_conflict_for_smoke(now: i64) -> tod_store::fleet::command_log::Conflict {
    use tod_store::fleet::command_log::{Change, Conflict, ConflictKind, Resolution};
    Conflict {
        entry_id: uuid::Uuid::new_v4(),
        label: "x".into(),
        back: true,
        kind: ConflictKind::Newer,
        since: vec![Change { who: "user".into(), at: now, label: "y".into() }],
        reason: "later".into(),
        before: "a".into(),
        after: "b".into(),
        choices: vec![Resolution::KeepTheirs],
    }
}

/// REQ-FOLLOW-01's acceptance: two pairs, each inspector changing only with its
/// own collection; removing a collection sends its inspector back to any panel
/// with a toast; undo brings the pair back. Links are made with the keyboard.
/// The conversation's title buttons take a click: its list opens, a new
/// conversation takes the place of the one shown, and Close empties the panel.
fn conversation_header_smoke_test(ui: &mut zgx::widgets::Ui, view: &ViewHandle, panel: &chat::Panel) {
    let page = smoke_support::conversation(2);
    let node = page.chat.as_ref().and_then(|chat| chat.focus.node_id()).expect("the page is about an item");
    panel.show_page(chat::Ask { conversation: page.id, ..chat::Ask::about(node) }, page);
    let click = |ui: &mut zgx::widgets::Ui, name: &str| {
        ui.prepare_frame();
        ui.prepare_frame();
        let id = panel.id(name);
        let node = view.find(&id).unwrap_or_else(|| panic!("missing {id}"));
        let bounds = ui.scene.borrow().visible_bounds(node).unwrap_or_else(|| panic!("{id} is hidden"));
        let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
        ui.dispatch(InputEvent::PointerDown { x, y, button: PointerButton::Primary });
        ui.dispatch(InputEvent::PointerUp { x, y, button: PointerButton::Primary });
        ui.prepare_frame();
    };
    let first = panel.conversation();
    assert!(first.is_some(), "a conversation is shown");
    click(ui, "chat-sessions");
    assert!(panel.lists_conversations(), "the clock opens the item's conversations");
    click(ui, "chat-new");
    assert!(panel.conversation().is_some() && panel.conversation() != first, "New conversation shows another one");
    click(ui, "chat-agent");
    click(ui, "chat-agent-Codex");
    assert!(panel.runs_on(tod_agent::AgentPlatform::OpenAi), "a press on a menu item in a slot picks it");
    click(ui, "chat-close");
    assert_eq!(panel.conversation(), None, "Close empties the panel");
}

fn follow_smoke_test(ui: &mut zgx::widgets::Ui, app: &App, view: &ViewHandle, primary: Modifiers) {
    use shell::layout::Follow;
    let shell = app.shell.borrow().clone().expect("shell attached");
    let panels = app.collections.clone().expect("collections");
    let follow_key = Modifiers { alt: true, ..primary };
    let link = |ui: &mut zgx::widgets::Ui, inspector: u32, collection: u32| {
        shell.focus(inspector);
        ui.prepare_frame();
        press(ui, Key::Character("p".into()), follow_key);
        ui.prepare_frame();
        assert!(view.find("follow-0").is_some(), "Command-Option-P opens the Follow menu");
        let layout = shell.layout();
        let index = shell
            .follow_entries(&layout, inspector)
            .iter()
            .position(|(_, follow)| *follow == Follow::Slot(collection))
            .expect("the collection can be followed");
        press(ui, Key::Character((index + 1).to_string()), Modifiers::default());
        ui.prepare_frame();
        assert!(view.find("follow-0").is_none(), "picking closes the menu");
        assert_eq!(shell.layout().follow(inspector), Follow::Slot(collection));
    };
    link(ui, 1, 0);
    link(ui, 4, 3);
    let select = |ui: &mut zgx::widgets::Ui, slot: u32, id: &str| {
        shell.focus(slot);
        ui.prepare_frame();
        panels.open_item(id);
        ui.prepare_frame();
    };
    let (grandchild, spec, child) = (
        smoke_support::id(smoke_support::GRANDCHILD),
        smoke_support::id(smoke_support::SPEC_1),
        smoke_support::id(smoke_support::CHILD_A),
    );
    select(ui, 0, &grandchild);
    select(ui, 3, &spec);
    let shown = |slot| panels.shown(&shell.layout(), slot);
    assert_eq!(shown(1).as_deref(), Some(grandchild.as_ref()));
    assert_eq!(shown(4).as_deref(), Some(spec.as_ref()), "each inspector shows its own collection's item");
    select(ui, 0, &child);
    assert_eq!(shown(1).as_deref(), Some(child.as_ref()));
    assert_eq!(shown(4).as_deref(), Some(spec.as_ref()), "the other pair is untouched");
    assert!(view.find("s1-inspector-title").is_some() && view.find("s4-inspector-title").is_some());
    // Remove the second collection: its inspector goes back to any panel, with a toast.
    shell.focus(3);
    shell.change(|layout| layout.remove_focused());
    ui.prepare_frame();
    assert_eq!(shell.layout().follow(4), Follow::Any);
    assert!(view.find("toast").is_some());
    assert_eq!(
        shell.state.with_untracked(|state| state.toast.clone()),
        "Inspector 2 now follows any panel."
    );
    press(ui, Key::Character("z".into()), primary);
    ui.prepare_frame();
    assert_eq!(shell.layout().follow(4), Follow::Slot(3), "undo brings the pair back");
    assert_eq!(shell.layout().follow(1), Follow::Slot(0));
}

/// Smoke test layout: collections in slots 0 and 3, an inspector for each in
/// slots 1 and 4, and the conversation in slot 2.
fn smoke_starter() -> shell::layout::Layout {
    use shell::layout::{Axis, Layout, Node, Panel};
    let split = |axis, ratio, a, b| Node::Split { axis, ratio, a: Box::new(a), b: Box::new(b) };
    Layout::from_parts(
        split(
            Axis::Horizontal,
            0.75,
            split(
                Axis::Horizontal,
                0.66,
                split(Axis::Horizontal, 0.5, Node::Slot(0), Node::Slot(3)),
                split(Axis::Vertical, 0.5, Node::Slot(1), Node::Slot(4)),
            ),
            Node::Slot(2),
        ),
        vec![
            (0, Some(Panel::Collection(COLLECTIONS.into()))),
            (1, Some(Panel::Inspector)),
            (2, Some(Panel::Conversation)),
            (3, Some(Panel::Collection(COLLECTIONS.into()))),
            (4, Some(Panel::Inspector)),
        ],
        0,
    )
}

fn live_smoke_test(ui: &mut zgx::widgets::Ui, app: &App, view: &ViewHandle) {
    let item = app.workspace.with(|workspace| {
        workspace
            .tasks()
            .into_iter()
            .next()
            .expect("seed a live fixture")
            .item
    });
    app.open(None, false);
    ui.prepare_frame();
    assert_eq!(ui.input.focused(), view.find("palette-query"));
    ui.dispatch(InputEvent::Text(item.title));
    ui.prepare_frame();
    assert_eq!(
        app.current().unwrap().rows()[0].effect,
        Effect::Open(item.id.clone())
    );
    press(ui, Key::Enter, Modifiers::default());
    assert!(app.surface.get() == Surface::Collections, "opening a task shows the collections");
    #[cfg(feature = "live")]
    {
        // The data-root Settings controls and a shortcut given from the palette:
        // these need a data root, so they run here (and on the scratch root the
        // plain `--smoke-test` seeds and re-runs this on).
        let primary = Modifiers {
            meta: cfg!(target_os = "macos"),
            control: !cfg!(target_os = "macos"),
            ..Default::default()
        };
        assert!(settings::has_model(), "a data root registers the data-root Settings pages");
        press(ui, Key::Character(",".into()), primary);
        settings_controls_check(ui, app, view);
        press(ui, Key::Escape, Modifiers::default());
        palette_shortcut_check(ui, app, view, primary);
    }
}

/// The Settings controls that take keys (provider order, journey milestones),
/// over a document the check provides. Runs only on a window with a data root.
#[cfg(feature = "live")]
fn settings_controls_check(ui: &mut zgx::widgets::Ui, app: &App, view: &ViewHandle) {
    if !settings::has_model() {
        return;
    }
    let shell = app.shell.borrow().clone().expect("shell attached");
    settings::smoke_controls(ui, view, &shell);
}

/// Giving a palette command a key from the palette (Shift+Enter), then running
/// the command by that key. Runs only on a window with a data root.
#[cfg(feature = "live")]
fn palette_shortcut_check(ui: &mut zgx::widgets::Ui, app: &App, view: &ViewHandle, primary: Modifiers) {
    if !settings::has_model() {
        return;
    }
    let ordinary = Modifiers::default();
    // Giving a palette command a key, from the palette; the window then runs it by that key.
    let shell = app.shell.borrow().clone().expect("shell attached");
    let alt = Modifiers { alt: true, ..primary };
    let keys_ui = app.command_keys.borrow().clone().expect("a data root keeps shortcuts");
    press(ui, Key::Character("k".into()), primary);
    ui.dispatch(InputEvent::Text("split".into()));
    ui.prepare_frame();
    let first = view.find("palette-result-0").expect("a result");
    ui.dispatch(InputEvent::Text(" right".into()));
    ui.prepare_frame();
    assert_eq!(view.find("palette-result-0"), Some(first), "typing changes the results in place");
    let palette = app.current().unwrap();
    let row = &palette.rows()[palette.active().unwrap()];
    assert_eq!(row.kind, "Command");
    assert_eq!(row.effect, Effect::Run { command: "shell:layout:layout-split-right", targets: Vec::new() });
    press(ui, Key::Enter, Modifiers { shift: true, ..ordinary });
    ui.prepare_frame();
    assert!(app.assigning.get().is_some() && view.find("palette-assigning").is_some(), "Shift+Enter on a command waits for its keys");
    // Until the saved keys are read nothing can be given; it says so and keeps waiting.
    press(ui, Key::Character("j".into()), alt);
    ui.prepare_frame();
    assert!(view.find("palette-assigning-error").is_some(), "a refusal shows under the prompt");
    press(ui, Key::Escape, ordinary);
    ui.prepare_frame();
    assert!(app.assigning.get().is_none() && app.open.get(), "Escape stops giving a key and keeps the palette");
    press(ui, Key::Escape, ordinary);
    ui.prepare_frame();
    assert!(!app.open.get());
    // With the keys read, a key given to Split right runs it, and the palette shows it on the row.
    keys_ui.keys().set(Some(settings::command_keys::CommandKeys {
        keys: [("split-right".to_string(), appearance::Shortcut { key: 'j', primary: true, alt: true, shift: false })].into(),
    }));
    let before = shell.layout().slots().count();
    press(ui, Key::Character("j".into()), alt);
    ui.prepare_frame();
    assert_eq!(shell.layout().slots().count(), before + 1, "the window runs a command by its key");
    shell.undo();
    ui.prepare_frame();
    assert_eq!(shell.layout().slots().count(), before);
    press(ui, Key::Character("k".into()), primary);
    ui.dispatch(InputEvent::Text("split right".into()));
    let palette = app.current().unwrap();
    let row = &palette.rows()[palette.active().unwrap()];
    assert_eq!(row.shortcut, appearance::Shortcut { key: 'j', primary: true, alt: true, shift: false }.label(), "a command shows its key wherever it is offered");
    press(ui, Key::Escape, ordinary);
    keys_ui.keys().set(Some(Default::default()));

}

fn press(ui: &mut zgx::widgets::Ui, key: Key, modifiers: Modifiers) {
    ui.dispatch(InputEvent::KeyDown {
        key: key.clone(),
        modifiers,
        repeat: false,
    });
    ui.dispatch(InputEvent::KeyUp { key, modifiers });
    ui.prepare_frame();
}

/// Reads each text's lines as assistive technology is given them: one cut short
/// by an ellipsis once panicked there, at every update of the window.
fn read_every_text(scene: &zgx::scene::Scene) {
    let (mut left, mut read) = (vec![scene.root()], 0);
    while let Some(node) = left.pop() {
        left.extend_from_slice(scene.children(node));
        read += usize::from(scene.text_lines(node).is_some());
    }
    assert!(read > 0, "the window shows text");
}

fn combined_smoke_test(ui: &mut zgx::widgets::Ui, app: &App, view: &ViewHandle) {
    #[cfg(feature = "live")]
    settings::smoke_check();
    #[cfg(feature = "live")]
    live::read_only_smoke_check();
    // Settings offers the tod:// link button.
    let before = app.surface.get();
    app.surface.set(Surface::Settings);
    ui.prepare_frame();
    assert!(view.find("register-link-handler").is_some(), "Settings offers the tod:// link button");
    app.surface.set(before);
    ui.prepare_frame();
    let primary = Modifiers {
        meta: cfg!(target_os = "macos"),
        control: !cfg!(target_os = "macos"),
        ..Default::default()
    };
    let ordinary = Modifiers::default();
    press(ui, Key::Character("k".into()), primary);
    ui.dispatch(InputEvent::Text("design work".into()));
    let palette = app.current().unwrap();
    assert_eq!(
        palette.rows()[palette.active().unwrap()].effect,
        Effect::Open(collection::ID.into())
    );
    press(ui, Key::Enter, ordinary);
    ui.prepare_frame();
    assert_eq!(ui.input.focused(), view.find("s0-collection-pane"));
    read_every_text(&ui.scene.borrow());

    press(ui, Key::Character("k".into()), primary);
    ui.dispatch(InputEvent::Text("edit collection".into()));
    let palette = app.current().unwrap();
    assert_eq!(
        palette.rows()[palette.active().unwrap()].effect,
        Effect::Run {
            command: "edit-collection",
            targets: vec![collection::ID.into()]
        }
    );
    press(ui, Key::Enter, ordinary);
    assert_eq!(ui.input.focused(), view.find("s0-chip-strip"));
    press(ui, Key::Escape, ordinary);
    app.show_collections();
    ui.prepare_frame();
    app.collections.as_ref().unwrap().smoke_test(ui, view, 0, 3);

    // The palette (REQ-PALETTE-01): an empty query lists the commands, including
    // the shell's layout and Set Panel ones; a view found by name ranks first.
    press(ui, Key::Character("k".into()), primary);
    let palette = app.current().unwrap();
    let listed: Vec<(&str, String)> = palette.rows().iter().map(|row| (row.kind, row.title.clone())).collect();
    for wanted in ["Split Right", "New collection", "Open collection"] {
        assert!(
            listed.iter().any(|(kind, title)| *kind == "Command" && title == wanted),
            "an empty query lists {wanted}: {listed:?}"
        );
    }
    assert!(listed.iter().any(|(_, title)| title.starts_with("Set Panel: ")), "Set Panel for each panel type");
    assert_eq!(listed[0].0, "Command", "commands come first");
    press(ui, Key::Escape, ordinary);
    let first_view = app
        .shell
        .borrow()
        .as_ref()
        .expect("shell attached")
        .palette_offer()
        .views
        .remove(0);
    press(ui, Key::Character("k".into()), primary);
    ui.dispatch(InputEvent::Text(first_view.clone()));
    let palette = app.current().unwrap();
    assert_eq!(
        (palette.rows()[0].kind, palette.rows()[0].title.as_str()),
        ("View", first_view.as_str()),
        "a view found by name ranks first"
    );
    press(ui, Key::Escape, ordinary);
    ui.prepare_frame();

    // The shell: view picker, Layout menu, and focus between slots.
    assert!(view.find("view-picker").is_some());
    assert!(view.find("layout-menu").is_some());
    let alt_primary = Modifiers { alt: true, ..primary };
    press(ui, Key::Character("l".into()), alt_primary);
    assert!(view.find("layout-split-right").is_some(), "Layout menu opens with Cmd+Option+L");
    press(ui, Key::Escape, ordinary);
    assert!(view.find("layout-split-right").is_none(), "Escape closes the menu");
    // A press anywhere else closes it too, the title bar included, and the
    // Layout button closes rather than reopens it.
    let tap = |ui: &mut zgx::widgets::Ui, x: f32, y: f32| {
        ui.dispatch(InputEvent::PointerDown { x, y, button: PointerButton::Primary });
        ui.dispatch(InputEvent::PointerUp { x, y, button: PointerButton::Primary });
        ui.prepare_frame();
    };
    let centre = |ui: &mut zgx::widgets::Ui, id: &str| {
        ui.prepare_frame();
        let node = view.find(id).unwrap_or_else(|| panic!("missing {id}"));
        let bounds = ui.scene.borrow().visible_bounds(node).unwrap_or_else(|| panic!("{id} is hidden"));
        (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.)
    };
    for elsewhere in ["view-picker", "slot-area", "status-notices"] {
        let (x, y) = centre(ui, "layout-menu");
        tap(ui, x, y);
        assert!(view.find("layout-split-right").is_some(), "the Layout button opens the menu");
        let (x, y) = match elsewhere {
            "view-picker" => centre(ui, "view-picker"),
            "status-notices" => centre(ui, "status-notices"),
            _ => (x + 500., y + 300.),
        };
        tap(ui, x, y);
        assert!(view.find("layout-split-right").is_none() && view.find("new-view").is_none(), "a press on {elsewhere} closes the menu");
    }
    let (x, y) = centre(ui, "layout-menu");
    tap(ui, x, y);
    tap(ui, x, y);
    assert!(view.find("layout-split-right").is_none(), "a second press on the button closes the menu");
    // Splitting opens Set Panel on the new slot, and the keys drive it.
    {
        let shell = app.shell.borrow().clone().expect("shell attached");
        let before = shell.layout();
        shell.split(shell::layout::Axis::Horizontal);
        ui.prepare_frame();
        let slot = shell.layout().focus();
        assert!(view.find("set-panel-Inspector").is_some(), "a split asks what goes in the new slot");
        press(ui, Key::ArrowDown, ordinary);
        press(ui, Key::Enter, ordinary);
        ui.prepare_frame();
        assert!(shell.layout().panel(slot).is_some(), "Enter shows the highlighted panel");
        shell.change(move |layout| {
            *layout = before;
            true
        });
        ui.prepare_frame();
    }
    press(ui, Key::ArrowRight, alt_primary);
    {
        let layout = app.shell.borrow().as_ref().expect("shell attached").layout();
        let slot = layout.slots().find(|slot| layout.panel(*slot) == Some(&shell::layout::Panel::Conversation)).expect("a conversation slot");
        assert!(view.find(&format!("slot-conversation-{slot}")).is_some());
    }

    // New collection and Open collection (Set Panel menu, palette) and the
    // question before an <unsaved> collection is closed or replaced.
    {
        use shell::layout::Panel;
        let shell = app.shell.borrow().clone().expect("shell attached");
        let panels = app.collections.clone().expect("collection panels");
        let click_id = |ui: &mut zgx::widgets::Ui, id: &str| {
            ui.prepare_frame();
            let node = view.find(id).unwrap_or_else(|| panic!("missing {id}"));
            let bounds = ui.scene.borrow().visible_bounds(node).unwrap_or_else(|| panic!("{id} is hidden"));
            let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
            let button = zgx::input::PointerButton::Primary;
            ui.dispatch(InputEvent::PointerDown { x, y, button });
            ui.dispatch(InputEvent::PointerUp { x, y, button });
            ui.prepare_frame();
        };
        let unsaved_in = |slot| matches!(shell.layout().panel(slot), Some(Panel::Collection(id)) if id.starts_with("unsaved-"));
        let slots_before = shell.layout().slots().count();
        shell.focus(3);
        ui.prepare_frame();
        press(ui, Key::Character("p".into()), primary);
        ui.prepare_frame();
        assert!(view.find("set-panel-new-collection").is_some(), "Set Panel offers New collection");
        assert!(view.find("set-panel-open-collection").is_some(), "Set Panel offers Open collection");
        assert!(view.find("set-panel-create-from-selection").is_some());
        click_id(ui, "set-panel-new-collection");
        assert!(unsaved_in(3), "New collection binds the focused slot to an <unsaved> one");
        assert!(panels.shows_unsaved(3, &[3]));

        // Replacing it asks; Escape cancels and nothing changes.
        press(ui, Key::Character("p".into()), primary);
        click_id(ui, "set-panel-Resolve blockers");
        assert!(view.find("unsaved-dialog").is_some(), "Set Panel on an unsaved collection asks");
        assert!(view.find("unsaved-save").is_some() && view.find("unsaved-discard").is_some() && view.find("unsaved-cancel").is_some());
        press(ui, Key::Escape, ordinary);
        ui.prepare_frame();
        assert!(view.find("unsaved-dialog").is_none() && unsaved_in(3), "Cancel leaves the collection where it was");

        // Save names it, and then the panel is replaced.
        press(ui, Key::Character("p".into()), primary);
        click_id(ui, "set-panel-Resolve blockers");
        press(ui, Key::Enter, ordinary);
        ui.prepare_frame();
        assert!(view.find("unsaved-error").is_some(), "Save with no name is refused in the dialog");
        assert_eq!(ui.input.focused(), view.find("unsaved-name"));
        ui.dispatch(InputEvent::Text("Smoke packet".into()));
        press(ui, Key::Enter, ordinary);
        ui.prepare_frame();
        assert!(view.find("unsaved-dialog").is_none());
        assert_eq!(shell.layout().panel(3), Some(&Panel::Blockers), "after Save the panel is replaced");
        assert!(panels.has_collection("smoke-packet"), "and the collection is saved under its name");
        shell.change(|layout| layout.set_panel(3, Some(Panel::Collection(COLLECTIONS.into()))));
        ui.prepare_frame();

        // Open collection: pick a saved one; Discard drops the unsaved one.
        press(ui, Key::Character("p".into()), primary);
        click_id(ui, "set-panel-new-collection");
        assert!(unsaved_in(3));
        press(ui, Key::Character("p".into()), primary);
        click_id(ui, "set-panel-open-collection");
        assert!(view.find("open-collection-0").is_some() && view.find("open-collection-1").is_some(), "Open lists the saved collections");
        click_id(ui, "open-collection-1");
        assert!(view.find("unsaved-dialog").is_some(), "Open collection on an unsaved one asks");
        click_id(ui, "unsaved-discard");
        assert!(!unsaved_in(3));
        assert_eq!(shell.layout().panel(3), Some(&Panel::Collection("smoke-packet".into())));
        assert!(!panels.shows_unsaved(3, &[3]));

        // Remove Slot asks too; Cancel keeps the slot.
        press(ui, Key::Character("p".into()), primary);
        click_id(ui, "set-panel-new-collection");
        press(ui, Key::Character("l".into()), alt_primary);
        click_id(ui, "layout-remove");
        assert!(view.find("unsaved-dialog").is_some(), "Remove Slot on an unsaved collection asks");
        click_id(ui, "unsaved-cancel");
        assert_eq!(shell.layout().slots().count(), slots_before, "Cancel keeps the slot");
        assert!(unsaved_in(3));
        press(ui, Key::Character("l".into()), alt_primary);
        click_id(ui, "layout-remove");
        press(ui, Key::ArrowDown, ordinary);
        assert_eq!(shell.state.with_untracked(|s| s.menu_index), 1, "Down chooses Discard");
        press(ui, Key::Enter, ordinary);
        ui.prepare_frame();
        assert_eq!(shell.layout().slots().count(), slots_before - 1, "Discard removes the slot");
        press(ui, Key::Character("z".into()), primary);
        ui.prepare_frame();
        shell.focus(3);
        shell.change(|layout| layout.set_panel(3, Some(Panel::Collection(COLLECTIONS.into()))));
        ui.prepare_frame();

        // Pop Out, layout undo and switching views ask about an <unsaved>
        // collection as closing a panel does.
        {
            let log: Rc<RefCell<Vec<shell::views::Views>>> = Default::default();
            let sink = log.clone();
            let real_opener = shell.window_opener();
            shell.set_window_opener(Rc::new(move |views| sink.borrow_mut().push(views)));
            let reset = |ui: &mut zgx::widgets::Ui| {
                shell.focus(3);
                shell.change(|layout| layout.set_panel(3, Some(Panel::Collection(COLLECTIONS.into()))));
                ui.prepare_frame();
            };
            let start_history = shell.state.with_untracked(|s| s.history.clone());
            let new_unsaved = |ui: &mut zgx::widgets::Ui| {
                press(ui, Key::Character("p".into()), primary);
                click_id(ui, "set-panel-new-collection");
                assert!(unsaved_in(3), "New collection binds slot 3 to an <unsaved> one");
            };
            // Pop Out: Cancel keeps everything; Discard pops nothing out; Save pops the saved list out.
            new_unsaved(ui);
            shell.pop_out();
            ui.prepare_frame();
            assert!(view.find("unsaved-dialog").is_some(), "Pop Out on an unsaved collection asks");
            click_id(ui, "unsaved-cancel");
            assert!(unsaved_in(3) && log.borrow().is_empty(), "Cancel opens no window");
            shell.pop_out();
            click_id(ui, "unsaved-discard");
            assert!(log.borrow().is_empty(), "a discarded collection is not popped out");
            reset(ui);
            new_unsaved(ui);
            shell.pop_out();
            ui.prepare_frame();
            ui.dispatch(InputEvent::Text("Smoke popped".into()));
            press(ui, Key::Enter, ordinary);
            ui.prepare_frame();
            assert!(panels.has_collection("smoke-popped"), "Save names the collection");
            assert_eq!(
                log.borrow().first().and_then(|views| views.layout().panel(0).cloned()),
                Some(Panel::Collection("smoke-popped".into())),
                "after Save the window opens on the saved collection"
            );
            assert_eq!(shell.layout().panel(3), Some(&Panel::Collection("smoke-popped".into())), "the source keeps its panel");
            reset(ui);

            // Undo that would remove or replace it asks; Cancel leaves the layout alone.
            new_unsaved(ui);
            shell.undo();
            ui.prepare_frame();
            assert!(view.find("unsaved-dialog").is_some(), "undo that replaces an unsaved collection asks");
            click_id(ui, "unsaved-cancel");
            assert!(unsaved_in(3), "Cancel keeps the collection");
            shell.undo();
            click_id(ui, "unsaved-discard");
            assert!(!unsaved_in(3), "Discard lets the undo go through");
            reset(ui);

            // Resolve blockers and Shepherding are not shipped views: a user makes
            // one the way any view is made (a view, then Set Panel).
            assert!(
                shell.palette_offer().views.iter().all(|name| name != "Resolve blockers" && name != "Shepherding"),
                "no Resolve blockers or Shepherding view is shipped"
            );
            {
                use shell::layout::Panel;
                let before = shell.state.with_untracked(|s| s.views.current_index());
                shell.state.update(|s| {
                    let _ = s.views.create("Smoke blockers", None);
                });
                ui.prepare_frame();
                shell.change(|layout| layout.set_panel(layout.focus(), Some(Panel::Blockers)));
                ui.prepare_frame();
                assert_eq!(shell.layout().panel(shell.layout().focus()), Some(&Panel::Blockers), "a user-made view holds Resolve blockers");
                shell.delete_view();
                ui.prepare_frame();
                assert_eq!(shell.state.with_untracked(|s| s.views.current_index()), before, "the made view is gone again");
            }

            // Switching views asks, with the unsaved collection in the view left.
            let original = shell.state.with_untracked(|s| s.views.current_index());
            new_unsaved(ui);
            shell.state.update(|s| {
                let _ = s.views.create("Smoke copy", Some(original));
            });
            ui.prepare_frame();
            let copy = shell.state.with_untracked(|s| s.views.current_index());
            shell.switch_view(original);
            ui.prepare_frame();
            assert!(view.find("unsaved-dialog").is_some(), "switching views on an unsaved collection asks");
            click_id(ui, "unsaved-cancel");
            assert_eq!(shell.state.with_untracked(|s| s.views.current_index()), copy, "Cancel stays in the view");
            shell.switch_view(original);
            click_id(ui, "unsaved-discard");
            assert_eq!(shell.state.with_untracked(|s| s.views.current_index()), original, "Discard switches");
            shell.switch_view(copy);
            shell.delete_view();
            ui.prepare_frame();
            assert_eq!(shell.state.with_untracked(|s| s.views.current_index()), original, "the copy is gone again");

            // Create from selection opens the new list in another slot, leaving the source as it was.
            shell.focus(0);
            ui.prepare_frame();
            let slots_before = shell.layout().slots().count();
            // An empty slot takes the list; with none, a new slot opens.
            let had_empty = shell.layout().slots().any(|slot| slot != 0 && shell.layout().panel(slot).is_none());
            assert_eq!(panels.smoke_mark(0, 2), 2, "two items to mark");
            press(ui, Key::Character("p".into()), primary);
            click_id(ui, "set-panel-create-from-selection");
            ui.prepare_frame();
            let layout = shell.layout();
            assert_eq!(layout.slots().count(), slots_before + usize::from(!had_empty), "a new slot opens for the list unless one is empty");
            assert_eq!(layout.panel(0), Some(&Panel::Collection(COLLECTIONS.into())), "the source panel is as it was");
            assert!(unsaved_in(layout.focus()) && layout.focus() != 0, "the list is in the new slot, which has focus");
            let list_slot = layout.focus();
            // Two undo steps (the list, then the slot): the first asks about the list.
            shell.undo();
            ui.prepare_frame();
            assert!(view.find("unsaved-dialog").is_some(), "undoing the list asks");
            click_id(ui, "unsaved-discard");
            shell.undo();
            ui.prepare_frame();
            assert!(had_empty || !shell.layout().slots().any(|slot| slot == list_slot), "the new slot is gone again");
            assert_eq!(shell.layout().slots().count(), slots_before);

            // A slot whose collection was deleted offers Open collection and New collection.
            shell.focus(3);
            shell.change(|layout| layout.set_panel(3, Some(Panel::Collection("deleted-elsewhere".into()))));
            ui.prepare_frame();
            assert!(view.find("s3-collection-empty").is_some(), "a deleted collection's slot says so");
            assert!(view.find("s3-collection-empty-open").is_some(), "and offers Open collection");
            assert!(view.find("s3-collection-empty-action").is_some(), "and New collection");
            click_id(ui, "s3-collection-empty-open");
            assert!(view.find("open-collection-0").is_some(), "Open collection lists the saved collections");
            click_id(ui, "open-collection-0");
            assert!(
                matches!(shell.layout().panel(3), Some(Panel::Collection(id)) if id != "deleted-elsewhere"),
                "picking one shows it in that slot"
            );

            if let Some(real) = real_opener {
                shell.set_window_opener(real);
            }
            shell.state.update(|s| s.history = start_history);
            reset(ui);
        }

        // The palette has New collection and Open collection.
        press(ui, Key::Character("k".into()), primary);
        ui.dispatch(InputEvent::Text("new collection".into()));
        let palette = app.current().unwrap();
        assert_eq!(
            palette.rows()[palette.active().unwrap()].effect,
            Effect::Run { command: "new-collection", targets: Vec::new() }
        );
        press(ui, Key::Enter, ordinary);
        ui.prepare_frame();
        assert!(shell.layout().slots().any(|slot| unsaved_in(slot)), "the palette's New collection binds the focused slot");
        let slot = shell.layout().slots().find(|slot| unsaved_in(*slot)).unwrap();
        panels.discard_unsaved(slot);
        shell.change(|layout| layout.set_panel(slot, Some(Panel::Collection(COLLECTIONS.into()))));
        ui.prepare_frame();
        press(ui, Key::Character("k".into()), primary);
        ui.dispatch(InputEvent::Text("open collection".into()));
        let palette = app.current().unwrap();
        assert_eq!(
            palette.rows()[palette.active().unwrap()].effect,
            Effect::Run { command: "open-collection", targets: Vec::new() }
        );
        press(ui, Key::Enter, ordinary);
        ui.prepare_frame();
        assert!(view.find("open-collection-0").is_some(), "the palette's Open collection lists the saved collections");
        press(ui, Key::Escape, ordinary);
        ui.prepare_frame();
        assert!(view.find("open-collection-0").is_none());
        // Searching a saved collection's name opens it in the focused slot.
        press(ui, Key::Character("k".into()), primary);
        ui.dispatch(InputEvent::Text("smoke packet".into()));
        let palette = app.current().unwrap();
        assert_eq!(palette.rows()[palette.active().unwrap()].effect, Effect::Open("smoke-packet".into()));
        press(ui, Key::Escape, ordinary);
        press(ui, Key::Escape, ordinary);
        ui.prepare_frame();
        shell.focus(0);
        ui.prepare_frame();
    }

    // Settings › Appearance opens with Cmd+, and closes with Escape.
    assert!(view.find("theme-light").is_none());
    press(ui, Key::Character(",".into()), primary);
    assert!(view.find("theme-light").is_some() && view.find("theme-mono").is_some());
    assert!(view.find("hover-delay").is_some());
    // Choosing a theme restyles views that use zgx tokens (the panels and the chat).
    let raised = |ui: &zgx::widgets::Ui| ui.theme().color(zgx::theme::tok::SURFACE_RAISED);
    let dark = raised(ui);
    let node = view.find("theme-light").unwrap();
    let bounds = ui.scene.borrow().visible_bounds(node).unwrap();
    let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
    let button = zgx::input::PointerButton::Primary;
    ui.dispatch(InputEvent::PointerDown { x, y, button });
    ui.dispatch(InputEvent::PointerUp { x, y, button });
    ui.prepare_frame();
    assert_eq!(&*ui.theme().current(), "tod-light");
    assert_ne!(raised(ui), dark, "the panels' colours follow the theme");
    let node = view.find("theme-dark").unwrap();
    let bounds = ui.scene.borrow().visible_bounds(node).unwrap();
    let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
    ui.dispatch(InputEvent::PointerDown { x, y, button });
    ui.dispatch(InputEvent::PointerUp { x, y, button });
    ui.prepare_frame();
    assert_eq!(raised(ui), dark);
    {
        // Settings › What a panel follows: Change, then the new keys.
        let shell = app.shell.borrow().clone().expect("shell attached");
        // The lifecycle editor is a Settings page, not a panel type.
        shell.show_settings_page(lifecycle_settings::WORKFLOWS);
        ui.prepare_frame();
        assert!(view.find("settings-page-workflows").is_some(), "Workflows is a Settings page");
        shell.show_settings_page(lifecycle_settings::LIFECYCLE);
        ui.prepare_frame();
        assert!(view.find("settings-page-lifecycle").is_some(), "Lifecycle is a Settings page");
        assert!(view.find("slot-lifecycle").is_none() && view.find("slot-workflows").is_none());
        let alt = Modifiers { alt: true, ..primary };
        shell.show_settings_page("Keyboard shortcuts");
        ui.prepare_frame();
        assert!(view.find("follow-key").is_some(), "the follow key is on Keyboard shortcuts");
        shell.start_recording();
        ui.prepare_frame();
        press(ui, Key::Character("l".into()), alt);
        assert!(view.find("follow-key-error").is_some(), "a shortcut the window already uses is refused");
        press(ui, Key::Character("f".into()), alt);
        assert_eq!(shell.state.with_untracked(|s| s.appearance.follow_key.key), 'f');
        shell.start_recording();
        press(ui, Key::Character("p".into()), alt);
        assert_eq!(shell.state.with_untracked(|s| s.appearance.follow_key.key), 'p', "set back to ⌘⌥P");
        // Find a setting (/): each result is the control itself, with its page named.
        shell.show_settings_page("Appearance");
        ui.prepare_frame();
        press(ui, Key::Character("/".into()), ordinary);
        ui.dispatch(InputEvent::Text("hover".into()));
        ui.prepare_frame();
        assert!(view.find("settings-result-0").is_some(), "a search lists the settings it finds");
        assert!(view.find("hover-delay").is_some(), "the Hover delay result is its own field, operable in place");
        assert!(view.find("theme-light").is_none(), "a result is only what matched");
        for _ in 0..5 {
            press(ui, Key::Backspace, ordinary);
        }
        #[cfg(feature = "live")]
        let found_by_name = settings::has_model();
        #[cfg(not(feature = "live"))]
        let found_by_name = false;
        if found_by_name {
            ui.dispatch(InputEvent::Text("provider order".into()));
            ui.prepare_frame();
            assert!(view.find("settings-result-0").is_some(), "a setting of a page that reads the data root is found by name too");
            for _ in 0.."provider order".len() {
                press(ui, Key::Backspace, ordinary);
            }
        }
        ui.dispatch(InputEvent::Text("zzzz".into()));
        ui.prepare_frame();
        assert!(view.find("settings-no-results").is_some(), "no match says so");
        for _ in 0..4 {
            press(ui, Key::Backspace, ordinary);
        }
        for _ in 0..5 {
            press(ui, Key::Backspace, ordinary);
        }
        ui.prepare_frame();
        assert!(view.find("theme-light").is_some(), "an empty search shows the page again");
        #[cfg(feature = "live")]
        if settings::has_model() {
            let shell = app.shell.borrow().clone().expect("shell attached");
            settings_controls_check(ui, app, view);
            settings::smoke_index(&shell);
            // Palette jumps: a section is a result; choosing it opens Settings on its page,
            // scrolled to it, with its first control focused.
            shell.set_settings(false);
            ui.prepare_frame();
            let jump = |ui: &mut zgx::widgets::Ui, words: &str, page: &str, section: &str| {
                press(ui, Key::Character("k".into()), primary);
                ui.dispatch(InputEvent::Text(words.into()));
                ui.prepare_frame();
                let palette = app.current().expect("the palette is open");
                let id = format!("settings:{page}#{section}");
                let at = palette
                    .rows()
                    .iter()
                    .position(|row| row.effect == Effect::Open(id.clone()))
                    .unwrap_or_else(|| panic!("{words:?} finds the section {section} of {page}"));
                assert_eq!((palette.rows()[at].kind, palette.rows()[at].detail.as_str()), ("Settings", page));
                app.commit(palette, at);
                for _ in 0..3 {
                    ui.prepare_frame();
                }
            };
            jump(ui, "golden sandboxes", "Cloud sandboxes", "Golden sandboxes");
            assert!(view.find("settings-page-cloud-sandboxes").is_some(), "the page is shown");
            let golden = view.find("golden-refresh").expect("the Refresh button is in its section");
            assert_eq!(ui.input.focused(), Some(golden), "the section's first control has the keyboard");
            // A section of the page already shown: no page change, focus moves to its control.
            jump(ui, "api key", "Cloud sandboxes", "API key");
            assert!(ui.input.focused().is_some() && ui.input.focused() != Some(golden), "focus moved to the API key section");
            // A section of another page, and a page by name.
            jump(ui, "pinned panels", "Keyboard shortcuts", "Pinned panels");
            assert!(view.find("settings-page-keyboard-shortcuts").is_some() && view.find("follow-key").is_some());
            jump(ui, "blockers", "Shepherding", "Blockers");
            assert!(view.find("settings-page-shepherding").is_some(), "Shepherding is shown");
            shell.set_settings(false);
            ui.prepare_frame();
        }
        lifecycle_editor::smoke_check(ui, view, &shell, &app.workflow_editor);
        shell.show_settings_page("Appearance");
        ui.prepare_frame();
    }
    press(ui, Key::Escape, ordinary);
    assert!(view.find("theme-light").is_none(), "Escape closes Settings");

    #[cfg(feature = "live")]
    palette_shortcut_check(ui, app, view, primary);

    // A decision card in the inspector: answered by click or by number key, and reopened.
    app.collections.as_ref().expect("collections").open_item(&smoke_support::id(smoke_support::GRANDCHILD));
    ui.prepare_frame();
    app.collections.as_ref().unwrap().smoke_decision(ui, view, 1);
    app.collections.as_ref().unwrap().smoke_suggestions(ui, view, 1, &smoke_support::id(smoke_support::GRANDCHILD));
    app.collections.as_ref().unwrap().smoke_pull_requests(ui, view, 1);
    app.collections.as_ref().unwrap().smoke_guidance(ui, view, 1);
    app.collections.as_ref().expect("collections").open_item(&smoke_support::id(smoke_support::CHILD_B));
    ui.prepare_frame();
    app.collections.as_ref().unwrap().smoke_generated(ui, view, 1);
    app.collections.as_ref().expect("collections").open_item(&smoke_support::id(smoke_support::PARENT));
    ui.prepare_frame();
    app.collections.as_ref().unwrap().smoke_inspector(ui, view, 1);
    app.collections.as_ref().unwrap().smoke_product(ui, view, 1, &smoke_support::id(smoke_support::CHILD_C), &smoke_support::id(smoke_support::SPEC_1));
    app.collections.as_ref().expect("collections").open_item(&smoke_support::id(smoke_support::GRANDCHILD));
    ui.prepare_frame();
    app.collections.as_ref().unwrap().smoke_design(ui, view, 1, &smoke_support::id(smoke_support::GRANDCHILD));
    app.collections.as_ref().unwrap().smoke_improvement(ui, view, 0, 1);
    {
        // Resolve blockers in the second inspector's slot, then back.
        let shell = app.shell.borrow().clone().expect("shell attached");
        use shell::layout::Panel;
        shell.change(|layout| layout.set_panel(4, Some(Panel::Blockers)));
        ui.prepare_frame();
        app.collections.as_ref().unwrap().smoke_blockers(ui, view, 4);
        app.collections.as_ref().unwrap().smoke_stuck(ui, view, 4);
        shell.change(|layout| layout.set_panel(4, Some(Panel::Shepherd)));
        ui.prepare_frame();
        // The inspector in slot 1 follows the Shepherd while it is checked.
        let follow = shell.layout().follow(1);
        shell.change(|layout| {
            layout.set_follow(1, shell::layout::Follow::Slot(4))
        });
        ui.prepare_frame();
        app.collections.as_ref().unwrap().smoke_shepherd(ui, view, 4, 1);
        shell.change(|layout| {
            layout.set_follow(1, follow)
        });
        shell.change(|layout| layout.set_panel(4, Some(Panel::Inspector)));
        ui.prepare_frame();
        // An inspector following a panel shows that panel's selected item, right
        // after a view switch (here: the slot's panel replaced), never what the
        // slot's previous panel selected.
        {
            let panels = app.collections.as_ref().unwrap();
            let before = shell.layout();
            let (kept_panel, kept_follow) = (before.panel(3).cloned(), before.follow(4));
            let shown = || panels.shown(&shell.layout(), 4);
            shell.change(|layout| {
                layout.set_follow(4, shell::layout::Follow::Slot(3));
                true
            });
            let spec = smoke_support::id(smoke_support::SPEC_1);
            panels.open_item(&spec);
            ui.prepare_frame();
            shell.focus(3);
            panels.open_item(&spec);
            ui.prepare_frame();
            shell.change(|layout| layout.set_panel(3, Some(Panel::Blockers)));
            ui.prepare_frame();
            let cursor = panels.cursor_of(&shell.layout(), 3).expect("the blockers queue's first row is under the cursor");
            assert_eq!(shown().as_deref(), Some(cursor.as_str()), "the inspector shows the queue's first row before anything is selected");
            assert_ne!(shown().as_deref(), Some(spec.as_ref()), "the collection's selection is not the blockers panel's");
            shell.change(|layout| layout.set_panel(3, Some(Panel::Shepherd)));
            ui.prepare_frame();
            assert_ne!(shown().as_deref(), Some(cursor.as_str()), "a view switch does not leave the previous panel's item in the inspector");
            assert_eq!(shown(), panels.cursor_of(&shell.layout(), 3), "it shows what is under the Shepherd's cursor");

            // One click fills an empty slot that did not have focus, with a
            // panel another slot shows too.
            let focused = shell.layout().focus();
            shell.change(|layout| layout.set_panel(3, None));
            shell.focus(0);
            ui.prepare_frame();
            collection::click_id(ui, view, "empty-slot-3-set-panel");
            ui.prepare_frame();
            collection::click_id(ui, view, "set-panel-Conversation");
            ui.prepare_frame();
            assert_eq!(shell.layout().panel(3), Some(&Panel::Conversation), "the empty slot opens Set Panel for itself");
            shell.focus(focused);
            shell.change(|layout| layout.set_panel(3, kept_panel.clone()));
            shell.change(|layout| {
                layout.set_follow(4, kept_follow.clone());
                true
            });
            ui.prepare_frame();
        }
        // The status bar's count opens Resolve blockers; an inspector following
        // that slot, or any panel, shows its first row at once.
        let restore_follow = shell.layout().follow(4);
        for any in [false, true] {
            let focus = shell.layout().focus();
            shell.change(|layout| {
                layout.set_follow(4, if any { shell::layout::Follow::Any } else { shell::layout::Follow::Slot(focus) });
                true
            });
            ui.prepare_frame();
            let count = view.find("status-count-0").expect("the status bar counts what needs you");
            let bounds = ui.scene.borrow().visible_bounds(count).expect("the count is on screen");
            let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
            ui.dispatch(InputEvent::PointerDown { x, y, button: PointerButton::Primary });
            ui.dispatch(InputEvent::PointerUp { x, y, button: PointerButton::Primary });
            ui.prepare_frame();
            let layout = shell.layout();
            assert_eq!(layout.panel(layout.focus()), Some(&Panel::Blockers), "the count opens Resolve blockers");
            assert!(view.find("s4-inspector-empty").is_none(), "the inspector (any: {any}) shows the queue's current row, not the empty prompt");
            assert!(view.find("s4-inspector-gone").is_none());
            if !any {
                shell.undo();
                ui.prepare_frame();
            }
        }
        // The agents count peeks at the running-sessions collection over the
        // slots; the count again closes it; its dock button keeps it in a slot
        // beside the focused one, which keeps what it showed (REQ-STATUS-01/02).
        {
            let counts = app.collections.as_ref().unwrap().status_counts();
            let index = counts.iter().position(|(label, _)| label.ends_with("agents working") || label.ends_with("agent working")).expect("the status bar counts the agents working");
            // One peek at a time: the inspector left floating above gives way to it.
            shell.close_float();
            ui.prepare_frame();
            let focus_before = shell.layout().focus();
            let panel_before = shell.layout().panel(focus_before).cloned();
            let slots_before = shell.layout().without_float();
            let click = |ui: &mut zgx::widgets::Ui, name: &str| {
                let target = view.find(name).unwrap_or_else(|| panic!("{name} is on screen"));
                let bounds = ui.scene.borrow().visible_bounds(target).expect("it is on screen");
                let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
                ui.dispatch(InputEvent::PointerDown { x, y, button: PointerButton::Primary });
                ui.dispatch(InputEvent::PointerUp { x, y, button: PointerButton::Primary });
                ui.prepare_frame();
            };
            let count = format!("status-count-{index}");
            click(ui, &count);
            let layout = shell.layout();
            let peek = layout.float().cloned().expect("the count opens a peek");
            assert_eq!(layout.focus(), peek.slot, "the peek takes focus");
            assert_eq!(layout.root(), slots_before.root(), "no slot changed");
            assert!(slots_before.slots().all(|slot| layout.panel(slot) == slots_before.panel(slot)), "nor what a slot shows");
            // The smoke root has not been given the shipped collection, so the
            // same query opens `<unsaved>`; a root that has it opens it by id.
            match &peek.panel {
                Panel::Collection(id) => assert!(id == collection::RUNNING_SESSIONS || id.starts_with("unsaved-"), "the count opens the running sessions, not {id}"),
                other => panic!("the count opens a collection, not {other:?}"),
            }
            assert!(view.find("peek-collection").is_some(), "the peek is on screen");
            click(ui, &count);
            assert!(shell.layout().float().is_none(), "the count again closes it");
            assert_eq!(shell.layout().focus(), focus_before, "focus goes back");
            click(ui, &count);
            assert!(shell.layout().float().is_some(), "and opens it again");
            click(ui, "float-dock");
            let layout = shell.layout();
            assert!(layout.float().is_none(), "docking ends the peek");
            let opened = layout.focus();
            assert_ne!(opened, focus_before, "the sessions are docked in another slot");
            assert!(layout.slots().any(|slot| slot == opened), "a slot of the tree");
            assert!(matches!(layout.panel(opened), Some(Panel::Collection(_))), "holding the collection");
            assert_eq!(layout.panel(focus_before).cloned(), panel_before, "the slot that had focus is left as it was");
            // Put the window back: drop the `<unsaved>` list, then undo the docking.
            app.collections.as_ref().unwrap().discard_unsaved(opened);
            for _ in 0..3 {
                if shell.layout().panel(opened).is_none() && shell.layout().focus() == focus_before {
                    break;
                }
                shell.undo();
                ui.prepare_frame();
            }
            assert_eq!(shell.layout().focus(), focus_before);
        }
        shell.undo();
        ui.prepare_frame();
        shell.change(|layout| {
            layout.set_follow(4, restore_follow.clone());
            true
        });
        ui.prepare_frame();
        // Notifications: the status bar counts the two notices (the daemon's;
        // here an in-memory double of the store) and lists them; a row opens its
        // task and marks it read; Mark all read clears the count.
        {
            let panels = app.collections.as_ref().unwrap();
            assert_eq!(panels.notice_unread(), 2, "both notices are unread");
            let (lines, problem) = panels.notice_lines();
            assert_eq!(lines.len(), 2);
            assert!(problem.is_empty(), "{problem}");
            let decision = lines.iter().position(|l| l.node.is_some()).expect("the decision notice names its task");
            let click = |ui: &mut zgx::widgets::Ui, name: &str| {
                let target = view.find(name).unwrap_or_else(|| panic!("{name} is on screen"));
                let bounds = ui.scene.borrow().visible_bounds(target).unwrap_or_else(|| panic!("{name} is on screen, not cut off"));
                let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
                ui.dispatch(InputEvent::PointerDown { x, y, button: PointerButton::Primary });
                ui.dispatch(InputEvent::PointerUp { x, y, button: PointerButton::Primary });
                ui.prepare_frame();
            };
            click(ui, "status-notices");
            assert!(view.find("notices-list").is_some(), "the link opens the list");
            assert!(view.find("notice-0").is_some() && view.find("notice-1").is_some(), "both are listed");
            click(ui, &format!("notice-{decision}"));
            assert!(view.find("notices-list").is_none(), "opening a notice closes the list");
            assert_eq!(panels.notice_unread(), 1, "reading one lowers the count");
            let opened = shell.layout();
            assert_eq!(
                opened.float().and_then(|float| float.item.clone()).as_deref(),
                Some(smoke_support::id(smoke_support::GRANDCHILD).as_ref()),
                "the notice opened its task in an inspector"
            );
            click(ui, "status-notices");
            click(ui, "notices-read-all");
            assert_eq!(panels.notice_unread(), 0, "Mark all read clears the count");
            shell.close_menu();
            // The runner's actions, from the notice's inspector: the menu, a
            // location, and a confirmation that Enter alone does not accept.
            app.open(None, false);
            let palette = app.current().expect("the palette opens");
            assert!(
                palette.rows().iter().any(|row| row.title.starts_with("Migrate to ")),
                "the palette offers the current task's runner commands: {:?}",
                palette.rows().iter().map(|row| row.title.clone()).collect::<Vec<_>>()
            );
            app.open.set(false);
            let acts = || smoke_support::RUNNER_ACTS.with(|acts| acts.borrow().clone());
            let mods = zgx::input::Modifiers::default();
            let slot = shell.layout().float().map(|float| float.slot).expect("the inspector still floats");
            ui.prepare_frame();
            click(ui, &format!("s{slot}-runner-default"));
            assert_eq!(acts().len(), 1, "the split button resumes at once");
            click(ui, &format!("s{slot}-runner-more"));
            assert!(view.find("runner-popup").is_some() && view.find("runner-check-now").is_some(), "the arrow opens the menu");
            click(ui, "runner-migrate");
            click(ui, "runner-location-0");
            assert!(view.find("runner-refused").is_some(), "where it already is, is refused with why");
            assert!(shell.key(&Key::Escape, mods));
            ui.prepare_frame();
            assert!(view.find("runner-popup").is_none(), "Escape closes it");
            click(ui, &format!("s{slot}-runner-more"));
            click(ui, "runner-migrate");
            click(ui, "runner-location-1");
            assert!(view.find("runner-impact-0").is_some(), "a migration shows its impact first");
            assert!(shell.key(&Key::Enter, mods));
            ui.prepare_frame();
            assert!(view.find("runner-popup").is_none() && acts().len() == 1, "Enter is on Cancel");
            click(ui, &format!("s{slot}-runner-more"));
            click(ui, "runner-migrate");
            click(ui, "runner-location-1");
            click(ui, "runner-apply");
            assert!(acts()[1].contains("there"), "{:?}", acts());
            click(ui, &format!("s{slot}-runner-defer"));
            click(ui, "runner-defer-0");
            assert!(acts()[2].starts_with("Defer("), "{:?}", acts());
            shell.close_float();
            // Incidents: the status bar counts both (in memory here), the panel
            // names the parked tasks, and a parked task's inspector its incident.
            assert_eq!(panels.status_counts().last().map(|(words, _)| words.as_str()), Some("2 incidents"));
            click(ui, &format!("status-count-{}", panels.status_counts().len() - 1));
            let slot = shell.layout().float().map(|float| float.slot).expect("the count opens the incidents");
            let card = |n: u128, part: &str| format!("s{slot}-incident-{}-{part}", uuid::Uuid::from_u128(n));
            assert!(view.find(&card(1, "next")).is_some() && view.find(&card(1, "error")).is_some(), "when it is tried next, and why it failed");
            let parked = smoke_support::id(smoke_support::GRANDCHILD);
            click(ui, &card(2, "dismiss"));
            assert!(view.find(&card(2, "dismiss-error")).is_some(), "a refused Dismiss says why");
            assert!(view.find(&card(2, "card")).is_some(), "and leaves it there");
            click(ui, &card(1, &format!("task-{parked}")));
            let float = shell.layout().float().cloned().expect("a parked task opens");
            assert_eq!(float.item.as_deref(), Some(parked.as_ref()), "in an inspector");
            let line = format!("s{}-incident-line", float.slot);
            assert!(view.find(&line).is_some(), "its inspector names the incident");
            shell.close_float();
            click(ui, &format!("status-count-{}", panels.status_counts().len() - 1));
            let slot = shell.layout().float().map(|float| float.slot).expect("the count opens the incidents again");
            let first = format!("s{slot}-incident-{}", uuid::Uuid::from_u128(1));
            click(ui, &format!("{first}-dismiss"));
            assert!(view.find(&format!("{first}-card")).is_none(), "a dismissed incident leaves the list");
            assert_eq!(panels.status_counts().last().map(|(words, _)| words.as_str()), Some("1 incident"), "and the count");
            shell.close_float();
            ui.prepare_frame();
        }
        // The Views menu by keys: New View… names a copy, Escape cancels, and
        // the view stays as it was.
        let views_before = shell.state.with_untracked(|s| s.views.len());
        shell.open_menu(shell::view::Menu::Views);
        ui.prepare_frame();
        assert!(view.find("new-view").is_some(), "the Views menu lists New View…");
        let mods = zgx::input::Modifiers::default();
        for _ in 0..views_before {
            shell.key(&Key::ArrowDown, mods);
        }
        assert!(shell.key(&Key::Enter, mods), "Enter picks the highlighted entry");
        ui.prepare_frame();
        assert!(view.find("view-name").is_some(), "New View… asks for a name");
        // ⌘Z in a text box takes back the typing there, never a window step.
        let name = view.find("view-name").unwrap();
        ui.input.focus(&ui.scene, Some(name));
        let text = |ui: &zgx::widgets::Ui| ui.editor(name).unwrap().value().get();
        let (was, layout) = (text(ui), shell.layout());
        ui.dispatch(InputEvent::Text("Typed".into()));
        ui.prepare_frame();
        assert_ne!(text(ui), was);
        press(ui, Key::Character("z".into()), primary);
        assert_eq!(text(ui), was, "the text box undid its own edit");
        assert_eq!(shell.layout(), layout, "and the window undid nothing");
        assert!(shell.key(&Key::Escape, mods), "Escape cancels naming");
        ui.prepare_frame();
        assert!(view.find("view-name").is_none());
        assert_eq!(shell.state.with_untracked(|s| s.views.len()), views_before, "a cancelled name makes no view");
        // Resize Slot…: only edges with a divider, and Enter moves it.
        let before = shell.layout();
        shell.open_menu(shell::view::Menu::Resize);
        ui.prepare_frame();
        use shell::layout::Dir;
        for (dir, side) in [(Dir::Left, "left"), (Dir::Right, "right"), (Dir::Up, "top"), (Dir::Down, "bottom")] {
            let offered = view.find(&format!("resize-grow-{side}")).is_some();
            assert_eq!(offered, before.has_edge(dir), "only an edge with a divider is offered ({side})");
        }
        assert!(shell.key(&Key::Enter, mods));
        ui.prepare_frame();
        assert_ne!(shell.layout(), before, "Grow moved the divider");
        shell.undo();
        ui.prepare_frame();
        assert_eq!(shell.layout(), before);
    }
    layout_smoke_test(ui, app, view, primary);
    let conversation = app.reveal_chat().expect("a shell");
    ui.prepare_frame();
    conversation_header_smoke_test(ui, view, &conversation);
    follow_smoke_test(ui, app, view, primary);
    app.collections.as_ref().unwrap().smoke_reload(ui, view, &smoke_support::id(smoke_support::CHILD_A), 1);

    // The lifecycle panel follows its node's data, and only its node's.
    #[cfg(feature = "live")]
    {
        let data = |node: &str, title: &str| lifecycle::Data {
            node: Some(node.into()),
            title: title.into(),
            ..Default::default()
        };
        app.lifecycle.open(data("node-a", "Before"));
        app.lifecycle.refresh(data("node-a", "After"));
        assert_eq!(app.lifecycle.data.with(|d| d.title.clone()), "After", "the open node shows its new state");
        app.lifecycle.refresh(data("node-b", "Other"));
        assert_eq!(app.lifecycle.data.with(|d| d.title.clone()), "After", "another node's data is not shown");
        app.lifecycle.busy.set(true);
        app.lifecycle.refresh(data("node-a", "While busy"));
        assert_eq!(app.lifecycle.data.with(|d| d.title.clone()), "After", "nothing changes during a save");
        app.lifecycle.busy.set(false);
        // A save that ends does not load its page again, which would drop the form.
        let shell = app.shell.borrow().clone().expect("shell attached");
        shell.open_settings_page(lifecycle_settings::LIFECYCLE);
        ui.prepare_frame();
        app.lifecycle.open(data("node-a", "Being edited"));
        app.lifecycle.busy.set(true);
        ui.prepare_frame();
        app.lifecycle.busy.set(false);
        ui.prepare_frame();
        assert_eq!(app.lifecycle.data.with(|d| d.title.clone()), "Being edited", "the page is loaded once");
        shell.set_settings(false);
        app.lifecycle.open(lifecycle::Data::default());
    }
}

#[cfg(all(test, feature = "live"))]
mod use_count_tests {
    use super::*;

    #[test]
    fn only_what_this_window_counted_beyond_what_it_wrote_is_added() {
        let mut written = BTreeMap::from([("pin".to_string(), 3u32)]);
        let mut frequency = written.clone();
        assert!(unwritten_uses(&mut written, &frequency).is_empty(), "the counts taken in at the start are not added again");
        frequency.insert("pin".into(), 5);
        frequency.insert("pause".into(), 1);
        let mut new = unwritten_uses(&mut written, &frequency);
        new.sort();
        assert_eq!(new, [("pause".to_string(), 1), ("pin".to_string(), 2)]);
        assert!(unwritten_uses(&mut written, &frequency).is_empty(), "each use is added once");
    }
}
