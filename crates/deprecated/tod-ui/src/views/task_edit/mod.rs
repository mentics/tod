use tod_store::outline::{DisplayTitle, TitleParts};
use crate::interview::{TodPaths, TodSettings};
use crate::ui::actionable::chrome_control_with_shortcut;
use crate::ui::key_context;
use crate::ui::pane_nav::{PaneFocusLeft, bind_pane_nav};
use crate::ui::scroll_reveal::ScrollReveal;
use crate::ui::selectable_text::{selectable_markdown, selectable_text};
use crate::ui::toast::{confirm_toast, error_toast};
use crate::views::linear_import::parse_ticket_reference;
use crate::views::linear_import::{apply_linear_fields_to_node, tags_with_linear};
use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyBinding, MouseButton, ParentElement, Render, ScrollHandle,
    StatefulInteractiveElement, Styled, Subscription, Window, actions, deferred, div, px,
};
use gpui_base::input::{InputBaseState, InputModeKind};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{
    AnyInputState, Input, InputEvent, InputState, Textarea, TextareaState,
};
use gpui_component::scroll::Scrollbar;
use gpui_component::combobox::{Combobox, ComboboxEvent, ComboboxState};
use gpui_component::select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState};
use gpui_component::tag::Tag;
use gpui_component::{ActiveTheme, Disableable, Selectable, Sizable, StyledExt, WindowExt, h_flex, v_flex};
use std::collections::HashSet;
use std::sync::Arc;
use tod_core::generator::ConfigFieldType;
use tod_integration::linear_query::{self, Completion, SuggestionKind};
use tod_integration::linear_sort;
use tod_store::fleet::provision::locations_affected_by;
use tod_store::fleet::{
    AffectedLocation, FilesDirectory, FilesPlace, FleetMutation, FleetStore, NodeAgent,
    NoteItem, ResolvedAgent, ResolvedFiles, rename_branch_for_node, terminal::open_shell_for_node,
    validate_interview_workspace,
};
use tod_store::outline::types::EXTRA_CONTENT_METADATA;
use tod_store::outline::{Capability, EXTRA_CONTENT_DETAILS, NodeSummary, OutlineMutation};
use tod_store::{
    AgentLaunchOptions, AgentPlatform, AgentRole, efforts_for, models_for, parse_platform,
    platform_storage,
};


const TASK_EDIT_CONTEXT: &str = "TaskEdit";
const TITLE_MAX_LEN: usize = 120;
const MAX_TAGS: usize = 10;
const DETAILS_ROWS: f32 = 6.;
/// Max visible height of the notes list, in equivalent text lines, before it scrolls.
const NOTES_MAX_LINES: f32 = 16.;
const PLATFORM_ORDER: [AgentPlatform; 4] = [AgentPlatform::Claude, AgentPlatform::Cursor, AgentPlatform::OpenAi, AgentPlatform::Google];

/// Next value when cycling an optional catalog field: unset → first → … → last → unset.
fn cycle_option(current: Option<&str>, options: &[&str]) -> Option<String> {
    match current.and_then(|c| options.iter().position(|o| *o == c)) {
        None => options.first().map(|o| o.to_string()),
        Some(i) => options.get(i + 1).map(|o| o.to_string()),
    }
}

fn input_text<M: InputModeKind>(input: &Entity<InputBaseState<M>>, cx: &App) -> String {
    input.read(cx).text().to_string()
}

fn any_input_text(input: &AnyInputState, cx: &App) -> String {
    match input {
        AnyInputState::Input(state) => input_text(state, cx),
        AnyInputState::Textarea(state) => input_text(state, cx),
        _ => String::new(),
    }
}

fn field_anchor_id(field: TaskEditField) -> &'static str {
    match field {
        TaskEditField::Title => "task-edit-field-title",
        TaskEditField::LinearLink => "task-edit-field-linear-link",
        TaskEditField::GithubPr => "task-edit-field-github-pr",
        TaskEditField::Tags => "task-edit-field-tags",
        TaskEditField::Branch => "task-edit-field-branch",
        TaskEditField::Details => "task-edit-field-details",
        TaskEditField::Obligations => "task-edit-field-obligations",
        TaskEditField::AgentPlatform => "task-edit-field-agent-platform",
        TaskEditField::AgentModel => "task-edit-field-agent-model",
        TaskEditField::AgentEffort => "task-edit-field-agent-effort",
        TaskEditField::WorktreeAction => "task-edit-field-worktree-action",
        TaskEditField::LaunchShell => "task-edit-field-launch-shell",
        TaskEditField::Location => "task-edit-field-location",
        TaskEditField::LocationChoice(_) => "task-edit-field-location-choice",
        TaskEditField::ManageLocations => "task-edit-field-manage-locations",
        TaskEditField::Capability(Capability::Agent) => "task-edit-field-cap-agent",
        TaskEditField::Capability(Capability::Files) => "task-edit-field-cap-files",
        TaskEditField::Capability(Capability::Ticket) => "task-edit-field-cap-ticket",
        TaskEditField::Capability(Capability::Spec) => "task-edit-field-cap-spec",
        TaskEditField::Capability(Capability::Lifecycle) => "task-edit-field-cap-lifecycle",
        TaskEditField::Capability(Capability::Generator) => "task-edit-field-cap-generator",
        TaskEditField::Capability(Capability::Tags) => "task-edit-field-cap-tags",
        TaskEditField::Capability(Capability::Environment) => "task-edit-field-cap-environment",
        TaskEditField::Capability(Capability::LifecycleConfig) => "task-edit-field-cap-lifecycle-config",
        TaskEditField::Capability(Capability::Groups) => "task-edit-field-cap-groups",
        TaskEditField::CapabilityPicker => "task-edit-field-cap-picker",
        TaskEditField::CapabilityRemove(_) => "task-edit-field-cap-remove",
        TaskEditField::GeneratorSource => "task-edit-field-gen-source",
        TaskEditField::GeneratorField(_) => "task-edit-field-gen-field",
        TaskEditField::LinearQuery => "task-edit-field-linear-query",
        TaskEditField::LinearSort => "task-edit-field-linear-sort",
        TaskEditField::GeneratorRefresh => "task-edit-field-gen-refresh",
        TaskEditField::GeneratorAcceptDestination => "task-edit-field-gen-accept-dest",
        TaskEditField::GeneratorAcceptCapability(_) => "task-edit-field-gen-accept-cap",
    }
}

actions!(
    task_edit,
    [
        TaskEditClose,
        TaskEditFieldUp,
        TaskEditFieldDown,
        TaskEditTabForward,
        TaskEditTabBack,
        TaskEditActivate,
        TaskEditEscape,
        LinearQueryNext,
        LinearQueryPrev,
        LinearQueryAccept,
        LinearQueryTab,
        LinearQueryEscape,
        LinearQueryOpen,
    ]
);

/// One capability in the "add a capability" picker. Matches fuzzily, so
/// typing "lfc" finds "Lifecycle config".
#[derive(Clone)]
struct CapabilityChoice(Capability);

impl SelectItem for CapabilityChoice {
    type Value = Capability;

    fn title(&self) -> gpui::SharedString {
        self.0.label().into()
    }

    fn value(&self) -> &Self::Value {
        &self.0
    }

    fn matches(&self, query: &str) -> bool {
        tod_core::fuzzy::fuzzy_matches(query, self.0.label())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskEditField {
    Title,
    LinearLink,
    GithubPr,
    Tags,
    Branch,
    Details,
    Obligations,
    /// Agent capability selects — Enter / click cycles through the catalog.
    AgentPlatform,
    AgentModel,
    AgentEffort,
    /// Files: "Remove" this node's worktree or sandbox (confirmed first).
    WorktreeAction,
    /// Files capability: open a shell/terminal at the resolved directory.
    LaunchShell,
    /// Files capability: the location this node uses (Enter opens the list).
    Location,
    /// One listed location, by index; Enter chooses it.
    LocationChoice(usize),
    /// Files capability: open the Locations dialog.
    ManageLocations,
    /// Generator capability: pick the data source (only until one is saved).
    GeneratorSource,
    /// One field of the generator's configuration form, by index into
    /// `generator_fields`. Text kinds edit like any other input; Boolean and
    /// Select kinds cycle on Enter / click instead.
    GeneratorField(usize),
    /// The Linear filter query editor.
    LinearQuery,
    /// The Linear sort editor, under the filter query.
    LinearSort,
    /// Generator "Refresh now" button.
    GeneratorRefresh,
    /// Quick-accept destination node slug.
    GeneratorAcceptDestination,
    /// One quick-accept capability chip; Enter / click toggles it.
    GeneratorAcceptCapability(Capability),
    /// The picker that adds a capability; Enter / click focuses it.
    CapabilityPicker,
    /// An enabled capability's header; Enter / click expands or collapses it.
    Capability(Capability),
    /// Removes an enabled capability.
    CapabilityRemove(Capability),
}

impl TaskEditField {
    /// Whether entering this stop puts the view into text-edit mode. Generator
    /// fields only ever set `editing` for their text kinds, so reporting the
    /// whole variant as text is accurate for every state it is consulted in.
    fn is_text(self) -> bool {
        !matches!(
            self,
            Self::Obligations
                | Self::AgentPlatform
                | Self::AgentModel
                | Self::AgentEffort
                | Self::WorktreeAction
                | Self::LaunchShell
                | Self::Location
                | Self::LocationChoice(_)
                | Self::ManageLocations
                | Self::GeneratorSource
                | Self::GeneratorRefresh
                | Self::GeneratorAcceptCapability(_)
                | Self::CapabilityPicker
                | Self::Capability(_)
                | Self::CapabilityRemove(_)
        )
    }
}

#[derive(Debug, Clone)]
pub enum TaskEditEvent {
    Close,
    /// Left / Ctrl+Left — move keyboard focus back to the task tree, leaving the panel open.
    FocusTaskList,
    Changed,
    OpenObligations,
    /// A generator refresh stopped before fetching anything because the
    /// Linear API key is not stored. The panel has no prompt of its own; the
    /// shell routes this to the task list, which collects the key and
    /// resumes the refresh.
    LinearCredentialsRequired,
}

/// One row of the generator configuration form, built from the selected data
/// source's [`tod_core::generator::ConfigSchema`]. The user fills these in
/// rather than writing the config JSON by hand; the JSON is assembled from
/// them on save.
struct GeneratorConfigField {
    schema: tod_core::generator::ConfigField,
    /// Backing state for the `Text` / `TextArea` kinds; `None` for the rest.
    input: Option<AnyInputState>,
    /// Current value of a `Boolean` field.
    toggle: bool,
    /// Current value of a `Select` field.
    choice: Option<String>,
}

impl GeneratorConfigField {
    /// Whether this is the placeholder the Linear filter form renders under.
    fn is_linear_filters(&self) -> bool {
        matches!(
            &self.schema.field_type,
            ConfigFieldType::Custom { type_hint, .. } if type_hint == LINEAR_FILTER_FIELDS_HINT
        )
    }

    /// Whether this is the placeholder the Linear sort editor renders under.
    fn is_linear_sort(&self) -> bool {
        matches!(
            &self.schema.field_type,
            ConfigFieldType::Custom { type_hint, .. } if type_hint == LINEAR_SORT_FIELDS_HINT
        )
    }

    /// Trimmed contents of a `Text` / `TextArea` field; empty for the kinds
    /// that have no input.
    fn text_value(&self, cx: &App) -> String {
        self.input
            .as_ref()
            .map(|input| any_input_text(input, cx).trim().to_string())
            .unwrap_or_default()
    }

    /// Returns the string representation of the field's value for any field type.
    fn value_as_string(&self, cx: &App) -> Option<String> {
        match &self.schema.field_type {
            tod_core::generator::ConfigFieldType::Text
            | tod_core::generator::ConfigFieldType::TextArea => {
                let text = self.text_value(cx);
                if text.is_empty() { None } else { Some(text) }
            }
            tod_core::generator::ConfigFieldType::Boolean => Some(self.toggle.to_string()),
            tod_core::generator::ConfigFieldType::Select { .. } => self.choice.clone(),
            tod_core::generator::ConfigFieldType::Custom { .. } => {
                // Custom fields are handled by their own widgets; treat as empty here
                None
            }
        }
    }

    /// Checks if the field has a non-empty value.
    fn is_empty(&self, cx: &App) -> bool {
        match &self.schema.field_type {
            tod_core::generator::ConfigFieldType::Text
            | tod_core::generator::ConfigFieldType::TextArea => self.text_value(cx).is_empty(),
            tod_core::generator::ConfigFieldType::Boolean => false, // Boolean always has a value
            tod_core::generator::ConfigFieldType::Select { .. } => self.choice.is_none(),
            tod_core::generator::ConfigFieldType::Custom { .. } => true,
        }
    }
}

struct PendingLinearApply {
    generation: u64,
    node_id: uuid::Uuid,
    ticket: String,
    issue: Result<tod_store::linear::LinearIssue, String>,
    tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
enum LinearPresetAction {
    /// Save the form's filters under a new name.
    SaveAs,
    Rename,
}

/// Key context wrapping the query editor, so its dropdown keys win over
/// the input's own while it has focus.
/// Which text editor with a completion dropdown: the Linear filter query, or
/// the sort beneath it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueryKind {
    Filter,
    Sort,
}

impl QueryKind {
    fn field(self) -> TaskEditField {
        match self {
            Self::Filter => TaskEditField::LinearQuery,
            Self::Sort => TaskEditField::LinearSort,
        }
    }

    fn container_id(self) -> &'static str {
        match self {
            Self::Filter => "task-edit-linear-query",
            Self::Sort => "task-edit-linear-sort",
        }
    }

    fn dropdown_id(self) -> &'static str {
        match self {
            Self::Filter => "task-edit-linear-query-dropdown",
            Self::Sort => "task-edit-linear-sort-dropdown",
        }
    }

    fn suggestion_id(self) -> &'static str {
        match self {
            Self::Filter => "task-edit-linear-query-suggestion",
            Self::Sort => "task-edit-linear-sort-suggestion",
        }
    }

    fn status_id(self) -> &'static str {
        match self {
            Self::Filter => "task-edit-linear-query-status",
            Self::Sort => "task-edit-linear-sort-status",
        }
    }
}

/// One text field that grows as it wraps, with the suggestions at its cursor.
struct QueryEditor {
    input: Entity<TextareaState>,
    /// Text to put in `input` once a window is at hand.
    pending: Option<String>,
    /// The suggestions at the cursor, and the text and cursor they were
    /// computed for.
    completion: Completion,
    completed_at: (String, usize),
    /// The highlighted suggestion; `None` until the user moves to one, when
    /// the completion does not preselect.
    highlight: Option<usize>,
    /// Escape hid the dropdown; editing the text, Down, or Ctrl+Space
    /// brings it back.
    dismissed: bool,
    scroll: ScrollHandle,
    _subscriptions: [Subscription; 2],
}

impl QueryEditor {
    fn new(
        kind: QueryKind,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<TaskEditView>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, LINEAR_QUERY_MAX_ROWS)
                .placeholder(placeholder)
        });
        let _subscriptions = [
            cx.subscribe(&input, move |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.editor_mut(kind).dismissed = false;
                }
                this.refresh_query_completion(kind, cx);
            }),
            // Moving the cursor changes what may be typed there.
            cx.observe(&input, move |this, _, cx| {
                this.refresh_query_completion(kind, cx);
            }),
        ];
        Self {
            input,
            pending: None,
            completion: Completion::default(),
            completed_at: (String::new(), usize::MAX),
            highlight: None,
            dismissed: false,
            scroll: ScrollHandle::new(),
            _subscriptions,
        }
    }

    /// The text as typed (or as loaded, until render puts it in the input).
    fn text(&self, cx: &App) -> String {
        self.pending
            .clone()
            .unwrap_or_else(|| input_text(&self.input, cx))
    }
}

const LINEAR_QUERY_CONTEXT: &str = "LinearQuery";
/// The query field grows with its text up to this many rows, then scrolls.
const LINEAR_QUERY_MAX_ROWS: usize = 6;

const LINEAR_FILTER_FIELDS_HINT: &str = "linear_filter_fields";
const LINEAR_SORT_FIELDS_HINT: &str = "linear_sort_fields";

pub struct TaskEditView {
    fleet: Arc<FleetStore>,
    paths: TodPaths,
    task_id: Option<String>,
    focus_handle: FocusHandle,
    title_input: Entity<InputState>,
    linear_input: Entity<InputState>,
    github_pr_input: Entity<InputState>,
    branch_input: Entity<InputState>,
    details_input: Entity<TextareaState>,
    tag_draft_input: Entity<InputState>,
    note_edit_input: Entity<TextareaState>,
    tags: Vec<String>,
    capabilities: HashSet<Capability>,
    loaded_title: String,
    loaded_ticket: Option<String>,
    loaded_slug: String,
    loaded_branch: String,
    loaded_lifecycle: String,
    loaded_details: String,
    loaded_summary: Option<NodeSummary>,
    /// The store changed; reload what other writers (agents) may have touched.
    pending_live_refresh: bool,
    env_editor: Option<Entity<crate::views::environment_editor::EnvironmentEditor>>,
    lifecycle_config_editor:
        Option<Entity<crate::views::lifecycle_config_editor::LifecycleConfigEditor>>,
    /// Hosted in another view (the workbench's Settings column): Left and
    /// Ctrl+Left (`PaneFocusLeft`) go to the host instead of emitting
    /// `FocusTaskList`.
    embedded: bool,
    notes: Vec<NoteItem>,
    details_collapsed: bool,
    notes_collapsed: bool,
    editing_note_id: Option<uuid::Uuid>,
    notes_scroll_handle: ScrollHandle,
    obligation_requirements: usize,
    obligation_constraints: usize,
    pending_toast: Option<String>,
    /// A change that would remove worktrees or sandboxes, waiting to be
    /// confirmed (opened from `drain_pending`, which has the window).
    pending_files_change: Option<PendingFilesChange>,
    /// A location picked for a node that has files made: Migrate, confirmed
    /// in `drain_pending` (it needs the window).
    pending_migrate: Option<FilesPlace>,
    pending_title_revert: bool,
    pending_branch_revert: bool,
    pending_clear_tag_draft: bool,
    focus_index: usize,
    editing: Option<TaskEditField>,
    /// Edit mode was entered and its input is focused on the next frame.
    edit_focus_pending: bool,
    /// The branch name a worktree rename in flight is renaming to.
    branch_renaming_to: Option<String>,
    body_scroll_handle: ScrollHandle,
    scroll_anchor: ScrollReveal,
    linear_fetch_generation: u64,
    linear_busy: bool,
    /// Default launch options from settings, read from disk once per task load
    /// rather than on every frame that renders an agent row.
    cached_settings_launch: AgentLaunchOptions,
    pending_linear_ticket: Option<String>,
    pending_linear_apply: Option<PendingLinearApply>,
    generator_fields: Vec<GeneratorConfigField>,
    /// Keys in the stored config that the schema does not describe, kept so a
    /// save through the form never silently drops them.
    generator_extra_config: serde_json::Map<String, serde_json::Value>,
    /// The config as last persisted, in the same shape the form produces, so
    /// "unsaved changes" is an exact comparison.
    generator_saved_config: Option<serde_json::Value>,
    /// The config an autosave is scheduled (or was last attempted) for, and
    /// its debounce task. A failed save is not retried until the form changes.
    generator_autosave_pending: Option<serde_json::Value>,
    _generator_autosave_task: Option<gpui::Task<()>>,
    /// The form as it stood when a data source was first picked. Saving binds
    /// the source for good, so the first autosave waits until the form
    /// differs from this — picking (or cycling through) sources saves nothing.
    generator_blank_config: Option<serde_json::Value>,
    generator_invalid_fields: HashSet<usize>,
    /// Label of the background save/refresh in flight, if any.
    generator_busy: Option<String>,
    generator_data_source_type: Option<String>,
    generator_pending_source_type: Option<String>,
    generator_last_status: Option<String>,
    generator_last_error: Option<String>,
    generator_config_error: Option<String>,
    /// When true, show the generator detail view instead of the edit form.
    generator_show_detail: bool,
    /// Quick-accept destination slug, as typed. Saves itself after a short
    /// pause, like the rest of the quick-accept form.
    generator_accept_destination_input: Entity<InputState>,
    /// The quick-accept destination text as last saved, so "unsaved changes"
    /// compares like with like.
    generator_accept_destination_saved: Option<String>,
    /// Title of the node the destination text names (slug or id), shown
    /// beside the field.
    generator_accept_destination_title: Option<String>,
    /// Nodes (slug, title) matching what is typed, best first, offered
    /// while the text names no node yet.
    generator_accept_destination_suggestions: Vec<(String, String)>,
    _generator_accept_destination_subscription: gpui::Subscription,
    /// The quick-accept form an autosave is scheduled (or was last attempted)
    /// for, and its debounce task.
    generator_accept_autosave_pending: Option<(String, Vec<Capability>)>,
    _generator_accept_autosave_task: Option<gpui::Task<()>>,
    /// Capabilities currently checked in the quick-accept form.
    generator_accept_capabilities: Vec<Capability>,
    /// Capabilities as last persisted.
    generator_accept_capabilities_saved: Vec<Capability>,
    generator_accept_error: Option<String>,
    /// Title of the node the destination's Files would come from, when the
    /// destination (or an ancestor) already has Files: accepted copies then
    /// inherit it and the Files chip does nothing.
    generator_accept_files_inherited_from: Option<String>,
    /// Why the last change to the Groups setting failed.
    groups_error: Option<String>,
    generator_accept_busy: bool,
    /// Linear-specific state for filter configuration UI
    linear_introspection_cache: Option<tod_integration::IntrospectionCache>,
    linear_introspection_age: Option<String>,
    linear_introspection_fetching: bool,
    linear_introspection_error: Option<String>,
    linear_credential_status: Option<Result<(), String>>,
    linear_presets: Vec<tod_integration::FilterPreset>,
    linear_selected_preset: Option<String>,
    linear_preset_name_input: Entity<InputState>,
    linear_preset_action: Option<LinearPresetAction>,
    /// The loaded preset's filters as the form renders them, so "Modified"
    /// compares like with like. Edits never write the preset; only Overwrite.
    linear_preset_baseline: Option<serde_json::Map<String, serde_json::Value>>,
    linear_preset_select: Entity<SelectState<SearchableVec<String>>>,
    /// Lists every capability, checked for the ones this node has; toggling
    /// a row enables or disables it.
    cap_picker: Entity<ComboboxState<SearchableVec<CapabilityChoice>>>,
    /// The checked set `cap_picker` was last given; `None` forces it to be
    /// given again (a change that did not take effect, a menu closing).
    cap_picker_synced: std::cell::RefCell<Option<Vec<Capability>>>,
    /// The checked set after the user's latest toggle, to apply next frame.
    pending_cap_pick: Option<Vec<Capability>>,
    /// Capabilities whose settings are showing; all start collapsed.
    expanded_caps: HashSet<Capability>,
    _cap_picker_subscription: Subscription,
    /// What `linear_preset_select` was last given: its items and selection.
    linear_preset_select_synced: std::cell::RefCell<(Vec<String>, Option<String>)>,
    _linear_preset_select_subscription: Subscription,
    /// The filter query editor: one field that grows as the query wraps.
    filter_editor: QueryEditor,
    /// The sort editor beneath it, which works the same way.
    sort_editor: QueryEditor,
    /// Stored `IssueFilter` keys the query language cannot write. Saved back
    /// untouched, and-ed with the query.
    linear_filter_passthrough: serde_json::Map<String, serde_json::Value>,
    managed_link: Option<tod_store::outline::repos::ManagedNodeLink>,
    managed_source_type: Option<String>,
    /// Linear metadata (priority, state, assignee, workspace_slug) for managed nodes.
    managed_metadata: Option<serde_json::Value>,
    /// This node's own Agent values (unset = follow settings).
    node_agent: NodeAgent,
    resolved_agent: Option<ResolvedAgent>,
    resolved_files: Option<ResolvedFiles>,
    worktree_busy: bool,
    worktree_status: Option<String>,
    shell_busy: bool,
    /// The app's Files locations, for the picker.
    places: Vec<FilesPlace>,
    /// The location picker is showing its list.
    location_open: bool,
    _title_subscription: Subscription,
    _linear_subscription: Subscription,
    _github_subscription: Subscription,
    _branch_subscription: Subscription,
    _details_subscription: Subscription,
    _tag_draft_subscription: Subscription,
    _note_edit_subscription: Subscription,
    _linear_preset_name_subscription: Subscription,
}

impl TaskEditView {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        fleet: Arc<FleetStore>,
        paths: TodPaths,
    ) -> Self {
        let cached_settings_launch = TodSettings::load(&paths)
            .unwrap_or_default()
            .launch_options_for(AgentRole::Default);
        let title_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Enter to edit · Task title"));
        let linear_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Enter to edit · TOD-142 or URL"));
        let github_pr_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Enter to edit · PR URL or owner/repo#42"));
        let branch_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Enter to edit · main"));
        let note_edit_input =
            cx.new(|cx| TextareaState::new(window, cx).rows(2).placeholder("Note…"));
        let details_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(6)
                .placeholder("Enter to edit · Imported ticket description or freeform details…")
        });
        let tag_draft_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Enter to edit · Add tag…"));
        let generator_accept_destination_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Enter to edit · Destination node slug")
        });
        let _generator_accept_destination_subscription =
            cx.subscribe_in(
                &generator_accept_destination_input,
                window,
                |this, _, event, window, cx| match event {
                    InputEvent::Change => this.refresh_accept_destination_hints(cx),
                    // Leaving the field finishes it: the destination is only
                    // saved once the user is done with it (see
                    // `schedule_generator_accept_autosave`), so without this
                    // the field stayed "being edited" and nothing was saved.
                    InputEvent::PressEnter { .. } => this.exit_edit(window, cx),
                    InputEvent::Blur => {
                        if this.editing == Some(TaskEditField::GeneratorAcceptDestination) {
                            this.editing = None;
                            cx.notify();
                        }
                    }
                    _ => {}
                },
            );
        let cap_picker = cx.new(|cx| {
            ComboboxState::new(
                SearchableVec::new(
                    Capability::ALL
                        .into_iter()
                        .map(CapabilityChoice)
                        .collect::<Vec<_>>(),
                ),
                vec![],
                window,
                cx,
            )
            .multiple(true)
            .searchable(true)
        });
        let _cap_picker_subscription = cx.subscribe(
            &cap_picker,
            |this: &mut TaskEditView,
             _,
             event: &ComboboxEvent<SearchableVec<CapabilityChoice>>,
             cx| {
                match event {
                    ComboboxEvent::Change(values) => this.pending_cap_pick = Some(values.clone()),
                    // Whatever did not take effect is checked again on close.
                    ComboboxEvent::Confirm(_) => *this.cap_picker_synced.borrow_mut() = None,
                }
                cx.notify();
            },
        );
        let linear_preset_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Preset name…"));
        let linear_preset_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::<String>::new()), None, window, cx)
                .searchable(true)
        });
        let _linear_preset_select_subscription = cx.subscribe(
            &linear_preset_select,
            |this: &mut TaskEditView, _, event: &SelectEvent<SearchableVec<String>>, cx| {
                if let SelectEvent::Confirm(Some(name)) = event {
                    this.load_linear_preset(name.clone(), cx);
                }
            },
        );
        let filter_editor = QueryEditor::new(
            QueryKind::Filter,
            "Enter to edit · e.g. team IS ANY OF (TOD) AND assignee IS EMPTY",
            window,
            cx,
        );
        let sort_editor = QueryEditor::new(
            QueryKind::Sort,
            "Enter to edit · e.g. priority, updatedAt desc, ticket",
            window,
            cx,
        );
        let body_scroll_handle = ScrollHandle::new();

        let poll_entity = cx.weak_entity();
        let fleet_for_poll = fleet.clone();
        cx.spawn(async move |_, cx| {
            let mut fleet_rx = fleet_for_poll.subscribe_changes();
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
                let mut changed = false;
                while fleet_rx.try_recv().is_ok() {
                    changed = true;
                }
                if changed {
                    let Ok(()) = poll_entity.update(cx, |this, cx| {
                        this.pending_live_refresh = true;
                        cx.notify();
                    }) else {
                        break;
                    };
                }
            }
        })
        .detach();
        let scroll_anchor = ScrollReveal::for_handle(body_scroll_handle.clone());

        // Single-line fields save on blur, and Enter finishes them (which
        // blurs them) as it does every single-line field in the app.
        let _title_subscription =
            cx.subscribe_in(&title_input, window, |this, _, event, window, cx| match event {
                InputEvent::Blur => this.persist_title(cx),
                InputEvent::PressEnter { .. } => this.exit_edit(window, cx),
                _ => {}
            });
        let _linear_subscription =
            cx.subscribe_in(&linear_input, window, |this, _, event, window, cx| match event {
                InputEvent::Blur => this.queue_linear_import(cx),
                InputEvent::PressEnter { .. } => this.exit_edit(window, cx),
                _ => {}
            });
        let _github_subscription =
            cx.subscribe_in(&github_pr_input, window, |this, _, event, window, cx| match event {
                InputEvent::Blur => this.persist_github_pr(cx),
                InputEvent::PressEnter { .. } => this.exit_edit(window, cx),
                _ => {}
            });
        let _branch_subscription =
            cx.subscribe_in(&branch_input, window, |this, _, event, window, cx| match event {
                InputEvent::Blur => this.persist_branch(cx),
                InputEvent::PressEnter { .. } => this.exit_edit(window, cx),
                _ => {}
            });
        let _note_edit_subscription = cx.subscribe(&note_edit_input, |this, _, event, cx| {
            if matches!(event, InputEvent::Blur) {
                this.commit_note_edit(cx);
            }
        });
        let _details_subscription =
            cx.subscribe_in(&details_input, window, |this, _, event, window, cx| match event {
                InputEvent::Blur => this.persist_details(cx),
                InputEvent::PressEnter { secondary: true, .. } => this.exit_edit(window, cx),
                _ => {}
            });
        let _tag_draft_subscription = cx.subscribe(&tag_draft_input, |this, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.commit_tag_draft(cx);
            }
        });
        let _linear_preset_name_subscription = cx.subscribe(
            &linear_preset_name_input,
            |_this: &mut TaskEditView, _, _event: &InputEvent, _cx| {
                // Preset name input is handled by explicit actions, not on blur/enter
            },
        );
        Self {
            fleet,
            paths,
            places: Vec::new(),
            location_open: false,
            task_id: None,
            focus_handle: cx.focus_handle(),
            title_input,
            linear_input,
            github_pr_input,
            branch_input,
            details_input,
            tag_draft_input,
            note_edit_input,
            generator_fields: Vec::new(),
            generator_extra_config: serde_json::Map::new(),
            generator_saved_config: None,
            generator_autosave_pending: None,
            _generator_autosave_task: None,
            generator_blank_config: None,
            generator_invalid_fields: HashSet::new(),
            generator_busy: None,
            generator_data_source_type: None,
            generator_pending_source_type: None,
            generator_last_status: None,
            generator_last_error: None,
            generator_config_error: None,
            generator_show_detail: false,
            generator_accept_destination_input,
            generator_accept_destination_saved: None,
            generator_accept_destination_title: None,
            generator_accept_destination_suggestions: Vec::new(),
            _generator_accept_destination_subscription,
            generator_accept_autosave_pending: None,
            _generator_accept_autosave_task: None,
            generator_accept_files_inherited_from: None,
            generator_accept_capabilities: Vec::new(),
            generator_accept_capabilities_saved: Vec::new(),
            generator_accept_error: None,
            groups_error: None,
            generator_accept_busy: false,
            linear_introspection_cache: None,
            linear_introspection_age: None,
            linear_introspection_fetching: false,
            linear_introspection_error: None,
            linear_credential_status: None,
            linear_presets: Vec::new(),
            linear_selected_preset: None,
            linear_preset_name_input,
            linear_preset_action: None,
            linear_preset_baseline: None,
            linear_preset_select,
            cap_picker,
            cap_picker_synced: Default::default(),
            pending_cap_pick: None,
            expanded_caps: HashSet::new(),
            _cap_picker_subscription,
            linear_preset_select_synced: Default::default(),
            _linear_preset_select_subscription,
            filter_editor,
            sort_editor,
            linear_filter_passthrough: serde_json::Map::new(),
            managed_link: None,
            managed_source_type: None,
            managed_metadata: None,
            node_agent: NodeAgent::default(),
            resolved_agent: None,
            resolved_files: None,
            worktree_busy: false,
            worktree_status: None,
            shell_busy: false,
            tags: Vec::new(),
            capabilities: HashSet::new(),
            loaded_title: String::new(),
            loaded_ticket: None,
            loaded_slug: String::new(),
            loaded_branch: String::new(),
            loaded_lifecycle: String::new(),
            loaded_details: String::new(),
            loaded_summary: None,
            pending_live_refresh: false,
            env_editor: None,
            lifecycle_config_editor: None,
            embedded: false,
            notes: Vec::new(),
            details_collapsed: false,
            notes_collapsed: false,
            editing_note_id: None,
            notes_scroll_handle: ScrollHandle::new(),
            obligation_requirements: 0,
            obligation_constraints: 0,
            pending_toast: None,
            pending_files_change: None,
            pending_migrate: None,
            pending_title_revert: false,
            pending_branch_revert: false,
            pending_clear_tag_draft: false,
            focus_index: 0,
            editing: None,
            edit_focus_pending: false,
            branch_renaming_to: None,
            body_scroll_handle,
            scroll_anchor,
            linear_fetch_generation: 0,
            linear_busy: false,
            cached_settings_launch,
            pending_linear_ticket: None,
            pending_linear_apply: None,
            _title_subscription,
            _linear_subscription,
            _github_subscription,
            _branch_subscription,
            _details_subscription,
            _tag_draft_subscription,
            _note_edit_subscription,
            _linear_preset_name_subscription,
        }
    }

    pub fn is_open(&self) -> bool {
        self.task_id.is_some()
    }

    #[cfg(test)]
    pub fn open_task_id(&self, _cx: &Context<Self>) -> Option<String> {
        self.task_id.clone()
    }

    /// Host this view inside another; see `embedded`.
    pub fn set_embedded(&mut self, embedded: bool) {
        self.embedded = embedded;
    }

    pub fn open(&mut self, task_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.task_id.as_deref() != Some(task_id) {
            self.expanded_caps.clear();
        }
        self.task_id = Some(task_id.to_string());
        if !self.load_task(window, cx) {
            self.task_id = None;
            return;
        }
        cx.notify();
        self.reset_navigation(window, cx);
    }

    fn reset_navigation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_index = 0;
        self.editing = None;
        cx.on_next_frame(window, |this, window, cx| {
            this.focus_handle.focus(window, cx);
            cx.notify();
        });
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.task_id.is_none() {
            return;
        }
        self.task_id = None;
        self.tags.clear();
        self.capabilities.clear();
        self.expanded_caps.clear();
        self.obligation_requirements = 0;
        self.obligation_constraints = 0;
        self.focus_index = 0;
        self.editing = None;
        cx.emit(TaskEditEvent::Close);
        cx.notify();
    }

    /// The navigation stops, in the order they are on screen: Up/Down and
    /// Tab move through them as the eye reads the panel.
    fn field_stops(&self) -> Vec<TaskEditField> {
        let mut stops = vec![
            TaskEditField::Title,
            TaskEditField::Details,
            TaskEditField::CapabilityPicker,
        ];
        for cap in self.shown_caps() {
            stops.push(TaskEditField::Capability(cap));
            if self.capability_enabled(cap) {
                stops.push(TaskEditField::CapabilityRemove(cap));
            }
            self.push_body_stops(cap, &mut stops);
        }
        stops
    }

    /// The stops inside `cap`'s section, when its body is showing.
    fn push_body_stops(&self, cap: Capability, stops: &mut Vec<TaskEditField>) {
        match cap {
            Capability::Agent if self.cap_body_open(cap) => stops.extend([
                TaskEditField::AgentPlatform,
                TaskEditField::AgentModel,
                TaskEditField::AgentEffort,
            ]),
            Capability::Files if self.cap_body_open(cap) => {
                if self.own_files().is_some() {
                    stops.push(TaskEditField::Location);
                    if self.location_open {
                        stops.extend((0..self.places.len()).map(TaskEditField::LocationChoice));
                        stops.push(TaskEditField::ManageLocations);
                    }
                }
                stops.push(TaskEditField::Branch);
                if self.worktree_action().is_some() {
                    stops.push(TaskEditField::WorktreeAction);
                }
                if matches!(
                    self.own_files().map(|files| files.directory()),
                    Some(FilesDirectory::Ready(_) | FilesDirectory::NotMade)
                ) {
                    stops.push(TaskEditField::LaunchShell);
                }
            }
            // Inherited Files: the branch is still the node's own, and so is
            // its worktree or sandbox.
            Capability::Files if !self.capability_enabled(cap) => {
                let Some(files) = self.resolved_files.as_ref().filter(|f| f.inherited) else {
                    return;
                };
                stops.push(TaskEditField::Branch);
                if self.worktree_action().is_some() {
                    stops.push(TaskEditField::WorktreeAction);
                }
                if matches!(
                    files.directory(),
                    FilesDirectory::Ready(_) | FilesDirectory::NotMade
                ) {
                    stops.push(TaskEditField::LaunchShell);
                }
            }
            Capability::Ticket if self.cap_body_open(cap) => {
                stops.extend([TaskEditField::LinearLink, TaskEditField::GithubPr]);
            }
            Capability::Tags if self.cap_body_open(cap) => stops.push(TaskEditField::Tags),
            Capability::Spec if self.cap_body_open(cap) => stops.push(TaskEditField::Obligations),
            Capability::Generator if self.cap_body_open(cap) => {
                if self.generator_data_source_type.is_none() {
                    stops.push(TaskEditField::GeneratorSource);
                }
                if self.generator_source_key().is_some() {
                    for (index, field) in self.generator_fields.iter().enumerate() {
                        // The sort has no stop of its own row: its editor is the stop.
                        if field.is_linear_sort() {
                            stops.push(TaskEditField::LinearSort);
                            continue;
                        }
                        stops.push(TaskEditField::GeneratorField(index));
                        if field.is_linear_filters() {
                            stops.push(TaskEditField::LinearQuery);
                        }
                    }
                }
                if self.generator_data_source_type.is_some() {
                    stops.push(TaskEditField::GeneratorRefresh);
                    // Quick-accept config lives on the same row as the data-source
                    // config, so it only exists once that has been saved once.
                    stops.push(TaskEditField::GeneratorAcceptDestination);
                    for cap in Capability::ALL {
                        stops.push(TaskEditField::GeneratorAcceptCapability(cap));
                    }
                }
            }
            _ => {}
        }
    }

    fn clamp_focus_index(&mut self) {
        let len = self.field_stops().len();
        if len == 0 {
            self.focus_index = 0;
        } else if self.focus_index >= len {
            self.focus_index = len - 1;
        }
    }

    fn focused_field(&self) -> Option<TaskEditField> {
        self.field_stops().get(self.focus_index).copied()
    }

    fn text_editing(&self) -> bool {
        self.editing.is_some_and(|field| field.is_text())
    }

    fn field_editing(&self, field: TaskEditField) -> bool {
        self.editing == Some(field)
    }

    fn field_nav_focused(&self, field: TaskEditField) -> bool {
        self.field_editing(field) || (self.editing.is_none() && self.focused_field() == Some(field))
    }

    fn apply_focus_scroll_anchor<E>(&self, field: TaskEditField, el: E) -> E
    where
        E: ParentElement + Styled,
    {
        if self.field_nav_focused(field) {
            self.scroll_anchor.mark(el)
        } else {
            el
        }
    }

    fn ensure_focused_visible(&self, window: &mut Window, cx: &mut App) {
        self.scroll_anchor.reveal(window, cx);
    }

    fn move_field_stop(&mut self, delta: i32, window: &mut Window, cx: &mut Context<Self>) {
        if self.text_editing() {
            return;
        }
        let stops = self.field_stops();
        if stops.is_empty() {
            return;
        }
        let len = stops.len() as i32;
        self.focus_index = ((self.focus_index as i32 + delta).rem_euclid(len)) as usize;
        self.focus_handle.focus(window, cx);
        cx.notify();
        self.ensure_focused_visible(window, cx);
    }

    fn input_for_field(&self, field: TaskEditField) -> Option<AnyInputState> {
        Some(match field {
            TaskEditField::GeneratorField(index) => {
                return self
                    .generator_fields
                    .get(index)
                    .and_then(|field| field.input.clone());
            }
            TaskEditField::LinearQuery => self.filter_editor.input.clone().into(),
            TaskEditField::LinearSort => self.sort_editor.input.clone().into(),
            TaskEditField::Title => self.title_input.clone().into(),
            TaskEditField::LinearLink => self.linear_input.clone().into(),
            TaskEditField::GithubPr => self.github_pr_input.clone().into(),
            TaskEditField::Tags => self.tag_draft_input.clone().into(),
            TaskEditField::Branch => self.branch_input.clone().into(),
            TaskEditField::Details => self.details_input.clone().into(),
            TaskEditField::GeneratorAcceptDestination => {
                self.generator_accept_destination_input.clone().into()
            }
            TaskEditField::Obligations
            | TaskEditField::Location
            | TaskEditField::LocationChoice(_)
            | TaskEditField::ManageLocations
            | TaskEditField::AgentPlatform
            | TaskEditField::AgentModel
            | TaskEditField::AgentEffort
            | TaskEditField::WorktreeAction
            | TaskEditField::LaunchShell
            | TaskEditField::GeneratorSource
            | TaskEditField::GeneratorRefresh
            | TaskEditField::GeneratorAcceptCapability(_)
            | TaskEditField::CapabilityPicker
            | TaskEditField::Capability(_)
            | TaskEditField::CapabilityRemove(_) => return None,
        })
    }

    /// Every input that is also a navigation stop, including the generator
    /// form's, which vary with the selected data source.
    fn nav_inputs(&self) -> Vec<(TaskEditField, AnyInputState)> {
        let mut inputs: Vec<(TaskEditField, AnyInputState)> = vec![
            (TaskEditField::Title, self.title_input.clone().into()),
            (TaskEditField::LinearLink, self.linear_input.clone().into()),
            (TaskEditField::GithubPr, self.github_pr_input.clone().into()),
            (TaskEditField::Tags, self.tag_draft_input.clone().into()),
            (TaskEditField::Branch, self.branch_input.clone().into()),
            (TaskEditField::Details, self.details_input.clone().into()),
            (
                TaskEditField::GeneratorAcceptDestination,
                self.generator_accept_destination_input.clone().into(),
            ),
        ];
        for (index, field) in self.generator_fields.iter().enumerate() {
            if let Some(input) = field.input.clone() {
                inputs.push((TaskEditField::GeneratorField(index), input));
            }
        }
        if self
            .generator_fields
            .iter()
            .any(GeneratorConfigField::is_linear_filters)
        {
            inputs.push((
                TaskEditField::LinearQuery,
                self.filter_editor.input.clone().into(),
            ));
        }
        if self
            .generator_fields
            .iter()
            .any(GeneratorConfigField::is_linear_sort)
        {
            inputs.push((TaskEditField::LinearSort, self.sort_editor.input.clone().into()));
        }
        inputs
    }

    fn enter_field_edit(
        &mut self,
        field: TaskEditField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous_index = self.focus_index;
        // Whatever is activated, the field being edited is finished first
        // (its input blurs and saves), so edit mode is never left behind on
        // a field the user has moved away from.
        if self.editing.is_some_and(|editing| editing != field) {
            self.exit_edit(window, cx);
        }
        if let Some(index) = self.field_stops().iter().position(|stop| *stop == field) {
            self.focus_index = index;
        }
        // Non-text generator fields (Boolean / Select) act on activation
        // instead of entering edit mode.
        if let TaskEditField::GeneratorField(index) = field
            && !self.generator_field_is_text(index)
        {
            self.cycle_generator_field(index, cx);
            return;
        }
        match field {
            TaskEditField::Obligations => {
                self.open_obligations(cx);
                return;
            }
            TaskEditField::GeneratorSource => {
                self.cycle_generator_source(window, cx);
                return;
            }
            TaskEditField::GeneratorRefresh => {
                self.refresh_generator_now(cx);
                return;
            }
            TaskEditField::GeneratorAcceptCapability(cap) => {
                self.toggle_accept_capability(cap, cx);
                return;
            }
            TaskEditField::CapabilityPicker => {
                self.cap_picker.update(cx, |select, cx| select.focus(window, cx));
                cx.notify();
                return;
            }
            TaskEditField::Capability(cap) => {
                if self.capability_enabled(cap) {
                    self.toggle_cap_expanded(cap);
                } else {
                    self.toggle_capability(cap, window, cx);
                }
                self.clamp_focus_index();
                cx.notify();
                return;
            }
            TaskEditField::CapabilityRemove(cap) => {
                self.request_disable_capability(cap, window, cx);
                self.clamp_focus_index();
                cx.notify();
                return;
            }
            TaskEditField::AgentPlatform
            | TaskEditField::AgentModel
            | TaskEditField::AgentEffort => {
                self.cycle_agent_field(field, cx);
                return;
            }
            TaskEditField::WorktreeAction => {
                self.remove_node_location(cx);
                return;
            }
            TaskEditField::LaunchShell => {
                self.launch_shell_for_task(cx);
                return;
            }
            TaskEditField::Location => {
                self.location_open = !self.location_open;
                self.clamp_focus_index();
                cx.notify();
                return;
            }
            TaskEditField::LocationChoice(index) => {
                self.choose_location(index, cx);
                return;
            }
            TaskEditField::ManageLocations => {
                crate::views::locations::open_locations_dialog(
                    window,
                    cx,
                    self.fleet.clone(),
                    self.paths.clone(),
                );
                return;
            }
            _ => {
                if field == TaskEditField::Details {
                    self.details_collapsed = false;
                }
                self.editing = Some(field);
                cx.notify();
                if self.focus_index != previous_index {
                    self.ensure_focused_visible(window, cx);
                }
                if let Some(input) = self.input_for_field(field) {
                    if input.focus_handle(cx).is_focused(window) {
                        return;
                    }
                    // Enabled by the next render; focus it then. Until it is
                    // focused, `reconcile_input_focus` must not read the
                    // unfocused input as the user having left it.
                    self.edit_focus_pending = true;
                    cx.on_next_frame(window, move |this, window, cx| {
                        this.edit_focus_pending = false;
                        if this.editing != Some(field) {
                            return;
                        }
                        match &input {
                            AnyInputState::Input(input) => {
                                input.update(cx, |input, cx| input.focus(window, cx))
                            }
                            AnyInputState::Textarea(input) => {
                                input.update(cx, |input, cx| input.focus(window, cx))
                            }
                            _ => {}
                        }
                    });
                }
            }
        }
    }

    /// Enter (single-line), Ctrl+Enter (multi-line), or Escape: end edit
    /// mode and give the keyboard back to navigation, on the same stop.
    fn exit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_none() {
            return;
        }
        self.leave_edit(cx);
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// End edit mode without moving focus, saving the field. Inputs also
    /// save on blur, but gpui reports blur only while the window is active,
    /// so leaving a field never depends on it.
    fn leave_edit(&mut self, cx: &mut Context<Self>) {
        let leaving = self.editing.take();
        self.edit_focus_pending = false;
        match leaving {
            Some(TaskEditField::Title) => self.persist_title(cx),
            Some(TaskEditField::LinearLink) => self.queue_linear_import(cx),
            Some(TaskEditField::GithubPr) => self.persist_github_pr(cx),
            Some(TaskEditField::Branch) => self.persist_branch(cx),
            Some(TaskEditField::Details) => self.persist_details(cx),
            _ => {}
        }
        cx.notify();
    }

    fn activate_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.text_editing() {
            return;
        }
        let Some(field) = self.focused_field() else {
            return;
        };
        self.enter_field_edit(field, window, cx);
    }

    fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Focus inside the picker (or its open menu) is not the editor's own:
        // Escape first returns to the editor rather than closing it.
        if self.editing.is_none()
            && !self.focus_handle.is_focused(window)
            && self.focus_handle.contains_focused(window, cx)
        {
            self.focus_handle.focus(window, cx);
            cx.notify();
            return;
        }
        if self.editing.is_some() {
            self.exit_edit(window, cx);
            return;
        }
        self.close(cx);
    }

    fn sync_input_tab_stops(&self, cx: &mut Context<Self>) {
        for (field, input) in self.nav_inputs() {
            key_context::set_any_input_tab_stop(&input, self.field_editing(field), cx);
        }
    }

    /// Keep edit mode in step with where focus really is: an input that
    /// got focus some other way (Tab, a click straight on it) is being
    /// edited, and a text field whose input lost focus (a click elsewhere,
    /// another panel) is not, so the arrows and Enter keep working.
    fn reconcile_input_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(field) = self.editing.filter(|field| field.is_text())
            && !self.edit_focus_pending
            && let Some(input) = self.input_for_field(field)
            && !input.focus_handle(cx).contains_focused(window, cx)
        {
            self.leave_edit(cx);
        }
        if self.text_editing() {
            return;
        }
        for (field, input) in self.nav_inputs() {
            if input.focus_handle(cx).is_focused(window) {
                if let Some(index) = self.field_stops().iter().position(|stop| *stop == field) {
                    self.focus_index = index;
                }
                self.enter_field_edit(field, window, cx);
                return;
            }
        }
    }

    fn drain_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(message) = self.pending_toast.take() {
            error_toast(window, cx, message);
        }
        if let Some(chosen) = self.pending_cap_pick.take() {
            for cap in Capability::ALL {
                let wanted = chosen.contains(&cap);
                if wanted && !self.capability_enabled(cap) {
                    self.enable_capability(cap, window, cx);
                } else if !wanted && self.capability_enabled(cap) {
                    self.request_disable_capability(cap, window, cx);
                    // Removing may wait on a confirmation or be refused: show
                    // the capability checked until it really goes.
                    *self.cap_picker_synced.borrow_mut() = None;
                }
            }
            self.clamp_focus_index();
        }
        if let Some(place) = self.pending_migrate.take()
            && let Some(node) = self.task_id()
        {
            let view = cx.entity().downgrade();
            crate::ui::files_impact::confirm_migrate(
                window,
                cx,
                self.fleet.clone(),
                self.paths.clone(),
                node,
                place,
                Box::new(move |result, _window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        if let Err(message) = result {
                            // The children refusal shows here too.
                            this.pending_toast = Some(message);
                            cx.notify();
                            return;
                        }
                        let _ = this.fleet.reload_if_stale();
                        this.load_action_capabilities();
                        this.clamp_focus_index();
                        this.notify_changed(cx);
                    });
                }),
            );
        }
        if let Some(change) = self.pending_files_change.take() {
            let view = cx.entity().downgrade();
            let apply = change.apply;
            crate::ui::files_impact::confirm_files_change(
                window,
                cx,
                self.fleet.clone(),
                self.paths.clone(),
                change.affected,
                change.title,
                change.intro,
                change.confirm_label,
                Box::new(move |window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        let _ = this.fleet.reload_if_stale();
                        this.load_action_capabilities();
                        apply(this, window, cx);
                        this.clamp_focus_index();
                        this.notify_changed(cx);
                    });
                }),
            );
        }
        if let Some(ticket) = self.pending_linear_ticket.take() {
            self.start_linear_import(&ticket, cx);
        }
        if let Some(pending) = self.pending_linear_apply.take() {
            self.apply_pending_linear_import(pending, window, cx);
        }
        if self.pending_title_revert {
            self.pending_title_revert = false;
            let title = self.loaded_title.clone();
            self.title_input.update(cx, |input, cx| {
                input.set_value(title, window, cx);
            });
        }
        if self.pending_branch_revert {
            self.pending_branch_revert = false;
            let branch = self.loaded_branch.clone();
            self.branch_input.update(cx, |input, cx| {
                input.set_value(branch, window, cx);
            });
        }
        if self.pending_clear_tag_draft {
            self.pending_clear_tag_draft = false;
            self.tag_draft_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
            });
        }
        if std::mem::take(&mut self.pending_live_refresh) {
            self.live_refresh(window, cx);
        }
    }

    /// Pick up what agents write while the panel is open: the summary, the
    /// obligation counts, and the details unless the user is editing them.
    fn live_refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(task_id), Some(node_id)) = (self.task_id(), self.node_uuid()) else {
            return;
        };
        let _ = self.fleet.reload_if_stale();
        if let Some(editor) = &self.env_editor {
            editor.update(cx, |e, cx| e.reload(cx));
        }
        if let Some(editor) = &self.lifecycle_config_editor {
            editor.update(cx, |e, cx| e.reload(cx));
        }
        self.load_summary();
        self.load_obligation_counts(&task_id);
        if self.editing_note_id.is_none()
            && let Ok(Some(task)) = self.fleet.get_node(&task_id)
        {
            self.notes = task.notes;
        }
        let unedited = !self.field_editing(TaskEditField::Details)
            && input_text(&self.details_input, cx) == self.loaded_details;
        if unedited {
            let details = self
                .fleet
                .get_extra_content(node_id, EXTRA_CONTENT_DETAILS)
                .ok()
                .flatten()
                .unwrap_or_default();
            if details != self.loaded_details {
                self.loaded_details = details.clone();
                self.details_input.update(cx, |input, cx| {
                    input.set_value(details, window, cx);
                });
            }
        }
    }

    fn load_summary(&mut self) {
        self.loaded_summary = self
            .node_uuid()
            .and_then(|node_id| self.fleet.get_summary(node_id).ok().flatten());
    }

    fn load_task(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(task_id) = self.task_id.clone() else {
            return false;
        };
        let _ = self.fleet.reload_if_stale();
        let task = match self.fleet.get_node(&task_id) {
            Ok(Some(task)) => task,
            _ => return false,
        };

        self.loaded_title = task.title.clone();
        self.loaded_ticket = task.ticket.clone();
        self.loaded_slug = task.slug.clone();
        self.loaded_branch = task.branch.clone().unwrap_or_default();
        self.loaded_lifecycle = task.lifecycle.clone();
        self.tags = task.tags.clone();
        self.capabilities = self.load_capabilities(&task_id).into_iter().collect();
        self.worktree_status = None;
        // Any fetch still in flight was started for the node we just left.
        self.linear_busy = false;
        self.cached_settings_launch = TodSettings::load(&self.paths)
            .unwrap_or_default()
            .launch_options_for(AgentRole::Default);
        self.load_action_capabilities();
        self.location_open = false;
        self.load_obligation_counts(&task_id);
        self.load_generator_config(window, cx);
        self.load_managed_link();
        // Show generator detail view by default for configured generators
        self.generator_show_detail = self.generator_data_source_type.is_some()
            && self.capability_enabled(Capability::Generator);
        let linear = task.ticket.clone().unwrap_or_default();
        let github_pr = task.linked_prs.first().cloned().unwrap_or_default();
        let branch = self.loaded_branch.clone();
        self.notes = task.notes.clone();
        self.editing_note_id = None;
        let details = self
            .node_uuid()
            .and_then(|node_id| {
                self.fleet
                    .get_extra_content(node_id, EXTRA_CONTENT_DETAILS)
                    .ok()
                    .flatten()
            })
            .unwrap_or_default();
        self.loaded_details = details.clone();
        self.load_summary();

        self.title_input.update(cx, |input, cx| {
            input.set_value(task.title, window, cx);
        });
        self.linear_input.update(cx, |input, cx| {
            input.set_value(linear, window, cx);
        });
        self.github_pr_input.update(cx, |input, cx| {
            input.set_value(github_pr, window, cx);
        });
        self.branch_input.update(cx, |input, cx| {
            input.set_value(branch, window, cx);
        });
        self.details_input.update(cx, |input, cx| {
            input.set_value(details, window, cx);
        });
        self.tag_draft_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        true
    }

    fn task_id(&self) -> Option<String> {
        self.task_id.clone()
    }

    fn node_uuid(&self) -> Option<uuid::Uuid> {
        self.task_id()
            .and_then(|id| uuid::Uuid::parse_str(&id).ok())
    }

    fn capability_enabled(&self, cap: Capability) -> bool {
        self.capabilities.contains(&cap)
    }

    /// Whether a capability's settings are showing: it is enabled and the
    /// user expanded it. Collapsed settings have no navigation stops.
    fn cap_body_open(&self, cap: Capability) -> bool {
        self.capability_enabled(cap) && self.expanded_caps.contains(&cap)
    }

    /// The capabilities this node lists: those it has, and the inherited
    /// Agent and Files, whose resolved settings (and this node's own
    /// worktree) would otherwise be out of reach.
    fn shown_caps(&self) -> Vec<Capability> {
        Capability::ALL
            .into_iter()
            .filter(|&cap| {
                self.capability_enabled(cap)
                    || match cap {
                        Capability::Agent => {
                            self.resolved_agent.as_ref().is_some_and(|r| r.inherited)
                        }
                        Capability::Files => {
                            self.resolved_files.as_ref().is_some_and(|f| f.inherited)
                        }
                        _ => false,
                    }
            })
            .collect()
    }

    fn toggle_cap_expanded(&mut self, cap: Capability) {
        if !self.expanded_caps.remove(&cap) {
            self.expanded_caps.insert(cap);
        }
    }

    /// Resolve Agent / Files (own or inherited) for the open node.
    fn load_action_capabilities(&mut self) {
        let Some(task_id) = self.task_id() else {
            return;
        };
        self.resolved_agent = self.fleet.resolve_agent_for_node(&task_id).ok().flatten();
        self.resolved_files = self.fleet.resolve_files_for_node(&task_id).ok().flatten();
        match tod_store::fleet::places::list(&self.fleet) {
            Ok(places) => self.places = places,
            Err(err) => {
                self.places.clear();
                self.pending_toast = Some(format!("Failed to list locations: {err:#}"));
            }
        }
        self.node_agent = self
            .resolved_agent
            .as_ref()
            .filter(|resolved| !resolved.inherited)
            .map(|resolved| resolved.agent.clone())
            .unwrap_or_default();
    }

    /// This node's own Files values (not an ancestor's).
    fn own_files(&self) -> Option<&ResolvedFiles> {
        self.resolved_files
            .as_ref()
            .filter(|files| !files.inherited)
    }

    /// This node has a worktree or sandbox of its own, made from its own
    /// Files or from an ancestor's (an inheriting node's location is still
    /// its own).
    fn has_own_worktree(&self) -> bool {
        self.resolved_files
            .as_ref()
            .is_some_and(|files| files.location.is_some())
    }

    /// The worktree or sandbox made for this node, current or stale: what
    /// "Remove" removes.
    fn node_location(&self) -> Option<&tod_store::fleet::FilesLocation> {
        let files = self.resolved_files.as_ref()?;
        files.location.as_ref().or(files.stale_location.as_ref())
    }

    /// Whether "Remove" is offered: the node has a worktree or sandbox.
    fn worktree_action(&self) -> Option<()> {
        self.node_location().map(|_| ())
    }

    /// Ask to confirm `apply`, which would leave `affected` made from
    /// settings that no longer apply. The dialog removes them, then runs it.
    fn guard_files_change(
        &mut self,
        affected: Vec<AffectedLocation>,
        title: String,
        intro: String,
        confirm_label: &'static str,
        apply: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.pending_files_change = Some(PendingFilesChange {
            affected,
            title,
            intro,
            confirm_label,
            apply: Box::new(apply),
        });
        cx.notify();
    }

    /// The workspace directory on this machine that this node makes a
    /// worktree in (its location's), when it does.
    fn local_worktree_repo(&self) -> Option<String> {
        let files = self.resolved_files.as_ref()?;
        let remote = files.dev_container.as_ref().is_some_and(|dev| dev.repo_is_remote());
        (files.use_worktree && !remote)
            .then(|| files.repo().map(str::to_string))
            .flatten()
    }

    /// The worktrees and sandboxes made from this node's own location choice
    /// that picking `recipe` instead would leave behind.
    fn locations_changed_by(&self, recipe: &str) -> Vec<AffectedLocation> {
        let Some(node) = self.task_id() else {
            return Vec::new();
        };
        locations_affected_by(&self.fleet, &node)
            .unwrap_or_default()
            .into_iter()
            .filter(|a| a.location.source_node_id == node && a.location.recipe != recipe)
            .collect()
    }

    /// Use the listed location `index` for this node's files, after
    /// confirming when worktrees or sandboxes made from the old one would
    /// be left behind.
    fn choose_location(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(place) = self.places.get(index).cloned() else {
            return;
        };
        self.location_open = false;
        self.clamp_focus_index();
        if self.own_files().and_then(|files| files.place_id.as_deref()) == Some(place.id.as_str()) {
            cx.notify();
            return;
        }
        // A node whose files are made moves them: Migrate keeps its sessions,
        // shows what it leaves, and refuses a node with children. Picking
        // for a node with nothing made yet (what its children inherit) is
        // the plain flow below.
        if self.node_location().is_some() {
            self.pending_migrate = Some(place);
            cx.notify();
            return;
        }
        let affected = self.locations_changed_by(&place.recipe_key());
        if !affected.is_empty() {
            let name = place.name.clone();
            self.guard_files_change(
                affected,
                "Change this node's location?".into(),
                format!(
                    "{name} puts the files somewhere else. These were made from the old \
                     location, and are removed first (each branch is pushed before it goes)."
                ),
                "Remove and change",
                move |this, _, cx| this.write_location(place, cx),
                cx,
            );
            return;
        }
        self.write_location(place, cx);
    }

    fn write_location(&mut self, place: FilesPlace, cx: &mut Context<Self>) {
        let Some(node_id) = self.task_id() else {
            return;
        };
        let fleet = self.fleet.clone();
        crate::ui::off_thread::off_thread(
            cx,
            move || {
                fleet
                    .enqueue(FleetMutation::SetNodeFilesPlace {
                        node_id,
                        place_id: Some(place.id),
                    })
                    .map_err(|err| format!("Failed to save the location: {err}"))?;
                fleet
                    .writer()
                    .flush()
                    .map_err(|err| format!("Failed to save the location: {err}"))?;
                let _ = fleet.reload_if_stale();
                Ok::<(), String>(())
            },
            |this, result, cx| {
                if let Err(message) = result {
                    this.pending_toast = Some(message);
                    cx.notify();
                    return;
                }
                this.load_action_capabilities();
                this.clamp_focus_index();
                this.notify_changed(cx);
            },
        );
    }

    /// "Remove": this node's worktree or sandbox, after confirming (and
    /// settling uncommitted work). The next launch makes a new one.
    fn remove_node_location(&mut self, cx: &mut Context<Self>) {
        let Some(node) = self.task_id() else {
            return;
        };
        let Some(location) = self.node_location().cloned() else {
            return;
        };
        let what = location.describe();
        self.guard_files_change(
            vec![AffectedLocation {
                node_id: node,
                node_title: self.display_title(),
                location,
            }],
            "Remove this node's files?".into(),
            format!(
                "Its branch is pushed, then its {what} is removed. The next time the node \
                 needs its files, a new one is made from the current Files settings."
            ),
            "Remove",
            |_, _, _| {},
            cx,
        );
    }

    /// What unset Agent values fall back to.
    fn settings_launch(&self) -> AgentLaunchOptions {
        self.cached_settings_launch.clone()
    }

    fn cycle_agent_field(&mut self, field: TaskEditField, cx: &mut Context<Self>) {
        let mut agent = self.node_agent.clone();
        let effective = agent.launch_options(&self.settings_launch());
        match field {
            TaskEditField::AgentPlatform => {
                let options: Vec<&str> = PLATFORM_ORDER
                    .iter()
                    .map(|p| platform_storage(*p))
                    .collect();
                agent.platform = cycle_option(agent.platform.as_deref(), &options);
                // Model and effort catalogs are per platform.
                agent.model = None;
                agent.effort = None;
            }
            TaskEditField::AgentModel => {
                agent.model = cycle_option(agent.model.as_deref(), models_for(effective.platform));
            }
            TaskEditField::AgentEffort => {
                agent.effort =
                    cycle_option(agent.effort.as_deref(), efforts_for(effective.platform));
            }
            _ => return,
        }
        let Some(node_id) = self.task_id() else {
            return;
        };
        let fleet = self.fleet.clone();
        crate::ui::off_thread::off_thread(
            cx,
            move || {
                fleet
                    .enqueue(FleetMutation::UpsertNodeAgent {
                        node_id,
                        platform: agent.platform,
                        model: agent.model,
                        effort: agent.effort,
                    })
                    .map_err(|err| format!("Failed to save agent settings: {err}"))?;
                fleet
                    .writer()
                    .flush()
                    .map_err(|_| "Failed to save agent settings".to_string())?;
                let _ = fleet.reload_if_stale();
                Ok::<(), String>(())
            },
            |this, result, cx| {
                if let Err(message) = result {
                    this.pending_toast = Some(message);
                    cx.notify();
                    return;
                }
                this.load_action_capabilities();
                this.notify_changed(cx);
            },
        );
    }

    /// Open a shell/terminal at the node's resolved directory, off the UI thread.
    ///
    /// A click here can arrive with the workspace directory or branch field
    /// still in edit mode (unsaved), so commit those first — otherwise the
    /// shell resolves against the stale, previously-saved directory.
    fn launch_shell_for_task(&mut self, cx: &mut Context<Self>) {
        if self.shell_busy {
            return;
        }
        let Some(task_id) = self.task_id() else {
            return;
        };
        self.persist_branch(cx);
        if input_text(&self.branch_input, cx) != self.loaded_branch
        {
            // A guard dialog, validation revert, or background rename is
            // still pending: the new value isn't saved yet, so opening now
            // would still use the old one. Let that settle first.
            self.pending_toast = Some(
                "Finish editing the branch before opening a shell".into(),
            );
            cx.notify();
            return;
        }
        self.shell_busy = true;
        self.worktree_status = Some("Opening terminal…".into());
        cx.notify();
        let fleet = self.fleet.clone();
        let paths = self.paths.clone();
        cx.spawn(async move |this, cx| {
            let result: anyhow::Result<String> = cx
                .background_spawn(async move {
                    let settings = TodSettings::load(&paths).unwrap_or_default();
                    open_shell_for_node(&fleet, &paths, &settings, &task_id, None)
                        .map(|(_, cwd)| format!("Opened terminal in {cwd}"))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.shell_busy = false;
                match result {
                    Ok(message) => this.worktree_status = Some(message),
                    Err(err) => {
                        this.worktree_status = None;
                        this.pending_toast = Some(format!("{err:#}"));
                    }
                }
                this.notify_changed(cx);
            });
        })
        .detach();
    }

    fn load_capabilities(&self, task_id: &str) -> Vec<Capability> {
        let Ok(node_id) = uuid::Uuid::parse_str(task_id) else {
            return Vec::new();
        };
        self.fleet
            .list_node_capabilities(node_id)
            .unwrap_or_default()
    }

    fn load_obligation_counts(&mut self, task_id: &str) {
        let Ok(node_id) = uuid::Uuid::parse_str(task_id) else {
            self.obligation_requirements = 0;
            self.obligation_constraints = 0;
            return;
        };
        let Ok(obligations) = self.fleet.list_obligations_for_node(node_id) else {
            self.obligation_requirements = 0;
            self.obligation_constraints = 0;
            return;
        };
        self.obligation_requirements = obligations
            .iter()
            .filter(|o| o.kind == tod_store::outline::repos::obligations::KIND_REQUIREMENT)
            .count();
        self.obligation_constraints = obligations
            .iter()
            .filter(|o| o.kind == tod_store::outline::repos::obligations::KIND_CONSTRAINT)
            .count();
    }

    fn notify_changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(TaskEditEvent::Changed);
        cx.notify();
    }

    fn load_managed_link(&mut self) {
        // A pasted copy keeps its link (so incoming changes reach it) but is
        // the user's to edit; only generator-owned nodes get the read-only view.
        self.managed_link = self
            .node_uuid()
            .filter(|node_id| self.fleet.is_managed_node(*node_id).unwrap_or(false))
            .and_then(|node_id| self.fleet.get_managed_link(node_id).ok().flatten());
        self.managed_source_type = self.managed_link.as_ref().and_then(|link| {
            self.fleet
                .get_generator_config(link.generator_node_id)
                .ok()
                .flatten()
                .map(|config| config.data_source_type)
        });
        self.managed_metadata = self.node_uuid().and_then(|node_id| {
            self.fleet
                .get_extra_content(node_id, EXTRA_CONTENT_METADATA)
                .ok()
                .flatten()
                .and_then(|json_str| serde_json::from_str(&json_str).ok())
        });
    }

    fn is_managed(&self) -> bool {
        self.managed_link.is_some()
    }

    fn is_configured_generator(&self) -> bool {
        self.generator_show_detail
            && self.generator_data_source_type.is_some()
            && self.capability_enabled(Capability::Generator)
    }

    fn managed_external_url(&self) -> Option<String> {
        let link = self.managed_link.as_ref()?;
        match self.managed_source_type.as_deref() {
            Some(tod_core::generator::DATA_SOURCE_LINEAR) => tod_integration::linear_issue_url(
                self.managed_metadata.as_ref(),
                self.paths.data_root(),
                &link.external_id,
            ),
            _ => None,
        }
    }

    fn generator_source_key(&self) -> Option<String> {
        self.generator_data_source_type
            .clone()
            .or_else(|| self.generator_pending_source_type.clone())
    }

    fn generator_field_is_text(&self, index: usize) -> bool {
        self.generator_fields.get(index).is_some_and(|field| {
            matches!(
                field.schema.field_type,
                ConfigFieldType::Text | ConfigFieldType::TextArea
            )
        })
    }

    /// Build one input per field in `source_key`'s configuration schema,
    /// seeded from `config`. Keys `config` carries that the schema does not
    /// describe are set aside in `generator_extra_config` and merged back in
    /// on save.
    fn build_generator_fields(
        &mut self,
        source_key: &str,
        config: &serde_json::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let schema = tod_core::generator::config_schema_for_type(source_key);
        let stored = config.as_object().cloned().unwrap_or_default();
        let mut described = HashSet::new();
        let mut fields = Vec::new();

        for schema_field in schema.map(|schema| schema.fields).unwrap_or_default() {
            described.insert(schema_field.name.clone());
            let stored_value = stored.get(&schema_field.name);
            let placeholder = format!(
                "Enter to edit · {}",
                if schema_field.required {
                    "required"
                } else {
                    "optional"
                }
            );
            let (input, toggle, choice) = match &schema_field.field_type {
                ConfigFieldType::Text => {
                    let text = stored_value
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let state =
                        cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.clone()));
                    state.update(cx, |input, cx| input.set_value(text, window, cx));
                    (Some(state.into()), false, None)
                }
                ConfigFieldType::TextArea => {
                    let text = stored_value
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let state = cx.new(|cx| {
                        TextareaState::new(window, cx)
                            .rows(4)
                            .placeholder(placeholder.clone())
                    });
                    state.update(cx, |input, cx| input.set_value(text, window, cx));
                    (Some(state.into()), false, None)
                }
                ConfigFieldType::Boolean => (
                    None,
                    stored_value
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false),
                    None,
                ),
                ConfigFieldType::Select { options } => {
                    let choice = stored_value
                        .and_then(|value| value.as_str())
                        .map(str::to_string)
                        .filter(|value| options.contains(value))
                        .or_else(|| {
                            schema_field
                                .required
                                .then(|| options.first().cloned())
                                .flatten()
                        });
                    (None, false, choice)
                }
                ConfigFieldType::Custom { .. } => {
                    // Custom fields don't use the generic input/toggle/choice pattern.
                    // They're handled separately in rendering.
                    (None, false, None)
                }
            };
            fields.push(GeneratorConfigField {
                schema: schema_field,
                input,
                toggle,
                choice,
            });
        }

        // The Linear filter form owns every stored key that is an issue
        // filter, including the first schema's `team_key` / `query`.
        if fields.iter().any(GeneratorConfigField::is_linear_filters) {
            let filters = stored
                .iter()
                .filter(|(key, _)| {
                    !described.contains(*key)
                        && (tod_integration::is_linear_filter_key(key)
                            || *key == linear_query::QUERY_KEY)
                })
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            self.load_linear_state();
            self.initialize_linear_filter_values(filters);
        } else {
            self.clear_linear_state();
        }

        // The sort editor owns the sort text.
        if fields.iter().any(GeneratorConfigField::is_linear_sort) {
            self.sort_editor.pending = Some(
                stored
                    .get(linear_sort::SORT_KEY)
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
            );
        } else {
            self.sort_editor.pending = Some(String::new());
        }

        // Schema evolution: orphaned field values (fields in stored config but not
        // in current schema) are kept in generator_extra_config but only temporarily.
        // They're omitted from the form and removed on next save.
        self.generator_extra_config = stored
            .into_iter()
            .filter(|(key, _)| {
                // Keep only special keys that aren't field names (e.g., result_cap is
                // in the basic schema, workspace_slug is fetched separately)
                !described.contains(key) && (key == "workspace_slug")
            })
            .collect();
        self.generator_fields = fields;
        self.generator_invalid_fields.clear();
    }

    /// The config JSON the form currently describes.
    fn generator_config_value(&self, cx: &App) -> serde_json::Value {
        // Only include generator_extra_config (which now only has non-field special keys)
        let mut map = self.generator_extra_config.clone();
        for field in &self.generator_fields {
            let name = field.schema.name.clone();
            match &field.schema.field_type {
                ConfigFieldType::Text | ConfigFieldType::TextArea => {
                    let text = field.text_value(cx);
                    // An untouched optional field is absent from the config,
                    // not present and empty — data sources treat the two
                    // differently.
                    if text.is_empty() && !field.schema.required {
                        map.remove(&name);
                    } else {
                        map.insert(name, serde_json::Value::String(text));
                    }
                }
                ConfigFieldType::Boolean => {
                    map.insert(name, serde_json::Value::Bool(field.toggle));
                }
                ConfigFieldType::Select { .. } => match &field.choice {
                    Some(choice) => {
                        map.insert(name, serde_json::Value::String(choice.clone()));
                    }
                    None => {
                        map.remove(&name);
                    }
                },
                ConfigFieldType::Custom { .. } => {
                    // The placeholder itself is never a config key; the
                    // filter form rendered under it contributes its filters.
                    if field.is_linear_filters() {
                        map.extend(self.linear_filter_config(cx));
                    }
                    if field.is_linear_sort() {
                        let sort = self.sort_editor.text(cx).trim().to_string();
                        if sort.is_empty() {
                            map.remove(linear_sort::SORT_KEY);
                        } else {
                            map.insert(
                                linear_sort::SORT_KEY.to_string(),
                                serde_json::Value::String(sort),
                            );
                        }
                    }
                }
            }
        }
        serde_json::Value::Object(map)
    }

    /// Whether the form differs from what is stored — drives the "unsaved
    /// changes" hint and whether Save has anything to do.
    fn generator_dirty(&self, cx: &App) -> bool {
        match &self.generator_saved_config {
            Some(saved) => *saved != self.generator_config_value(cx),
            None => true,
        }
    }

    /// Edits save themselves after a short pause. The first save binds the
    /// data source, so it waits until the user has filled something in.
    fn schedule_generator_autosave(&mut self, cx: &mut Context<Self>) {
        const DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(500);
        let untouched = self.generator_data_source_type.is_none()
            && self.generator_blank_config.as_ref() == Some(&self.generator_config_value(cx));
        if self.generator_source_key().is_none() || untouched || !self.generator_dirty(cx) {
            self.generator_autosave_pending = None;
            self._generator_autosave_task = None;
            return;
        }
        // A query still being typed is not a config to save — each save
        // validates against Linear — so it waits until the field is left
        // (and parses); the other fields save as they are edited.
        if self.generator_busy.is_some()
            || self.field_editing(TaskEditField::LinearQuery)
            || self.field_editing(TaskEditField::LinearSort)
            || self.linear_query_error(cx).is_some()
            || self.sort_query_error(cx).is_some()
        {
            return;
        }
        let value = self.generator_config_value(cx);
        if self.generator_autosave_pending.as_ref() == Some(&value) {
            return;
        }
        self.generator_autosave_pending = Some(value);
        // Replacing the task drops (cancels) the previous debounce.
        self._generator_autosave_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            let _ = this.update(cx, |this, cx| this.save_generator_config(cx));
        }));
    }

    fn load_generator_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generator_pending_source_type = None;
        self.generator_config_error = None;
        self.generator_busy = None;
        let config = self
            .node_uuid()
            .and_then(|node_id| self.fleet.get_generator_config(node_id).ok().flatten());
        match config {
            Some(config) => {
                let stored = serde_json::from_str(&config.config_json)
                    .unwrap_or_else(|_| serde_json::Value::Object(serde_json::Map::new()));
                self.generator_data_source_type = Some(config.data_source_type.clone());
                self.generator_last_status = config.last_refresh_status;
                self.generator_last_error = config.last_refresh_error;
                self.build_generator_fields(&config.data_source_type, &stored, window, cx);
                // Compare against the form's own rendering of the stored
                // config, so a round trip alone never reads as dirty.
                self.generator_saved_config = Some(self.generator_config_value(cx));
                let dest_text = config
                    .accept_destination_node_id
                    .map(|id| id.to_string())
                    .unwrap_or_default();
                self.generator_accept_destination_input.update(cx, |input, cx| {
                    input.set_value(dest_text, window, cx);
                });
                self.generator_accept_destination_saved =
                    config.accept_destination_node_id.map(|id| id.to_string());
                self.refresh_accept_destination_hints(cx);
                self.generator_accept_capabilities = config.accept_capabilities.clone();
                self.generator_accept_capabilities_saved = config.accept_capabilities;
                self.generator_accept_error = None;
            }
            None => {
                self.generator_data_source_type = None;
                self.generator_last_status = None;
                self.generator_last_error = None;
                self.generator_fields.clear();
                self.generator_extra_config.clear();
                self.generator_invalid_fields.clear();
                self.generator_saved_config = None;
                self.generator_blank_config = None;
                self.generator_accept_destination_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                });
                self.generator_accept_destination_saved = None;
                self.refresh_accept_destination_hints(cx);
                self.generator_accept_capabilities.clear();
                self.generator_accept_capabilities_saved.clear();
                self.generator_accept_error = None;
                self.clear_linear_state();
            }
        }
        self.clamp_focus_index();
    }

    fn reload_generator_status(&mut self) {
        let Some(node_id) = self.node_uuid() else {
            return;
        };
        if let Ok(Some(config)) = self.fleet.get_generator_config(node_id) {
            self.generator_last_status = config.last_refresh_status;
            self.generator_last_error = config.last_refresh_error;
        }
    }

    fn load_linear_state(&mut self) {
        use tod_integration::LinearDataSource;

        // Load introspection cache
        let data_root = self.paths.data_root();
        let linear_ds = LinearDataSource::with_data_root(data_root.to_path_buf());
        self.linear_introspection_cache = linear_ds.get_cached_introspection();

        // Calculate cache age if it exists
        if self.linear_introspection_cache.is_some() {
            let cache_path = data_root.join("linear_introspection_cache.json");
            if let Ok(metadata) = std::fs::metadata(&cache_path) {
                if let Ok(modified) = metadata.modified() {
                    if let Ok(elapsed) = modified.elapsed() {
                        let days = elapsed.as_secs() / 86400;
                        self.linear_introspection_age = if days == 0 {
                            Some("Today".to_string())
                        } else if days == 1 {
                            Some("1 day ago".to_string())
                        } else {
                            Some(format!("{} days ago", days))
                        };
                    }
                }
            }
        }

        // Load presets
        self.linear_presets =
            tod_integration::load_presets(data_root).unwrap_or_else(|_| Vec::new());

        // Check credential status
        self.linear_credential_status = Some(match self.node_uuid() {
            Some(node) => match tod_store::environment::linear_api_key_for(&self.fleet, node) {
                Ok(Some(_)) => Ok(()),
                Ok(None) => Err("Linear API key not set".to_string()),
                Err(err) => Err(format!("Linear API key unreadable: {err:#}")),
            },
            None => Err("Linear API key not set".to_string()),
        });
    }

    fn clear_linear_state(&mut self) {
        self.linear_introspection_cache = None;
        self.linear_introspection_age = None;
        self.linear_introspection_fetching = false;
        self.linear_introspection_error = None;
        self.linear_credential_status = None;
        self.linear_presets.clear();
        self.linear_selected_preset = None;
        self.linear_preset_action = None;
        self.linear_preset_baseline = None;
        self.linear_filter_passthrough.clear();
        self.filter_editor.pending = Some(String::new());
        self.sort_editor.pending = Some(String::new());
    }

    fn trigger_linear_introspection_fetch(&mut self, cx: &mut Context<Self>) {
        if self.linear_introspection_fetching {
            return;
        }

        let data_root = self.paths.data_root().to_path_buf();
        let fleet = self.fleet.clone();
        let node = self.node_uuid();

        self.linear_introspection_fetching = true;
        self.linear_introspection_error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result: Result<(), String> = cx
                .background_executor()
                .spawn(async move {
                    let Some(node) = node else {
                        return Err("Linear API key not configured".to_string());
                    };
                    let api_key = tod_store::environment::linear_api_key_for(&fleet, node)
                        .map_err(|err| format!("Linear API key unreadable: {err:#}"))?
                        .ok_or_else(|| "Linear API key not configured".to_string())?;

                    use tod_integration::LinearDataSource;
                    let ds = LinearDataSource::with_data_root(data_root.clone());

                    // Fetch fresh introspection and update cache
                    ds.fetch_and_cache_introspection(&api_key)
                        .map(|_| ())
                        .map_err(|e| format!("Failed to fetch introspection: {}", e))
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                this.linear_introspection_fetching = false;
                match result {
                    Ok(()) => {
                        // Re-read the filters against the new schema, which
                        // may let the query write ones it had to carry.
                        let was_dirty = this.generator_dirty(cx);
                        let was_blank = this.generator_blank_config.as_ref()
                            == Some(&this.generator_config_value(cx));
                        let filters = this.linear_filter_config(cx);
                        this.load_linear_state();
                        this.initialize_linear_filter_values(filters);
                        if !was_dirty {
                            this.generator_saved_config = Some(this.generator_config_value(cx));
                        }
                        if was_blank {
                            this.generator_blank_config = Some(this.generator_config_value(cx));
                        }
                        this.clamp_focus_index();
                        this.linear_introspection_error = None;
                    }
                    Err(e) => {
                        this.linear_introspection_error = Some(e);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Copy a preset's filters into the form. The preset itself is left
    /// alone: later edits change only this generator's config.
    fn load_linear_preset(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(filters) = self
            .linear_presets
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.filters.clone())
        else {
            return;
        };
        // A preset is a whole filter set: it replaces the form's.
        self.initialize_linear_filter_values(filters);
        self.clamp_focus_index();
        self.linear_selected_preset = Some(name);
        self.linear_preset_baseline = Some(self.linear_filter_config(cx));
        self.linear_preset_action = None;
        cx.notify();
    }

    fn linear_preset_modified(&self, cx: &App) -> bool {
        self.linear_preset_baseline
            .as_ref()
            .is_some_and(|baseline| *baseline != self.linear_filter_config(cx))
    }

    /// Write the form's filters over the loaded preset: the only way an edit
    /// reaches a preset.
    fn overwrite_linear_preset(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.linear_selected_preset.clone() else {
            return;
        };
        let data_root = self.paths.data_root().to_path_buf();
        let filters = self.linear_filter_config(cx);
        match tod_integration::save_preset(&data_root, &name, &filters) {
            Err(e) => self.generator_config_error = Some(format!("Failed to save preset: {e}")),
            Ok(()) => {
                self.linear_presets = tod_integration::load_presets(&data_root).unwrap_or_default();
                self.linear_preset_baseline = Some(filters);
            }
        }
        cx.notify();
    }

    fn delete_linear_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.linear_selected_preset.clone() else {
            return;
        };
        let view = cx.entity().downgrade();
        let data_root = self.paths.data_root().to_path_buf();
        confirm_toast(
            window,
            cx,
            format!("Delete '{name}'?"),
            "The preset is removed. The filters in this form stay as they are.",
            move |_window, cx| {
                let _ = view.update(cx, |this, cx| {
                    match tod_integration::delete_preset(&data_root, &name) {
                        Err(e) => {
                            this.generator_config_error =
                                Some(format!("Failed to delete preset: {e}"));
                        }
                        Ok(_) => {
                            this.linear_presets =
                                tod_integration::load_presets(&data_root).unwrap_or_default();
                            this.linear_selected_preset = None;
                            this.linear_preset_baseline = None;
                        }
                    }
                    cx.notify();
                });
            },
            |_, _| {},
        );
    }

    fn start_linear_preset_action(
        &mut self,
        action: LinearPresetAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = match action {
            LinearPresetAction::SaveAs => String::new(),
            LinearPresetAction::Rename => self.linear_selected_preset.clone().unwrap_or_default(),
        };
        self.linear_preset_name_input.update(cx, |input, cx| {
            input.set_value(initial, window, cx);
        });
        self.linear_preset_action = Some(action);
        cx.notify();
    }

    /// Rebuild the filter from `stored` — a config's filter keys, or a
    /// preset: its query, and-ed with a query for each other `IssueFilter`
    /// key the language can write. The rest stays in
    /// `linear_filter_passthrough` so a save never drops it.
    fn initialize_linear_filter_values(
        &mut self,
        mut stored: serde_json::Map<String, serde_json::Value>,
    ) {
        tod_integration::migrate_legacy_filter_keys(&mut stored);
        stored.retain(|_, value| !value.is_null());
        if matches!(
            self.editing,
            Some(TaskEditField::LinearQuery | TaskEditField::LinearSort)
        ) {
            self.editing = None;
        }

        let fields = linear_query::fields(self.linear_introspection_cache.as_ref());
        let mut parts: Vec<String> = stored
            .remove(linear_query::QUERY_KEY)
            .and_then(|query| query.as_str().map(|q| q.trim().to_string()))
            .filter(|query| !query.is_empty())
            .into_iter()
            .collect();
        let keys: Vec<String> = stored.keys().cloned().collect();
        for key in keys {
            if let Some(query) = linear_query::decompile_entry(&key, &stored[&key], &fields)
                .filter(|query| !query.is_empty())
            {
                stored.remove(&key);
                parts.push(query);
            }
        }
        let query = if parts.len() == 1 {
            parts.pop().unwrap_or_default()
        } else {
            let grouped: Vec<String> = parts
                .into_iter()
                .map(|part| match linear_query::parse(&part, &fields) {
                    Ok(Some(linear_query::Expr::Or(_))) => format!("({part})"),
                    _ => part,
                })
                .collect();
            grouped.join(" AND ")
        };
        self.filter_editor.pending = Some(query);
        self.linear_filter_passthrough = stored;
    }

    fn editor(&self, kind: QueryKind) -> &QueryEditor {
        match kind {
            QueryKind::Filter => &self.filter_editor,
            QueryKind::Sort => &self.sort_editor,
        }
    }

    fn editor_mut(&mut self, kind: QueryKind) -> &mut QueryEditor {
        match kind {
            QueryKind::Filter => &mut self.filter_editor,
            QueryKind::Sort => &mut self.sort_editor,
        }
    }

    /// The filter query as typed (or as loaded, until render puts it in the input).
    fn linear_query_text(&self, cx: &App) -> String {
        self.filter_editor.text(cx)
    }

    /// Why the query does not parse, if it does not.
    fn linear_query_error(&self, cx: &App) -> Option<linear_query::QueryError> {
        if !self
            .generator_fields
            .iter()
            .any(GeneratorConfigField::is_linear_filters)
        {
            return None;
        }
        let fields = linear_query::fields(self.linear_introspection_cache.as_ref());
        linear_query::parse(&self.linear_query_text(cx), &fields).err()
    }

    /// Why the sort does not parse, if it does not.
    fn sort_query_error(&self, cx: &App) -> Option<linear_sort::SortError> {
        if !self
            .generator_fields
            .iter()
            .any(GeneratorConfigField::is_linear_sort)
        {
            return None;
        }
        linear_sort::parse(&self.sort_editor.text(cx)).err()
    }

    /// Recompute the dropdown when the text or the cursor moved.
    fn refresh_query_completion(&mut self, kind: QueryKind, cx: &mut Context<Self>) {
        let input = self.editor(kind).input.read(cx);
        let at = (input.text().to_string(), input.cursor());
        if at == self.editor(kind).completed_at {
            return;
        }
        let completion = match kind {
            QueryKind::Filter => {
                let cache = self.linear_introspection_cache.as_ref();
                let fields = linear_query::fields(cache);
                linear_query::complete(&at.0, at.1, &fields, cache)
            }
            QueryKind::Sort => linear_sort::complete(&at.0, at.1),
        };
        let editor = self.editor_mut(kind);
        editor.completion = completion;
        editor.completed_at = at;
        editor.highlight = None;
        editor.scroll.scroll_to_item(0);
        cx.notify();
    }

    fn query_dropdown_open(&self, kind: QueryKind) -> bool {
        let editor = self.editor(kind);
        self.field_editing(kind.field())
            && !editor.dismissed
            && !editor.completion.items.is_empty()
    }

    /// The suggestion Enter takes: the highlighted one, else the first when
    /// the completion preselects.
    fn query_chosen(&self, kind: QueryKind) -> Option<usize> {
        let editor = self.editor(kind);
        editor
            .highlight
            .or(editor.completion.preselect.then_some(0))
    }

    /// Show the dropdown again after Escape hid it (Down, Ctrl+Space).
    fn reopen_query_dropdown(&mut self, kind: QueryKind, cx: &mut Context<Self>) {
        if self.editor(kind).dismissed {
            self.editor_mut(kind).dismissed = false;
            cx.notify();
        }
    }

    fn move_query_highlight(&mut self, kind: QueryKind, delta: isize, cx: &mut Context<Self>) {
        if !self.query_dropdown_open(kind) {
            if delta > 0 && self.editor(kind).dismissed {
                self.reopen_query_dropdown(kind, cx);
            } else {
                // Nothing to move through: the arrow moves the cursor.
                cx.propagate();
            }
            return;
        }
        let len = self.editor(kind).completion.items.len() as isize;
        let next = match self.query_chosen(kind) {
            Some(current) => (current as isize + delta).rem_euclid(len),
            None if delta > 0 => 0,
            None => len - 1,
        } as usize;
        let editor = self.editor_mut(kind);
        editor.highlight = Some(next);
        editor.scroll.scroll_to_item(next);
        cx.notify();
    }

    fn accept_query_suggestion(
        &mut self,
        kind: QueryKind,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = input_text(&self.editor(kind).input, cx);
        let Some((query, cursor)) = self.editor(kind).completion.apply(&text, index) else {
            return;
        };
        let head = &query[..cursor];
        let row = head.matches('\n').count() as u32;
        let column = head.rsplit('\n').next().unwrap_or_default().chars().count() as u32;
        self.editor(kind).input.update(cx, |input, cx| {
            input.replace_all(query, window, cx);
            input.set_cursor_position(
                gpui_component::input::Position::new(row, column),
                window,
                cx,
            );
        });
        self.editor_mut(kind).dismissed = false;
        self.refresh_query_completion(kind, cx);
    }

    fn query_accept(&mut self, kind: QueryKind, window: &mut Window, cx: &mut Context<Self>) {
        match self
            .query_chosen(kind)
            .filter(|_| self.query_dropdown_open(kind))
        {
            Some(index) => self.accept_query_suggestion(kind, index, window, cx),
            None => self.exit_edit(window, cx),
        }
    }

    fn query_tab(&mut self, kind: QueryKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.query_dropdown_open(kind) {
            let index = self.query_chosen(kind).unwrap_or(0);
            self.accept_query_suggestion(kind, index, window, cx);
        }
    }

    fn query_escape(&mut self, kind: QueryKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.query_dropdown_open(kind) {
            self.editor_mut(kind).dismissed = true;
            cx.notify();
        } else {
            self.exit_edit(window, cx);
        }
    }

    fn confirm_linear_preset_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.linear_preset_action.clone() else {
            return;
        };

        let preset_name = input_text(&self.linear_preset_name_input, cx);
        let preset_name = preset_name.trim().to_string();
        if preset_name.is_empty() {
            self.linear_preset_action = None;
            cx.notify();
            return;
        }

        let data_root = self.paths.data_root().to_path_buf();

        match action {
            LinearPresetAction::SaveAs => {
                // Check for overwrite
                let exists = self
                    .linear_presets
                    .iter()
                    .any(|p| p.name.to_lowercase() == preset_name.to_lowercase());
                if exists {
                    // Show confirmation toast for overwrite
                    let view = cx.entity().downgrade();
                    let view_cancel = view.clone();
                    let preset_name_clone = preset_name.clone();
                    let data_root_clone = data_root.clone();
                    confirm_toast(
                        window,
                        cx,
                        format!("Overwrite '{}'?", preset_name),
                        format!(
                            "A preset named '{}' already exists. Overwrite it?",
                            preset_name
                        ),
                        move |_window, cx| {
                            // User confirmed - save the preset
                            let _ = view.update(cx, |this, _cx| {
                                let filters = this.linear_filter_config(_cx);
                                if let Err(e) = tod_integration::save_preset(
                                    &data_root_clone,
                                    &preset_name_clone,
                                    &filters,
                                ) {
                                    this.generator_config_error =
                                        Some(format!("Failed to save preset: {}", e));
                                } else {
                                    this.linear_presets =
                                        tod_integration::load_presets(&data_root_clone)
                                            .unwrap_or_default();
                                    this.linear_selected_preset = Some(preset_name_clone.clone());
                                    this.linear_preset_baseline = Some(filters);
                                }
                                this.linear_preset_action = None;
                            });
                        },
                        move |_window, cx| {
                            // User cancelled - just clear the action
                            let _ = view_cancel.update(cx, |this, _cx| {
                                this.linear_preset_action = None;
                            });
                        },
                    );
                    return; // Don't clear action yet - confirmation will do it
                }

                // No overwrite - save directly
                let filters = self.linear_filter_config(cx);

                if let Err(e) = tod_integration::save_preset(&data_root, &preset_name, &filters) {
                    self.generator_config_error = Some(format!("Failed to save preset: {}", e));
                } else {
                    self.linear_presets =
                        tod_integration::load_presets(&data_root).unwrap_or_default();
                    self.linear_selected_preset = Some(preset_name);
                    self.linear_preset_baseline = Some(filters);
                }
            }
            LinearPresetAction::Rename => {
                let Some(ref old_name) = self.linear_selected_preset else {
                    self.linear_preset_action = None;
                    cx.notify();
                    return;
                };

                if let Err(e) = tod_integration::rename_preset(&data_root, old_name, &preset_name) {
                    self.generator_config_error = Some(format!("Failed to rename preset: {}", e));
                } else {
                    self.linear_presets =
                        tod_integration::load_presets(&data_root).unwrap_or_default();
                    self.linear_selected_preset = Some(preset_name);
                }
            }
        }

        self.linear_preset_name_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.linear_preset_action = None;
        cx.notify();
    }

    /// Every filter the config should hold: the query, and what it could
    /// only carry through.
    fn linear_filter_config(&self, cx: &App) -> serde_json::Map<String, serde_json::Value> {
        let mut filters = self.linear_filter_passthrough.clone();
        let query = self.linear_query_text(cx).trim().to_string();
        if !query.is_empty() {
            filters.insert(
                linear_query::QUERY_KEY.to_string(),
                serde_json::Value::String(query),
            );
        }
        filters
    }

    fn select_generator_data_source(
        &mut self,
        data_source_type: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.generator_data_source_type.is_some()
            || self.generator_pending_source_type.as_deref() == Some(data_source_type.as_str())
        {
            return;
        }
        self.generator_config_error = None;
        self.build_generator_fields(
            &data_source_type,
            &serde_json::Value::Object(serde_json::Map::new()),
            window,
            cx,
        );
        self.generator_pending_source_type = Some(data_source_type);
        self.generator_blank_config = Some(self.generator_config_value(cx));
        self.clamp_focus_index();
        cx.notify();
    }

    /// Keyboard equivalent of clicking through the data-source buttons.
    fn cycle_generator_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.generator_data_source_type.is_some() {
            return;
        }
        let sources = tod_core::generator::available_data_sources();
        let options: Vec<&str> = sources.iter().map(|(key, _, _)| *key).collect();
        let next = cycle_option(self.generator_pending_source_type.as_deref(), &options)
            .or_else(|| options.first().map(|key| (*key).to_string()));
        let Some(next) = next else {
            return;
        };
        self.generator_pending_source_type = None;
        self.select_generator_data_source(next, window, cx);
    }

    fn cycle_generator_field(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(field) = self.generator_fields.get_mut(index) else {
            return;
        };
        let is_linear_filters = field.is_linear_filters();
        match field.schema.field_type.clone() {
            ConfigFieldType::Boolean => field.toggle = !field.toggle,
            ConfigFieldType::Select { options } => {
                let choices: Vec<&str> = options.iter().map(String::as_str).collect();
                let next = cycle_option(field.choice.as_deref(), &choices);
                field.choice = match next {
                    None if field.schema.required => options.first().cloned(),
                    next => next,
                };
            }
            ConfigFieldType::Text | ConfigFieldType::TextArea => return,
            ConfigFieldType::Custom { .. } => {
                // The filter form's own stop: its one action is the schema
                // re-fetch, without which the form has no fields.
                if is_linear_filters {
                    self.trigger_linear_introspection_fetch(cx);
                }
                return;
            }
        }
        self.generator_invalid_fields.remove(&index);
        cx.notify();
    }

    /// Persist the form, from the debounced autosave. Validation
    /// runs here, and the store write plus the refresh a changed config is
    /// owed run on the background executor so the UI stays responsive
    /// throughout.
    fn save_generator_config(&mut self, cx: &mut Context<Self>) {
        if self.generator_busy.is_some() {
            return;
        }
        let Some(node_id) = self.node_uuid() else {
            return;
        };
        let Some(data_source_type) = self.generator_source_key() else {
            return;
        };

        let missing: HashSet<usize> = self
            .generator_fields
            .iter()
            .enumerate()
            .filter(|(_, field)| field.schema.required && field.text_value(cx).is_empty())
            .map(|(index, _)| index)
            .collect();
        if !missing.is_empty() {
            let labels = self
                .generator_fields
                .iter()
                .enumerate()
                .filter(|(index, _)| missing.contains(index))
                .map(|(_, field)| field.schema.label.clone())
                .collect::<Vec<_>>()
                .join(", ");
            self.generator_config_error = Some(format!("Fill in required fields: {labels}"));
            self.generator_invalid_fields = missing;
            cx.notify();
            return;
        }

        if let Some(error) = self.linear_query_error(cx) {
            self.generator_config_error = Some(format!("Filter query: {error}"));
            cx.notify();
            return;
        }
        if let Some(error) = self.sort_query_error(cx) {
            self.generator_config_error = Some(format!("Sort: {error}"));
            cx.notify();
            return;
        }

        let config_json = self.generator_config_value(cx).to_string();
        self.generator_invalid_fields.clear();
        self.generator_config_error = None;
        self.generator_busy = Some("Saving…".into());
        cx.notify();

        let fleet = self.fleet.clone();
        let source_for_task = data_source_type.clone();
        cx.spawn(async move |this, cx| {
            // `bool`: the save landed but its refresh stopped for want of
            // the Linear API key, which the panel turns into a prompt below.
            let result: Result<bool, String> = cx
                .background_spawn(async move {
                    let refresh_due = tod_core::generator::save_generator_config(
                        &fleet,
                        node_id,
                        &source_for_task,
                        &config_json,
                    )?;
                    if !refresh_due {
                        return Ok(false);
                    }
                    // The save already succeeded; any other failed refresh
                    // is recorded on the generator's refresh status instead.
                    match tod_core::generator::refresh_generator(&fleet, node_id) {
                        Err(err) => Ok(err.needs_linear_api_key()),
                        Ok(_) => Ok(false),
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                // The panel may have moved to another node while this ran; the
                // store write still stands, but none of the view state below
                // belongs to whatever is open now.
                if this.node_uuid() != Some(node_id) {
                    let _ = this.fleet.reload_if_stale();
                    this.notify_changed(cx);
                    return;
                }
                this.generator_busy = None;
                match result {
                    Ok(needs_credentials) => {
                        this.generator_data_source_type = Some(data_source_type);
                        this.generator_pending_source_type = None;
                        this.generator_config_error = None;
                        let _ = this.fleet.reload_if_stale();
                        this.reload_generator_status();
                        this.generator_saved_config = Some(this.generator_config_value(cx));
                        this.clamp_focus_index();
                        this.notify_changed(cx);
                        if needs_credentials {
                            cx.emit(TaskEditEvent::LinearCredentialsRequired);
                        }
                    }
                    Err(err) => {
                        this.generator_config_error = Some(err);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn toggle_accept_capability(&mut self, cap: Capability, cx: &mut Context<Self>) {
        if let Some(pos) = self
            .generator_accept_capabilities
            .iter()
            .position(|c| *c == cap)
        {
            self.generator_accept_capabilities.remove(pos);
        } else {
            self.generator_accept_capabilities.push(cap);
        }
        cx.notify();
    }

    /// Resolve a node slug (as the user types it) to its id, for the
    /// quick-accept destination field. Trimmed; empty clears the
    /// destination.
    fn resolve_accept_destination(&self, cx: &App) -> Result<Option<uuid::Uuid>, String> {
        let slug = input_text(&self.generator_accept_destination_input, cx)
            .trim()
            .to_string();
        if slug.is_empty() {
            return Ok(None);
        }
        if let Ok(id) = uuid::Uuid::parse_str(&slug) {
            return Ok(Some(id));
        }
        let found = self
            .fleet
            .read(|conn| tod_store::outline::repos::NodeRepo::new(conn).get_by_slug(&slug))
            .map_err(|err| err.to_string())?;
        match found {
            Some(node) => Ok(Some(node.id)),
            None => Err(format!("No node with slug \"{slug}\"")),
        }
    }

    /// Recompute the destination field's title and suggestions from what is
    /// typed. Text naming a node (slug or id) shows that node's title; any
    /// other text is fuzzy-matched against every node's title and slug, with
    /// the node tree's own matcher.
    fn refresh_accept_destination_hints(&mut self, cx: &mut Context<Self>) {
        let text = input_text(&self.generator_accept_destination_input, cx)
            .trim()
            .to_string();
        self.generator_accept_destination_title = None;
        self.generator_accept_destination_suggestions.clear();
        self.generator_accept_files_inherited_from = self
            .resolve_accept_destination(cx)
            .ok()
            .flatten()
            .and_then(|id| {
                self.fleet
                    .read(|conn| {
                        tod_store::outline::mutations::inherited_capability_source(
                            conn,
                            id,
                            Capability::Files,
                        )
                    })
                    .ok()
                    .flatten()
            });
        if text.is_empty() {
            cx.notify();
            return;
        }
        let nodes = self
            .fleet
            .read(|conn| tod_store::outline::repos::NodeRepo::new(conn).list_all())
            .unwrap_or_default();
        let exact = nodes.iter().find(|node| {
            node.slug.eq_ignore_ascii_case(&text) || node.id.to_string().eq_ignore_ascii_case(&text)
        });
        if let Some(node) = exact {
            self.generator_accept_destination_title = Some(node.display_title());
        } else {
            let mut scored: Vec<(i32, &tod_store::outline::Node)> = nodes
                .iter()
                .filter_map(|node| {
                    let by_title = tod_core::fuzzy::fuzzy_score(&node.display_title(), &text);
                    let by_slug = tod_core::fuzzy::fuzzy_score(&node.slug, &text);
                    by_title.into_iter().chain(by_slug).max().map(|s| (s, node))
                })
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0));
            self.generator_accept_destination_suggestions = scored
                .into_iter()
                .take(8)
                .map(|(_, node)| (node.slug.clone(), node.display_title()))
                .collect();
        }
        cx.notify();
    }

    /// Choose a suggested node: its slug goes into the field.
    fn accept_destination_suggestion(
        &mut self,
        slug: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.generator_accept_destination_input
            .update(cx, |input, cx| input.set_value(slug, window, cx));
        self.refresh_accept_destination_hints(cx);
        // Choosing a node finishes the field, so it saves now.
        self.exit_edit(window, cx);
    }

    /// Save the quick-accept destination and capabilities. Both are optional
    /// — clearing the destination field turns accept back off for this
    /// generator.
    fn save_generator_accept_config(&mut self, cx: &mut Context<Self>) {
        if self.generator_accept_busy {
            return;
        }
        let Some(node_id) = self.node_uuid() else {
            return;
        };
        let destination_text = input_text(&self.generator_accept_destination_input, cx)
            .trim()
            .to_string();
        let destination_node_id = match self.resolve_accept_destination(cx) {
            Ok(id) => id,
            Err(err) => {
                self.generator_accept_error = Some(err);
                cx.notify();
                return;
            }
        };
        self.generator_accept_error = None;
        self.generator_accept_busy = true;
        cx.notify();

        let capabilities = self.generator_accept_capabilities.clone();
        let fleet = self.fleet.clone();
        let sent = capabilities.clone();
        crate::ui::off_thread::off_thread(
            cx,
            move || {
                fleet
                    .enqueue_outline(OutlineMutation::SetGeneratorAcceptConfig {
                        node_id,
                        destination_node_id,
                        capabilities: sent,
                    })
                    .map_err(|err| err.to_string())?;
                fleet.writer().flush().map_err(|err| err.to_string())
            },
            move |this, result, cx| {
                this.generator_accept_busy = false;
                if let Err(err) = result {
                    this.generator_accept_error = Some(err);
                    cx.notify();
                    return;
                }
                this.generator_accept_destination_saved = Some(destination_text);
                this.generator_accept_capabilities_saved = capabilities;
                this.notify_changed(cx);
            },
        );
    }

    /// Quick-accept edits save themselves after a short pause, like the
    /// data-source config above them.
    fn schedule_generator_accept_autosave(&mut self, cx: &mut Context<Self>) {
        const DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(500);
        let form = (
            input_text(&self.generator_accept_destination_input, cx)
                .trim()
                .to_string(),
            self.generator_accept_capabilities.clone(),
        );
        let saved_destination = self
            .generator_accept_destination_saved
            .clone()
            .unwrap_or_default();
        if self.generator_data_source_type.is_none()
            || (form.0 == saved_destination && form.1 == self.generator_accept_capabilities_saved)
        {
            self.generator_accept_autosave_pending = None;
            self._generator_accept_autosave_task = None;
            return;
        }
        // The destination is validated (it must name a node), so it is saved
        // when the user is done with the field, never mid-typing.
        if self.editing == Some(TaskEditField::GeneratorAcceptDestination)
            && form.0 != saved_destination
        {
            self._generator_accept_autosave_task = None;
            self.generator_accept_autosave_pending = None;
            return;
        }
        if self.generator_accept_autosave_pending.as_ref() == Some(&form) {
            return;
        }
        self.generator_accept_autosave_pending = Some(form);
        // Replacing the task drops (cancels) the previous debounce.
        self._generator_accept_autosave_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            let _ = this.update(cx, |this, cx| this.save_generator_accept_config(cx));
        }));
    }

    /// Fetch from the configured data source on the background executor. The
    /// tree shows the generator as "refreshing…" meanwhile, and the user can
    /// keep working.
    fn refresh_generator_now(&mut self, cx: &mut Context<Self>) {
        if self.generator_busy.is_some() || self.generator_data_source_type.is_none() {
            return;
        }
        let Some(node_id) = self.node_uuid() else {
            return;
        };
        self.generator_busy = Some("Refreshing…".into());
        self.generator_config_error = None;
        cx.notify();

        let fleet = self.fleet.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(
                    async move { tod_core::generator::refresh_generator(&fleet, node_id) },
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                let _ = this.fleet.reload_if_stale();
                if this.node_uuid() != Some(node_id) {
                    // Still surface the failure, just not against a node this
                    // panel is no longer showing.
                    this.notify_changed(cx);
                    return;
                }
                this.generator_busy = None;
                this.reload_generator_status();
                match result {
                    Ok(_) => {}
                    // Nothing was fetched and there is a key to collect, so
                    // ask for it rather than leaving the user with an error
                    // and nowhere to enter one.
                    Err(err) if err.needs_linear_api_key() => {
                        cx.emit(TaskEditEvent::LinearCredentialsRequired);
                    }
                    Err(err) => {
                        this.pending_toast = Some(format!("Refresh failed: {err}"));
                    }
                }
                this.notify_changed(cx);
            });
        })
        .detach();
    }

    /// Enabling Files here overrides an ancestor's: a worktree or sandbox
    /// made for this node or one below from the ancestor's settings is
    /// removed first.
    fn enable_capability(&mut self, cap: Capability, window: &mut Window, cx: &mut Context<Self>) {
        if cap == Capability::Files
            && !self.capabilities.contains(&cap)
            && let Some(node) = self.task_id()
        {
            let affected: Vec<_> = locations_affected_by(&self.fleet, &node)
                .unwrap_or_default()
                .into_iter()
                .filter(|a| a.location.source_node_id != node)
                .collect();
            if !affected.is_empty() {
                self.guard_files_change(
                    affected,
                    "Give this node Files of its own?".into(),
                    "These were made from an ancestor's Files settings, which this node's own \
                     would replace. They are removed first (each branch is pushed before it \
                     goes)."
                        .into(),
                    "Remove and enable",
                    move |this, window, cx| this.enable_capability_now(cap, window, cx),
                    cx,
                );
                return;
            }
        }
        self.enable_capability_now(cap, window, cx);
    }

    fn enable_capability_now(
        &mut self,
        cap: Capability,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(node_id) = self.node_uuid() else {
            return;
        };
        if self.capabilities.contains(&cap) {
            return;
        }
        if cap == Capability::Generator {
            if self.capabilities.contains(&Capability::Lifecycle) {
                self.pending_toast =
                    Some("Generator cannot be enabled while Lifecycle is enabled".into());
                cx.notify();
                return;
            }
            match self.fleet.node_has_children(node_id) {
                Ok(true) => {
                    self.pending_toast =
                        Some("Generator cannot be enabled on a node with children".into());
                    cx.notify();
                    return;
                }
                Err(err) => {
                    self.pending_toast = Some(format!("Failed to check children: {err}"));
                    cx.notify();
                    return;
                }
                Ok(false) => {}
            }
        }
        if cap == Capability::Lifecycle && self.capabilities.contains(&Capability::Generator) {
            self.pending_toast =
                Some("Lifecycle cannot be enabled while Generator is enabled".into());
            cx.notify();
            return;
        }
        // Files turned on here start from the location the node already
        // works from (an ancestor's), so enabling it changes nothing.
        let inherited_place = (cap == Capability::Files)
            .then(|| self.resolved_files.as_ref().and_then(|files| files.place_id.clone()))
            .flatten();
        let fleet = self.fleet.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    fleet
                        .enqueue_outline(OutlineMutation::EnableCapabilities {
                            node_id,
                            capabilities: vec![cap],
                        })
                        .map_err(|err| format!("Failed to enable {}: {err}", cap.label()))?;
                    if let Some(place_id) = inherited_place {
                        fleet
                            .enqueue(FleetMutation::SetNodeFilesPlace {
                                node_id: node_id.to_string(),
                                place_id: Some(place_id),
                            })
                            .map_err(|err| format!("Failed to pick the location: {err}"))?;
                    }
                    fleet
                        .writer()
                        .flush()
                        .map_err(|_| format!("Failed to save {} capability", cap.label()))?;
                    let _ = fleet.reload_if_stale();
                    Ok::<(), String>(())
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_enable_capability(cap, result, window, cx)
            });
        })
        .detach();
    }

    fn finish_enable_capability(
        &mut self,
        cap: Capability,
        result: Result<(), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(message) = result {
            self.pending_toast = Some(message);
            cx.notify();
            return;
        }
        self.capabilities.insert(cap);
        self.load_action_capabilities();
        if let Some(task_id) = self.task_id() {
            if let Ok(Some(task)) = self.fleet.get_node(&task_id) {
                self.loaded_lifecycle = task.lifecycle.clone();
            }
            self.load_obligation_counts(&task_id);
        }
        if cap == Capability::Generator {
            self.load_generator_config(window, cx);
        }
        self.notify_changed(cx);
    }

    fn request_disable_capability(
        &mut self,
        cap: Capability,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.capabilities.contains(&cap) {
            return;
        }
        if cap == Capability::Files
            && let Some(node) = self.task_id()
        {
            let affected: Vec<_> = locations_affected_by(&self.fleet, &node)
                .unwrap_or_default()
                .into_iter()
                .filter(|a| a.location.source_node_id == node)
                .collect();
            if !affected.is_empty() {
                self.guard_files_change(
                    affected,
                    "Disable Files?".into(),
                    format!(
                        "These were made from this node's Files settings, and are removed first \
                         (each branch is pushed before it goes). {}",
                        cap.disable_warning()
                    ),
                    "Remove and disable",
                    move |this, window, cx| this.disable_capability(cap, window, cx),
                    cx,
                );
                return;
            }
        }
        if matches!(cap, Capability::Agent | Capability::Files) {
            if let Some(task_id) = self.task_id() {
                match self.fleet.capability_disable_blocker(&task_id, cap) {
                    Ok(Some(reason)) => {
                        self.pending_toast = Some(reason);
                        cx.notify();
                        return;
                    }
                    Ok(None) => {}
                    Err(err) => {
                        self.pending_toast =
                            Some(format!("Failed to check {}: {err}", cap.label()));
                        cx.notify();
                        return;
                    }
                }
            }
        }
        // For Generator capability, only show confirmation if the node has children.
        if cap == Capability::Generator {
            if let Some(node_id) = self.node_uuid() {
                match self.fleet.node_has_children(node_id) {
                    Ok(false) => {
                        // No children, disable directly without confirmation.
                        self.disable_capability(cap, window, cx);
                        return;
                    }
                    Ok(true) => {
                        // Has children, show confirmation toast below.
                    }
                    Err(err) => {
                        self.pending_toast = Some(format!("Failed to check children: {err}"));
                        cx.notify();
                        return;
                    }
                }
            }
        }
        let view = cx.entity().downgrade();
        let title = format!("Disable {}?", cap.label());
        let message = cap.disable_warning().to_string();
        confirm_toast(
            window,
            cx,
            title,
            message,
            move |window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.disable_capability(cap, window, cx);
                });
            },
            |_window, _cx| {},
        );
    }

    fn disable_capability(&mut self, cap: Capability, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node_id) = self.node_uuid() else {
            return;
        };
        let fleet = self.fleet.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    fleet
                        .enqueue_outline(OutlineMutation::DisableCapability {
                            node_id,
                            capability: cap,
                        })
                        .map_err(|err| format!("Failed to disable {}: {err}", cap.label()))?;
                    fleet
                        .writer()
                        .flush()
                        .map_err(|_| format!("Failed to save {} disable", cap.label()))?;
                    let _ = fleet.reload_if_stale();
                    Ok::<(), String>(())
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_disable_capability(cap, result, window, cx)
            });
        })
        .detach();
    }

    fn finish_disable_capability(
        &mut self,
        cap: Capability,
        result: Result<(), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(message) = result {
            self.pending_toast = Some(message);
            cx.notify();
            return;
        }
        self.capabilities.remove(&cap);
        self.load_action_capabilities();
        if let Some(task_id) = self.task_id() {
            if let Ok(Some(task)) = self.fleet.get_node(&task_id) {
                self.loaded_lifecycle = task.lifecycle.clone();
                if cap == Capability::Files {
                    self.loaded_branch.clear();
                    self.branch_input.update(cx, |input, cx| {
                        input.set_value("", window, cx);
                    });
                }
                if cap == Capability::Ticket {
                    self.loaded_ticket = None;
                    self.linear_input.update(cx, |input, cx| {
                        input.set_value("", window, cx);
                    });
                    self.github_pr_input.update(cx, |input, cx| {
                        input.set_value("", window, cx);
                    });
                }
                if cap == Capability::Tags {
                    self.tags.clear();
                }
                if cap == Capability::Generator {
                    self.load_generator_config(window, cx);
                }
            }
            self.load_obligation_counts(&task_id);
        }
        self.notify_changed(cx);
        self.clamp_focus_index();
    }

    fn toggle_capability(&mut self, cap: Capability, window: &mut Window, cx: &mut Context<Self>) {
        if self.capability_enabled(cap) {
            self.request_disable_capability(cap, window, cx);
        } else {
            self.enable_capability(cap, window, cx);
        }
        self.clamp_focus_index();
    }

    fn persist_title(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.task_id() else {
            return;
        };
        let title = input_text(&self.title_input, cx).trim().to_string();
        if title.is_empty() {
            self.pending_toast = Some("Title cannot be empty".into());
            self.pending_title_revert = true;
            cx.notify();
            return;
        }
        if title.len() > TITLE_MAX_LEN {
            self.pending_toast = Some("Title is too long (max 120 characters)".into());
            self.pending_title_revert = true;
            cx.notify();
            return;
        }
        if title == self.loaded_title {
            return;
        }
        if self.title_collides(&id, &title) {
            self.pending_toast = Some("Another task already has this title".into());
            self.pending_title_revert = true;
            cx.notify();
            return;
        }
        if let Err(err) = self.fleet.enqueue(FleetMutation::UpdateTaskTitle {
            id,
            title: title.clone(),
        }) {
            self.pending_toast = Some(format!("Failed to save title: {err}"));
            self.pending_title_revert = true;
            cx.notify();
            return;
        }
        self.loaded_title = title;
    }

    fn queue_linear_import(&mut self, cx: &mut Context<Self>) {
        let value = input_text(&self.linear_input, cx).trim().to_string();
        self.pending_linear_ticket = Some(value);
        cx.notify();
    }

    fn start_linear_import(&mut self, raw_ticket: &str, cx: &mut Context<Self>) {
        let Some(id) = self.task_id() else {
            return;
        };
        let Some(node_id) = self.node_uuid() else {
            return;
        };
        let raw_ticket = raw_ticket.trim();
        let ticket = parse_ticket_reference(raw_ticket);
        self.loaded_ticket = ticket.clone().or_else(|| Some(raw_ticket.to_string()));
        if raw_ticket.is_empty() {
            let _ = self.fleet.enqueue(FleetMutation::UpdateTaskTicket {
                id,
                ticket: None,
            });
            return;
        }
        let Some(ticket) = ticket else {
            let _ = self.fleet.enqueue(FleetMutation::UpdateTaskTicket {
                id,
                ticket: Some(raw_ticket.to_string()),
            });
            return;
        };
        let key = match self.node_uuid() {
            Some(node) => tod_store::environment::linear_api_key_for(&self.fleet, node),
            None => Ok(None),
        };
        let api_key = match key {
            Ok(Some(key)) => key,
            Ok(None) => {
                let _ = self.fleet.enqueue(FleetMutation::UpdateTaskTicket {
                    id,
                    ticket: Some(ticket.clone()),
                });
                self.pending_toast = Some(
                    "Linear API key not configured — linked ticket only; description not imported"
                        .into(),
                );
                cx.notify();
                return;
            }
            Err(err) => {
                let _ = self.fleet.enqueue(FleetMutation::UpdateTaskTicket {
                    id,
                    ticket: Some(ticket.clone()),
                });
                self.pending_toast = Some(format!(
                    "Linear API key unreadable ({err:#}) — linked ticket only; description not imported"
                ));
                cx.notify();
                return;
            }
        };
        self.linear_fetch_generation = self.linear_fetch_generation.wrapping_add(1);
        let generation = self.linear_fetch_generation;
        let tags = tags_with_linear(&self.tags);
        let ticket_for_fetch = ticket.clone();
        self.linear_busy = true;
        cx.notify();
        let entity = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            // `background_spawn`, never a thread we join here: this future runs
            // on the foreground executor, so blocking in it would freeze the UI
            // for the whole round trip.
            let issue = cx
                .background_spawn(async move {
                    tod_store::linear::fetch_issue(&api_key, &ticket_for_fetch)
                        .map_err(|err| err.to_string())
                })
                .await;
            let _ = entity.update(cx, |this, cx| {
                if this.linear_fetch_generation != generation {
                    return;
                }
                this.linear_busy = false;
                this.pending_linear_apply = Some(PendingLinearApply {
                    generation,
                    node_id,
                    ticket,
                    issue,
                    tags,
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_pending_linear_import(
        &mut self,
        pending: PendingLinearApply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.linear_fetch_generation != pending.generation {
            return;
        }
        // The import belongs to the node it was started for. If the panel has
        // since moved on, still write the fetched fields to that node, but
        // leave this node's inputs alone.
        let still_open = self.node_uuid() == Some(pending.node_id);
        match pending.issue {
            Ok(issue) => {
                if let Err(err) = apply_linear_fields_to_node(
                    &self.fleet,
                    pending.node_id,
                    &issue.identifier,
                    None,
                    issue.description.as_deref(),
                    Some(pending.tags.clone()),
                    true,
                ) {
                    self.pending_toast =
                        Some(format!("Failed to import {}: {err}", pending.ticket));
                } else {
                    if still_open {
                        if let Some(description) = issue.description {
                            self.loaded_details = description.clone();
                            self.details_input.update(cx, |input, cx| {
                                input.set_value(description, window, cx);
                            });
                        }
                        if !self.capabilities.contains(&Capability::Spec) {
                            self.capabilities.insert(Capability::Spec);
                            self.capabilities.insert(Capability::Lifecycle);
                        }
                        self.tags = tags_with_linear(&self.tags);
                    }
                    cx.emit(TaskEditEvent::Changed);
                }
                if still_open {
                    self.linear_input.update(cx, |input, cx| {
                        input.set_value(issue.identifier, window, cx);
                    });
                }
            }
            Err(err) => {
                let _ = self.fleet.enqueue(FleetMutation::UpdateTaskTicket {
                    id: pending.node_id.to_string(),
                    ticket: Some(pending.ticket.clone()),
                });
                self.pending_toast = Some(format!(
                    "Failed to fetch {} from Linear: {err}",
                    pending.ticket
                ));
            }
        }
        cx.notify();
    }

    fn persist_github_pr(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.task_id() else {
            return;
        };
        let value = input_text(&self.github_pr_input, cx).trim().to_string();
        // The field edits the first link; any others (`tod-cli pr open` adds
        // one per repository) are kept.
        let mut linked = self
            .node_uuid()
            .and_then(|node_id| {
                self.fleet
                    .read(|conn| Ok(tod_store::github::NodePrRepo::new(conn).links(node_id)?))
                    .ok()
            })
            .unwrap_or_default();
        match (linked.is_empty(), value.is_empty()) {
            (true, true) => {}
            (true, false) => linked.push(value),
            (false, true) => {
                linked.remove(0);
            }
            (false, false) => linked[0] = value,
        }
        let _ = self.fleet.enqueue(FleetMutation::UpdateTaskLinkedPrs {
            id,
            linked_prs: linked,
        });
    }

    fn persist_branch(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.task_id() else {
            return;
        };
        let value = input_text(&self.branch_input, cx).trim().to_string();
        if value == self.loaded_branch || self.branch_renaming_to.as_deref() == Some(&value) {
            return;
        }
        if self.has_own_worktree() {
            self.rename_worktree_branch(id, value, cx);
            return;
        }
        if let Some(repo) = self.local_worktree_repo()
            && let Err(err) = validate_interview_workspace(std::path::Path::new(&repo), &value)
        {
            self.pending_toast = Some(format!("Branch: {err:#}"));
            self.pending_branch_revert = true;
            cx.notify();
            return;
        }
        let branch = if value.is_empty() {
            None
        } else {
            Some(value.clone())
        };
        let previous = std::mem::replace(&mut self.loaded_branch, value);
        let fleet = self.fleet.clone();
        crate::ui::off_thread::off_thread(
            cx,
            move || {
                fleet
                    .enqueue(FleetMutation::UpdateTaskBranch { id, branch })
                    .map_err(|err| format!("Failed to save branch: {err}"))?;
                let _ = fleet.writer().flush();
                let _ = fleet.reload_if_stale();
                Ok::<(), String>(())
            },
            move |this, result, cx| {
                if let Err(message) = result {
                    this.loaded_branch = previous;
                    this.pending_toast = Some(message);
                    this.pending_branch_revert = true;
                    cx.notify();
                    return;
                }
                this.load_action_capabilities();
                cx.notify();
            },
        );
    }

    /// With a worktree set up, a new branch name renames the branch in place
    /// (superproject and submodules) instead of moving to another worktree.
    fn rename_worktree_branch(&mut self, id: String, value: String, cx: &mut Context<Self>) {
        if self.worktree_busy {
            self.pending_branch_revert = true;
            cx.notify();
            return;
        }
        self.worktree_busy = true;
        self.branch_renaming_to = Some(value.clone());
        self.worktree_status = Some("Renaming branch…".into());
        cx.notify();
        let fleet = self.fleet.clone();
        let new = value.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { rename_branch_for_node(&fleet, &id, &new) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.worktree_busy = false;
                this.branch_renaming_to = None;
                match result {
                    Ok(warnings) => {
                        this.worktree_status = Some(format!("Branch renamed to {value}"));
                        this.loaded_branch = value;
                        if !warnings.is_empty() {
                            this.pending_toast = Some(warnings.join(
                                "
",
                            ));
                        }
                    }
                    Err(err) => {
                        this.worktree_status = None;
                        this.pending_toast = Some(format!("Branch: {err:#}"));
                        this.pending_branch_revert = true;
                    }
                }
                let _ = this.fleet.reload_if_stale();
                this.load_action_capabilities();
                this.notify_changed(cx);
            });
        })
        .detach();
    }

    fn persist_notes(&mut self, _cx: &mut Context<Self>) {
        let Some(id) = self.task_id() else {
            return;
        };
        let _ = self.fleet.enqueue(FleetMutation::UpdateTaskNotes {
            id,
            notes: self.notes.clone(),
        });
    }

    fn add_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.task_id().is_none() {
            return;
        }
        self.notes_collapsed = false;
        let note = NoteItem::new("");
        let id = note.id;
        self.notes.push(note);
        self.start_edit_note(id, window, cx);
    }

    fn start_edit_note(&mut self, id: uuid::Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(note) = self.notes.iter().find(|n| n.id == id) else {
            return;
        };
        self.editing_note_id = Some(id);
        let text = note.text.clone();
        self.note_edit_input.update(cx, |input, cx| {
            input.set_value(text, window, cx);
        });
        cx.notify();
        cx.on_next_frame(window, {
            let input = self.note_edit_input.clone();
            move |_, window, cx| {
                input.update(cx, |input, cx| {
                    input.focus(window, cx);
                });
            }
        });
    }

    fn commit_note_edit(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.editing_note_id.take() else {
            return;
        };
        let text = input_text(&self.note_edit_input, cx).trim().to_string();
        if text.is_empty() {
            self.notes.retain(|n| n.id != id);
        } else if let Some(note) = self.notes.iter_mut().find(|n| n.id == id) {
            if note.text != text {
                note.text = text;
                note.updated_at = tod_store::outline::now_ms();
            }
        }
        self.persist_notes(cx);
        cx.notify();
    }

    fn delete_note(&mut self, id: uuid::Uuid, cx: &mut Context<Self>) {
        if self.editing_note_id == Some(id) {
            self.editing_note_id = None;
        }
        self.notes.retain(|n| n.id != id);
        self.persist_notes(cx);
        cx.notify();
    }

    fn persist_details(&mut self, cx: &mut Context<Self>) {
        let Some(node_id) = self.node_uuid() else {
            return;
        };
        let value = input_text(&self.details_input, cx);
        if value == self.loaded_details {
            return;
        }
        let previous = std::mem::replace(&mut self.loaded_details, value.clone());
        let fleet = self.fleet.clone();
        crate::ui::off_thread::off_thread(
            cx,
            move || {
                fleet.enqueue_outline(OutlineMutation::SetExtraContent {
                    node_id,
                    content_type: EXTRA_CONTENT_DETAILS.to_string(),
                    body: value,
                })
            },
            move |this, result, cx| {
                if let Err(err) = result {
                    this.loaded_details = previous;
                    this.pending_toast = Some(format!("Failed to save details: {err}"));
                    cx.notify();
                    return;
                }
                cx.emit(TaskEditEvent::Changed);
            },
        );
    }

    fn persist_tags(&mut self, _cx: &mut Context<Self>) {
        let Some(id) = self.task_id() else {
            return;
        };
        let _ = self.fleet.enqueue(FleetMutation::UpdateTaskTags {
            id,
            tags: self.tags.clone(),
        });
    }

    fn title_collides(&self, id: &str, title: &str) -> bool {
        self.fleet.list_tasks().ok().is_some_and(|tasks| {
            tasks
                .iter()
                .any(|t| t.id != id && t.title.eq_ignore_ascii_case(title))
        })
    }

    fn commit_tag_draft(&mut self, cx: &mut Context<Self>) {
        let draft = input_text(&self.tag_draft_input, cx).trim().to_string();
        if draft.is_empty() {
            return;
        }
        if self.tags.len() >= MAX_TAGS {
            self.pending_toast = Some("Maximum of 10 tags per task".into());
            cx.notify();
            return;
        }
        if self.tags.iter().any(|t| t.eq_ignore_ascii_case(&draft)) {
            self.pending_clear_tag_draft = true;
            cx.notify();
            return;
        }
        self.tags.push(draft);
        self.pending_clear_tag_draft = true;
        self.persist_tags(cx);
        cx.notify();
    }

    fn remove_tag(&mut self, tag: &str, cx: &mut Context<Self>) {
        self.tags.retain(|t| t != tag);
        self.persist_tags(cx);
        cx.notify();
    }

    fn render_collapse_header(
        &self,
        label: &str,
        collapsed: bool,
        on_toggle: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + 'static,
        cx: &App,
    ) -> impl IntoElement {
        h_flex()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, on_toggle)
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(if collapsed { "▸" } else { "▾" }),
            )
            .child(Self::render_field_label(label, cx))
    }

    fn render_field_label(label: &str, cx: &App) -> impl IntoElement {
        div()
            .text_xs()
            .font_semibold()
            .text_color(cx.theme().muted_foreground)
            .child(label.to_string())
    }

    fn render_nav_input(
        &self,
        field: TaskEditField,
        input: impl Into<AnyInputState>,
        multiline_rows: Option<f32>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let editing = self.field_editing(field);
        let height = multiline_rows.map(|rows| window.line_height() * rows);
        let input_el = match input.into() {
            AnyInputState::Input(input) => Input::new(&input)
                .disabled(!editing)
                .focus_bordered(editing)
                .w_full()
                .when_some(height, |el, height| el.h(height))
                .into_any_element(),
            AnyInputState::Textarea(input) => Textarea::new(&input)
                .disabled(!editing)
                .w_full()
                .when_some(height, |el, height| el.h(height))
                .into_any_element(),
            _ => unreachable!("task edit fields are single- or multi-line inputs"),
        };
        div()
            .w_full()
            .rounded_md()
            .cursor_text()
            .when(self.field_nav_focused(field), |el| {
                el.bg(theme.list_active)
                    .border_1()
                    .border_color(theme.list_active_border)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.enter_field_edit(field, window, cx);
                    // The field's input is focused (now, or next frame): the
                    // panel's own click-to-focus must not take it back.
                    window.prevent_default();
                }),
            )
            .child(input_el)
    }

    fn render_link_field(
        &self,
        field: TaskEditField,
        label: &str,
        width: f32,
        input: &Entity<InputState>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.apply_focus_scroll_anchor(
            field,
            v_flex()
                .id(field_anchor_id(field))
                .gap_1()
                .w(px(width))
                .flex_shrink_0()
                .child(Self::render_field_label(label, cx))
                .child(self.render_nav_input(field, input.clone(), None, window, cx)),
        )
    }

    fn render_tags(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let bg = theme.background;
        let fg = theme.foreground;
        let mut row = h_flex()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(border)
            .bg(bg)
            .max_w(px(420.));

        for (idx, tag) in self.tags.iter().enumerate() {
            let tag = tag.clone();
            row = row.child(
                Button::new(("task-edit-tag", idx))
                    .label(format!("{tag} ×"))
                    .compact()
                    .ghost()
                    .text_color(fg)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.remove_tag(&tag, cx);
                    })),
            );
        }

        row.child(div().flex_1().min_w(px(80.)).child(self.render_nav_input(
            TaskEditField::Tags,
            self.tag_draft_input.clone(),
            None,
            window,
            cx,
        )))
    }

    fn open_obligations(&mut self, cx: &mut Context<Self>) {
        if self.task_id().is_none() {
            return;
        }
        cx.emit(TaskEditEvent::OpenObligations);
    }

    /// The header of a capability section. An enabled one has a chevron that
    /// expands its settings and an ✕ that removes it; an inherited one (shown
    /// for its resolved settings) has a checkbox that enables it here.
    fn render_section_legend(
        &self,
        cap: Capability,
        cap_index: usize,
        background: gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let enabled = self.capability_enabled(cap);
        let foreground = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let mark = if !enabled {
            "☐"
        } else if self.expanded_caps.contains(&cap) {
            "▾"
        } else {
            "▸"
        };
        let field = TaskEditField::Capability(cap);
        let focused = self.field_nav_focused(field);
        let remove_field = TaskEditField::CapabilityRemove(cap);
        let remove_focused = self.field_nav_focused(remove_field);

        let toggle = self.apply_focus_scroll_anchor(
            field,
            h_flex()
                .id(("task-edit-cap-toggle", cap_index))
                .items_center()
                .gap_1()
                .px_1()
                .rounded_md()
                .when(focused, |el| {
                    el.bg(cx.theme().list_active)
                        .border_1()
                        .border_color(cx.theme().list_active_border)
                })
                .cursor_pointer()
                .bg(background)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.enter_field_edit(field, window, cx);
                }))
                .child(
                    div()
                        .text_sm()
                        .text_color(foreground)
                        .child(mark.to_string()),
                )
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(foreground)
                        .child(cap.label().to_string()),
                ),
        );
        h_flex()
            .items_center()
            .gap_1()
            .child(toggle)
            .when(enabled, |row| {
                row.child(self.apply_focus_scroll_anchor(
                    remove_field,
                    div()
                        .id(("task-edit-cap-remove", cap_index))
                        .px_1()
                        .rounded_md()
                        .text_sm()
                        .text_color(muted)
                        .bg(background)
                        .when(remove_focused, |el| {
                            el.bg(cx.theme().list_active)
                                .border_1()
                                .border_color(cx.theme().list_active_border)
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.enter_field_edit(remove_field, window, cx);
                        }))
                        .child("✕"),
                ))
            })
    }

    /// The "add a capability" picker: type to fuzzy-search, or open the list
    /// and pick with the arrows or the mouse.
    fn render_capability_picker(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let enabled: Vec<Capability> = Capability::ALL
            .into_iter()
            .filter(|cap| self.capability_enabled(*cap))
            .collect();
        if self.cap_picker_synced.borrow().as_ref() != Some(&enabled) {
            self.cap_picker.update(cx, |picker, cx| {
                picker.set_selected_values(&enabled, window, cx)
            });
            *self.cap_picker_synced.borrow_mut() = Some(enabled);
        }
        let field = TaskEditField::CapabilityPicker;
        let focused = self.field_nav_focused(field);
        self.apply_focus_scroll_anchor(
            field,
            v_flex()
                .id(field_anchor_id(field))
                .gap_1()
                .w_full()
                .child(Self::render_field_label("Add capability", cx))
                .child(
                    div()
                        .w_full()
                        .rounded_md()
                        .when(focused, |el| {
                            el.bg(cx.theme().list_active)
                                .border_1()
                                .border_color(cx.theme().list_active_border)
                        })
                        .child(
                            Combobox::new(&self.cap_picker)
                                .placeholder("Add a capability…")
                                .search_placeholder("Type to search")
                                .w_full(),
                        ),
                ),
        )
    }

    /// The bordered section around a capability's settings. An enabled
    /// capability the user has not expanded shows its header alone.
    fn render_legend_border_section(
        &self,
        cap: Capability,
        border: gpui::Hsla,
        legend: gpui::AnyElement,
        body: Option<gpui::AnyElement>,
    ) -> impl IntoElement {
        let body = body.filter(|_| !self.capability_enabled(cap) || self.expanded_caps.contains(&cap));
        let legend_slot = div().absolute().top(px(-9.)).left(px(10.)).child(legend);

        match body {
            None => div()
                .relative()
                .w_full()
                .child(
                    div()
                        .w_full()
                        .h(px(22.))
                        .border_1()
                        .rounded_md()
                        .border_color(border),
                )
                .child(legend_slot),
            Some(body) => div()
                .relative()
                .w_full()
                .child(
                    v_flex()
                        .w_full()
                        .border_1()
                        .rounded_md()
                        .border_color(border)
                        .pt_2()
                        .child(body),
                )
                .child(legend_slot),
        }
    }

    /// A non-text stop whose value changes on Enter / click.
    fn render_cycle_field(
        &self,
        field: TaskEditField,
        label: &str,
        width: f32,
        value: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focused = self.field_nav_focused(field);
        let active = cx.theme().list_active;
        let active_border = cx.theme().list_active_border;
        self.apply_focus_scroll_anchor(
            field,
            v_flex()
                .id(field_anchor_id(field))
                .gap_1()
                .w(px(width))
                .flex_shrink_0()
                .child(Self::render_field_label(label, cx))
                .child(
                    div()
                        .rounded_md()
                        .when(focused, |el| {
                            el.bg(active).border_1().border_color(active_border)
                        })
                        .child(
                            Button::new((field_anchor_id(field), 0usize))
                                .label(value)
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.enter_field_edit(field, window, cx);
                                })),
                        ),
                ),
        )
    }

    fn render_agent_body(&self, muted: gpui::Hsla, cx: &mut Context<Self>) -> impl IntoElement {
        let effective = self.node_agent.launch_options(&self.settings_launch());
        let platform_label = match self.node_agent.platform.as_deref().and_then(parse_platform) {
            Some(platform) => platform.label().to_string(),
            None => format!("Default ({})", effective.platform.label()),
        };
        let model_label = self
            .node_agent
            .model
            .clone()
            .unwrap_or_else(|| format!("Default ({})", effective.model));
        let effort_label = self.node_agent.effort.clone().unwrap_or_else(|| {
            let effort = if effective.effort.is_empty() {
                "auto"
            } else {
                effective.effort.as_str()
            };
            format!("Default ({effort})")
        });
        v_flex()
            .gap_2()
            .px_3()
            .pb_3()
            .child(
                h_flex()
                    .gap_2()
                    .items_end()
                    .flex_wrap()
                    .child(self.render_cycle_field(
                        TaskEditField::AgentPlatform,
                        "Platform",
                        140.,
                        platform_label,
                        cx,
                    ))
                    .child(self.render_cycle_field(
                        TaskEditField::AgentModel,
                        "Model",
                        200.,
                        model_label,
                        cx,
                    ))
                    .child(self.render_cycle_field(
                        TaskEditField::AgentEffort,
                        "Effort",
                        140.,
                        effort_label,
                        cx,
                    )),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("Enter or click to cycle · unset values follow Settings"),
            )
    }

    /// "Remove": this node's worktree or sandbox (confirmed in a dialog).
    fn render_remove_location(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.field_nav_focused(TaskEditField::WorktreeAction);
        let label = match self.node_location() {
            Some(location) if location.sandbox().is_some() => "Remove its sandbox",
            _ => "Remove its worktree",
        };
        self.apply_focus_scroll_anchor(
            TaskEditField::WorktreeAction,
            div()
                .id(field_anchor_id(TaskEditField::WorktreeAction))
                .rounded_md()
                .when(focused, |el| {
                    el.bg(cx.theme().list_active)
                        .border_1()
                        .border_color(cx.theme().list_active_border)
                })
                .child(
                    Button::new("task-edit-worktree-action")
                        .label(label)
                        .outline()
                        .compact()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.enter_field_edit(TaskEditField::WorktreeAction, window, cx);
                        })),
                ),
        )
    }

    /// "Open shell" in this node's files directory.
    fn render_open_shell(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active = cx.theme().list_active;
        let active_border = cx.theme().list_active_border;
        let shell_busy = self.shell_busy;
        let shell_focused = self.field_nav_focused(TaskEditField::LaunchShell);
        self.apply_focus_scroll_anchor(
            TaskEditField::LaunchShell,
            div()
                .id(field_anchor_id(TaskEditField::LaunchShell))
                .rounded_md()
                .when(shell_focused, |el| el.bg(active).border_1().border_color(active_border))
                .child(
                    Button::new("task-edit-launch-shell")
                        .label(if shell_busy { "Opening…" } else { "Open shell" })
                        .outline()
                        .compact()
                        .disabled(shell_busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.enter_field_edit(TaskEditField::LaunchShell, window, cx);
                        })),
                ),
        )
    }

    fn set_agent_docs(
        &mut self,
        mode: tod_store::fleet::AgentDocs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.node_uuid() else { return };
        let id = node.to_string();
        let affected = match tod_store::fleet::provision::locations_affected_by(&self.fleet, &id) {
            Ok(locations) => locations.into_iter()
                .filter(|entry| entry.location.source_node_id == id).count(),
            Err(error) => {
                self.pending_toast = Some(format!("Could not check project guidance impact: {error:#}"));
                cx.notify();
                return;
            }
        };
        if affected == 0 {
            self.save_agent_docs(mode, cx);
            return;
        }
        let view = cx.entity().downgrade();
        let message = match mode {
            tod_store::fleet::AgentDocs::Overlay => format!(
                "Fresh sessions in {affected} existing location(s) will use tod’s overlay."
            ),
            tod_store::fleet::AgentDocs::Project => format!(
                "Fresh sessions in {affected} existing location(s) will use the project’s agent docs. tod will restore the tracked docs in each worktree."
            ),
        };
        window.open_dialog(cx, move |dialog, _, _| {
            let view = view.clone();
            dialog.title("Change agent docs?")
                .child(div().text_sm().child(message.clone()))
                .footer(h_flex().justify_end().gap_2()
                    .child(Button::new("agent-docs-cancel").label("Cancel")
                        .on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("agent-docs-confirm").label("Change agent docs").primary()
                        .on_click(move |_, window, cx| {
                            let _ = view.update(cx, |this, cx| this.save_agent_docs(mode, cx));
                            window.close_dialog(cx);
                        })))
        });
    }

    fn save_agent_docs(&mut self, mode: tod_store::fleet::AgentDocs, cx: &mut Context<Self>) {
        let Some(node) = self.node_uuid() else { return };
        let result = (|| -> anyhow::Result<()> {
            let Some(files) = self.fleet.resolve_files_for_node(&node.to_string())?
                .filter(|files| !files.inherited) else {
                anyhow::bail!("this node no longer owns its Files settings");
            };
            self.fleet.enqueue_outline(OutlineMutation::SetNodeFiles {
                node_id: node, place_id: files.place_id, branch: files.branch,
                agent_docs: Some(mode),
            })?;
            self.fleet.writer().flush()?;
            self.fleet.reload_if_stale()?;
            Ok(())
        })();
        if let Err(error) = result {
            self.pending_toast = Some(format!("Could not save agent docs: {error:#}"));
        }
        self.load_action_capabilities();
        cx.notify();
    }

    fn render_files_body(
        &self,
        muted: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let directory = self.own_files().map(|files| files.directory());
        let active = cx.theme().list_active;
        let active_border = cx.theme().list_active_border;
        let foreground = cx.theme().foreground;
        let danger = cx.theme().danger;

        let directory_text = self.own_files().and_then(|files| files_summary(files, false));
        let mut directory_row = h_flex().gap_2().items_center().flex_wrap();
        if let Some(text) = directory_text {
            directory_row = directory_row.child(div().w_full().min_w_0().text_sm().child(
                selectable_text("task-edit-files-directory", text, window, cx),
            ));
        }
        if self.worktree_action().is_some() {
            directory_row = directory_row.child(self.render_remove_location(cx));
        }
        if matches!(
            directory,
            Some(FilesDirectory::Ready(_) | FilesDirectory::NotMade)
        ) {
            directory_row = directory_row.child(self.render_open_shell(cx));
        }

        let picked = self.own_files().and_then(|files| files.place_id.clone());
        let picked_name = self.own_files().and_then(|files| files.place_name.clone());
        let location_focused = self.field_nav_focused(TaskEditField::Location);
        let location_row = self.apply_focus_scroll_anchor(
            TaskEditField::Location,
            h_flex()
                .id(field_anchor_id(TaskEditField::Location))
                .items_center()
                .gap_2()
                .px_1()
                .rounded_md()
                .cursor_pointer()
                .when(location_focused, |el| {
                    el.bg(active).border_1().border_color(active_border)
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.enter_field_edit(TaskEditField::Location, window, cx);
                }))
                .child(Self::render_field_label("Location", cx))
                .child(match (&picked, picked_name) {
                    (_, Some(name)) => div().text_sm().text_color(foreground).child(name),
                    (Some(_), None) => div()
                        .text_sm()
                        .text_color(danger)
                        .child("Not set up on this machine"),
                    (None, None) => div().text_sm().text_color(danger).child("None chosen"),
                })
                .child(div().text_xs().text_color(muted).child(if self.location_open {
                    "Enter or click to close"
                } else {
                    "Enter or click to choose"
                })),
        );

        let mut list = v_flex().gap_0p5().pl_3();
        for (index, place) in self.places.iter().enumerate() {
            let field = TaskEditField::LocationChoice(index);
            let focused = self.field_nav_focused(field);
            let chosen = picked.as_deref() == Some(place.id.as_str());
            let mut detail = place.describe();
            if let Some(repo) = place.repo() {
                detail = format!("{detail} · {repo}");
            }
            if let Some(reason) = place.incomplete() {
                detail = format!("{detail} · not usable yet: {reason}");
            }
            list = list.child(self.apply_focus_scroll_anchor(
                field,
                h_flex()
                    .id(gpui::ElementId::NamedInteger(
                        "task-edit-location-choice".into(),
                        index as u64,
                    ))
                    .gap_2()
                    .px_1()
                    .items_center()
                    .rounded_md()
                    .cursor_pointer()
                    .when(focused, |el| el.bg(active).border_1().border_color(active_border))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.enter_field_edit(field, window, cx);
                    }))
                    .child(div().text_sm().text_color(foreground).child(if chosen { "●" } else { "○" }))
                    .child(div().text_sm().text_color(foreground).flex_shrink_0().child(place.name.clone()))
                    .child(div().min_w_0().text_xs().text_color(muted).child(selectable_text(
                        gpui::SharedString::from(format!("task-edit-location-detail-{index}")),
                        detail,
                        window,
                        cx,
                    ))),
            ));
        }
        if self.places.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("No locations yet. Create one with Manage locations."),
            );
        }
        let manage_focused = self.field_nav_focused(TaskEditField::ManageLocations);
        let list = list.child(self.apply_focus_scroll_anchor(
            TaskEditField::ManageLocations,
            div()
                .id(field_anchor_id(TaskEditField::ManageLocations))
                .rounded_md()
                .w_40()
                .when(manage_focused, |el| el.bg(active).border_1().border_color(active_border))
                .child(
                    Button::new("task-edit-manage-locations")
                        .label("Manage locations…")
                        .outline()
                        .compact()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.enter_field_edit(TaskEditField::ManageLocations, window, cx);
                        })),
                ),
        ));

        v_flex()
            .gap_2()
            .px_3()
            .pb_3()
            .when(self.own_files().is_some(), |el| {
                el.child(location_row)
                    .when(self.location_open, |el| el.child(list))
            })
            .child(
                self.apply_focus_scroll_anchor(
                    TaskEditField::Branch,
                    v_flex()
                        .id(field_anchor_id(TaskEditField::Branch))
                        .gap_1()
                        .w(px(180.))
                        .flex_shrink_0()
                        .child(Self::render_field_label("Branch", cx))
                        .child(self.render_nav_input(
                            TaskEditField::Branch,
                            self.branch_input.clone(),
                            None,
                            window,
                            cx,
                        )),
                ),
            )
            .when_some(self.own_files(), |el, files| {
                use tod_store::fleet::AgentDocs;
                let selected = files.agent_docs;
                el.child(h_flex().gap_2().items_center()
                    .child(Self::render_field_label("Agent docs", cx))
                    .children([(AgentDocs::Overlay, "Overlay"), (AgentDocs::Project, "Project")].map(|(mode, label)| {
                        Button::new(if mode == AgentDocs::Overlay { "task-edit-overlay-docs" } else { "task-edit-project-docs" })
                            .label(label).outline().compact().selected(selected == mode)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if selected != mode {
                                    this.set_agent_docs(mode, window, cx);
                                }
                            }))
                    })))
            })
            .child(
                v_flex()
                    .gap_1()
                    .child(Self::render_field_label("This node's files", cx))
                    .child(directory_row),
            )
            .when_some(self.worktree_status.clone(), |el, status| {
                el.child(div().text_xs().text_color(muted).child(selectable_text(
                    "task-edit-worktree-status",
                    status,
                    window,
                    cx,
                )))
            })
    }

    fn render_ticket_body(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_2()
            .px_3()
            .pb_3()
            .child(
                h_flex()
                    .gap_2()
                    .items_end()
                    .flex_wrap()
                    .child(self.render_link_field(
                        TaskEditField::LinearLink,
                        "Ticket ID",
                        120.,
                        &self.linear_input,
                        window,
                        cx,
                    ))
                    .child(self.render_link_field(
                        TaskEditField::GithubPr,
                        "GitHub PR",
                        110.,
                        &self.github_pr_input,
                        window,
                        cx,
                    )),
            )
            // The fetch runs in the background, so say so rather than leaving
            // the panel looking idle while the description is on its way.
            .when(self.linear_busy, |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("Fetching from Linear…"),
                )
            })
    }

    /// Read-only summary of Agent / Files values inherited from an ancestor,
    /// shown while the capability is off on this node.
    fn render_inherited_hint(
        &self,
        cap: Capability,
        muted: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let (title, summary) = match cap {
            Capability::Agent => {
                let resolved = self.resolved_agent.as_ref().filter(|r| r.inherited)?;
                let options = resolved.agent.launch_options(&self.settings_launch());
                (
                    resolved.source_title.clone(),
                    format!(
                        "{} · {} · {}",
                        options.platform.label(),
                        options.model,
                        if options.effort.is_empty() {
                            "auto"
                        } else {
                            options.effort.as_str()
                        }
                    ),
                )
            }
            Capability::Files => {
                let resolved = self.resolved_files.as_ref().filter(|f| f.inherited)?;
                let summary = files_summary(resolved, true).unwrap_or_default();
                let hint = div()
                    .px_3()
                    .pt_1()
                    .pb_2()
                    .text_xs()
                    .text_color(muted)
                    .child(selectable_text(
                        "task-edit-inherited-files",
                        match resolved.place_name.as_deref() {
                            Some(place) => format!(
                                "Inherited from {} · location {place}: {summary}",
                                resolved.source_title
                            ),
                            None => format!("Inherited from {}: {summary}", resolved.source_title),
                        },
                        window,
                        cx,
                    ));
                let branch_row = self.apply_focus_scroll_anchor(
                    TaskEditField::Branch,
                    v_flex()
                        .id(field_anchor_id(TaskEditField::Branch))
                        .gap_1()
                        .px_3()
                        .pb_2()
                        .w(px(280.))
                        .child(Self::render_field_label("Branch (this node's own)", cx))
                        .child(self.render_nav_input(
                            TaskEditField::Branch,
                            self.branch_input.clone(),
                            None,
                            window,
                            cx,
                        )),
                );
                return Some(
                    v_flex()
                        .child(hint)
                        .child(branch_row)
                        .child(
                            h_flex()
                                .px_3()
                                .pb_2()
                                .gap_2()
                                .items_center()
                                .when(self.worktree_action().is_some(), |el| {
                                    el.child(self.render_remove_location(cx))
                                })
                                .when(
                                    matches!(
                                        resolved.directory(),
                                        FilesDirectory::Ready(_) | FilesDirectory::NotMade
                                    ),
                                    |el| el.child(self.render_open_shell(cx)),
                                ),
                        )
                        .into_any_element(),
                );
            }
            _ => return None,
        };
        Some(
            div()
                .px_3()
                .pt_1()
                .pb_2()
                .text_xs()
                .text_color(muted)
                .child(selectable_text(
                    gpui::SharedString::from(format!("task-edit-inherited-{}", cap.as_str())),
                    format!("Inherited from {title}: {summary}"),
                    window,
                    cx,
                ))
                .into_any_element(),
        )
    }

    fn render_notes_section(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;

        let header = h_flex()
            .items_center()
            .gap_2()
            .w_full()
            .child(self.render_collapse_header(
                "Notes",
                self.notes_collapsed,
                cx.listener(|this, _, _, cx| {
                    this.notes_collapsed = !this.notes_collapsed;
                    cx.notify();
                }),
                cx,
            ))
            .child(div().flex_1())
            .child(
                Button::new("task-edit-notes-add")
                    .label("+ Add note")
                    .compact()
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.add_note(window, cx);
                    })),
            );

        let mut section = v_flex()
            .id("task-edit-field-notes")
            .gap_1()
            .w_full()
            .child(header);

        if !self.notes_collapsed {
            if self.notes.is_empty() && self.editing_note_id.is_none() {
                section = section.child(div().text_sm().text_color(muted).child("No notes yet."));
            } else {
                let max_h = window.line_height() * NOTES_MAX_LINES;
                let mut list = v_flex().id("task-edit-notes-list").gap_1().w_full();
                for note in self.notes.clone() {
                    list = list.child(self.render_note_row(note, cx));
                }
                section = section.child(
                    div()
                        .id("task-edit-notes-scroll-wrap")
                        .relative()
                        .w_full()
                        .max_h(max_h)
                        .child(
                            div()
                                .id("task-edit-notes-scroll")
                                .max_h(max_h)
                                .overflow_y_scroll()
                                .track_scroll(&self.notes_scroll_handle)
                                .child(list),
                        )
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .left_0()
                                .child(Scrollbar::vertical(&self.notes_scroll_handle)),
                        ),
                );
            }
        }

        section
    }

    fn render_note_row(&self, note: NoteItem, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let editing = self.editing_note_id == Some(note.id);
        let id = note.id;

        if editing {
            return div()
                .w_full()
                .rounded_md()
                .bg(theme.list_active)
                .border_1()
                .border_color(theme.list_active_border)
                .child(Textarea::new(&self.note_edit_input).w_full())
                .into_any_element();
        }

        h_flex()
            .id(("task-edit-note-row", note.id.as_u128() as u64))
            .w_full()
            .items_start()
            .gap_1()
            .px_1()
            .py_0p5()
            .rounded_md()
            .cursor_pointer()
            .hover(|el| el.bg(theme.list_active))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.start_edit_note(id, window, cx);
            }))
            .child(div().flex_1().text_sm().child(note.text))
            .child(
                Button::new(("task-edit-note-delete", note.id.as_u128() as u64))
                    .label("×")
                    .compact()
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.delete_note(id, cx);
                    })),
            )
            .into_any_element()
    }

    /// The Spec summary, read-only: what descendants inherit of this node.
    /// Agents write it from the details and obligations.
    fn render_summary(
        &self,
        muted: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let label = match &self.loaded_summary {
            Some(summary) if summary.stale => "Summary · out of date",
            _ => "Summary",
        };
        v_flex()
            .gap_1()
            .w_full()
            .child(Self::render_field_label(label, cx))
            .child(match &self.loaded_summary {
                Some(summary) => selectable_markdown(
                    "task-edit-summary",
                    summary.body.clone(),
                    window,
                    cx,
                )
                .into_any_element(),
                None => div()
                    .text_xs()
                    .text_color(muted)
                    .child("None yet — an agent writes it from the details and obligations when a child node needs it.")
                    .into_any_element(),
            })
    }

    fn render_spec_section(
        &self,
        cap_index: usize,
        background: gpui::Hsla,
        border: gpui::Hsla,
        muted: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cap = Capability::Spec;
        let enabled = self.capability_enabled(cap);
        let body: Option<gpui::AnyElement> = if enabled {
            let summary = format!(
                "{} req · {} con",
                self.obligation_requirements, self.obligation_constraints
            );
            Some(
                v_flex()
                    .gap_2()
                    .px_3()
                    .pb_3()
                    .child(self.render_summary(muted, window, cx))
                    .child(
                        self.apply_focus_scroll_anchor(
                            TaskEditField::Obligations,
                            h_flex()
                                .id(field_anchor_id(TaskEditField::Obligations))
                                .items_center()
                                .justify_end()
                                .gap_2()
                                .child(div().text_xs().text_color(muted).child(summary))
                                .child(
                                    Button::new("task-edit-open-obligations")
                                        .label("Obligations")
                                        .compact()
                                        .selected(
                                            self.field_nav_focused(TaskEditField::Obligations),
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.open_obligations(cx);
                                        })),
                                ),
                        ),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };
        let legend = self
            .render_section_legend(cap, cap_index, background, cx)
            .into_any_element();
        self.render_legend_border_section(cap, border, legend, body)
    }

    fn render_lifecycle_section(
        &self,
        cap_index: usize,
        background: gpui::Hsla,
        border: gpui::Hsla,
        muted: gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cap = Capability::Lifecycle;
        let enabled = self.capability_enabled(cap);
        let body: Option<gpui::AnyElement> = if enabled {
            let lifecycle = if self.loaded_lifecycle.is_empty() {
                "proposed".to_string()
            } else {
                self.loaded_lifecycle.clone()
            };
            let lifecycle = tod_store::settings::lifecycle_display_name(&lifecycle);
            Some(
                h_flex()
                    .items_center()
                    .justify_end()
                    .px_3()
                    .pb_2()
                    .child(div().text_xs().text_color(muted).child(lifecycle))
                    .into_any_element(),
            )
        } else {
            None
        };
        let legend = self
            .render_section_legend(cap, cap_index, background, cx)
            .into_any_element();
        self.render_legend_border_section(cap, border, legend, body)
    }

    fn render_action_capability_section(
        &self,
        cap: Capability,
        cap_index: usize,
        background: gpui::Hsla,
        border: gpui::Hsla,
        muted: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let body: Option<gpui::AnyElement> = if self.capability_enabled(cap) {
            Some(match cap {
                Capability::Agent => self.render_agent_body(muted, cx).into_any_element(),
                Capability::Files => self.render_files_body(muted, window, cx).into_any_element(),
                _ => self.render_ticket_body(window, cx).into_any_element(),
            })
        } else {
            self.render_inherited_hint(cap, muted, window, cx)
        };
        let legend = self
            .render_section_legend(cap, cap_index, background, cx)
            .into_any_element();
        self.render_legend_border_section(cap, border, legend, body)
    }

    fn render_tags_body(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().gap_2().px_3().pb_3().child(
            self.apply_focus_scroll_anchor(
                TaskEditField::Tags,
                v_flex()
                    .id(field_anchor_id(TaskEditField::Tags))
                    .gap_1()
                    .w_full()
                    .rounded_md()
                    .when(self.field_nav_focused(TaskEditField::Tags), |el| {
                        el.bg(cx.theme().list_active)
                            .border_1()
                            .border_color(cx.theme().list_active_border)
                    })
                    .child(Self::render_field_label("Tags", cx))
                    .child(self.render_tags(window, cx)),
            ),
        )
    }

    fn render_environment_section(
        &self,
        cap_index: usize,
        background: gpui::Hsla,
        border: gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cap = Capability::Environment;
        let enabled = self.capability_enabled(cap);
        let body = self.env_editor.as_ref().map(|editor| {
            if let Some(node) = self.node_uuid() {
                editor.update(cx, |e, cx| e.sync(node, enabled, cx));
            }
            editor.clone().into_any_element()
        });
        let legend = self
            .render_section_legend(cap, cap_index, background, cx)
            .into_any_element();
        self.render_legend_border_section(cap, border, legend, body)
    }

    /// The Groups capability: one checkbox, grouping the children by
    /// lifecycle state.
    fn render_groups_section(
        &self,
        cap_index: usize,
        background: gpui::Hsla,
        border: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cap = Capability::Groups;
        let body: Option<gpui::AnyElement> = if self.capability_enabled(cap)
            && let Some(node) = self.node_uuid()
        {
            let on = self
                .fleet
                .read(|conn| tod_store::groups::by_lifecycle(conn, node))
                .unwrap_or(false);
            let muted = cx.theme().muted_foreground;
            Some(
                v_flex()
                    .gap_1()
                    .px_3()
                    .pb_3()
                    .child(
                        h_flex()
                            .id("task-edit-groups-lifecycle")
                            .gap_1()
                            .items_center()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_groups_by_lifecycle(node, !on, cx);
                            }))
                            .child(if on { "☑" } else { "☐" })
                            .child("Lifecycle"),
                    )
                    .child(div().text_xs().text_color(muted).child(
                        "Group the children under a header per lifecycle state. Children \
                         must have Lifecycle: those without it move down to the first \
                         place that accepts them.",
                    ))
                    .when_some(self.groups_error.clone(), |col, err| {
                        col.child(div().text_xs().text_color(cx.theme().danger).child(
                            selectable_text("task-edit-groups-error", err, window, cx),
                        ))
                    })
                    .into_any_element(),
            )
        } else {
            None
        };
        let legend = self
            .render_section_legend(cap, cap_index, background, cx)
            .into_any_element();
        self.render_legend_border_section(cap, border, legend, body)
    }

    fn set_groups_by_lifecycle(&mut self, node: uuid::Uuid, on: bool, cx: &mut Context<Self>) {
        let fleet = self.fleet.clone();
        crate::ui::off_thread::off_thread(
            cx,
            move || {
                fleet
                    .enqueue_outline(OutlineMutation::SetNodeGroups { node_id: node, by_lifecycle: on })
                    .map_err(|err| err.to_string())?;
                fleet.writer().flush().map_err(|err| err.to_string())?;
                let _ = fleet.reload_if_stale();
                Ok::<(), String>(())
            },
            |this: &mut Self, result, cx| {
                this.groups_error = result.err();
                cx.notify();
            },
        );
    }

    fn render_lifecycle_config_section(
        &self,
        cap_index: usize,
        background: gpui::Hsla,
        border: gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cap = Capability::LifecycleConfig;
        let enabled = self.capability_enabled(cap);
        let body = self.lifecycle_config_editor.as_ref().map(|editor| {
            if let Some(node) = self.node_uuid() {
                editor.update(cx, |e, cx| e.sync(node, enabled, cx));
            }
            editor.clone().into_any_element()
        });
        let legend = self
            .render_section_legend(cap, cap_index, background, cx)
            .into_any_element();
        self.render_legend_border_section(cap, border, legend, body)
    }

    fn render_tags_section(
        &self,
        cap_index: usize,
        background: gpui::Hsla,
        border: gpui::Hsla,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cap = Capability::Tags;
        let body: Option<gpui::AnyElement> = if self.capability_enabled(cap) {
            Some(self.render_tags_body(window, cx).into_any_element())
        } else {
            None
        };
        let legend = self
            .render_section_legend(cap, cap_index, background, cx)
            .into_any_element();
        self.render_legend_border_section(cap, border, legend, body)
    }

    fn render_generator_section(
        &self,
        cap_index: usize,
        background: gpui::Hsla,
        border: gpui::Hsla,
        muted: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cap = Capability::Generator;
        let body: Option<gpui::AnyElement> = if self.capability_enabled(cap) {
            Some(
                self.render_generator_body(background, muted, window, cx)
                    .into_any_element(),
            )
        } else {
            None
        };
        let legend = self
            .render_section_legend(cap, cap_index, background, cx)
            .into_any_element();
        self.render_legend_border_section(cap, border, legend, body)
    }

    fn render_generator_body(
        &self,
        background: gpui::Hsla,
        muted: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let _ = background;
        let danger = cx.theme().danger;
        let mut col = v_flex().gap_2().px_3().pb_3();

        col = col.child(self.render_generator_source_row(muted, cx));

        if self.generator_source_key().is_none() {
            return col.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("Pick a data source to configure it."),
            );
        }

        for index in 0..self.generator_fields.len() {
            col = col.child(self.render_generator_field(index, muted, window, cx));
        }

        col = col.child(self.render_generator_actions(muted, cx));

        if let Some(err) = &self.generator_config_error {
            col = col.child(div().text_xs().text_color(danger).child(selectable_text(
                "task-edit-gen-config-error",
                err.clone(),
                window,
                cx,
            )));
        }

        if let Some(status) = &self.generator_last_status {
            col = col.child(div().text_xs().text_color(muted).child(selectable_text(
                "task-edit-gen-status",
                format!("last refresh: {status}"),
                window,
                cx,
            )));
        }

        if let Some(error) = &self.generator_last_error {
            col = col.child(div().text_xs().text_color(danger).child(selectable_text(
                "task-edit-gen-refresh-error",
                error.clone(),
                window,
                cx,
            )));
        }

        col = col.child(self.render_generator_accept_section(muted, window, cx));

        col
    }

    /// Quick-accept: the destination node a ticket copies to on Accept, and
    /// the capabilities enabled on the copy. Both start unset — the Accept
    /// action is a no-op until a destination is set here. Edits autosave.
    fn render_generator_accept_section(
        &self,
        muted: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let danger = cx.theme().danger;
        let mut col = v_flex()
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(muted)
                    .child("Quick accept"),
            );

        col = col.child(
            self.apply_focus_scroll_anchor(
                TaskEditField::GeneratorAcceptDestination,
                v_flex()
                    .id(field_anchor_id(TaskEditField::GeneratorAcceptDestination))
                    .gap_1()
                    .w_full()
                    .rounded_md()
                    .when(
                        self.field_nav_focused(TaskEditField::GeneratorAcceptDestination),
                        |el| {
                            el.bg(cx.theme().list_active)
                                .border_1()
                                .border_color(cx.theme().list_active_border)
                        },
                    )
                    .child(Self::render_field_label("Destination node slug", cx))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .w_full()
                            .child(
                                div().w(gpui::rems(20.)).flex_shrink_0().child(
                                    Input::new(&self.generator_accept_destination_input)
                                        .w_full()
                                        .disabled(
                                            self.editing
                                                != Some(TaskEditField::GeneratorAcceptDestination),
                                        ),
                                ),
                            )
                            .when_some(
                                self.generator_accept_destination_title.clone(),
                                |row, title| {
                                    row.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_sm()
                                            .text_color(muted)
                                            .child(title),
                                    )
                                },
                            ),
                    )
                    .when(
                        self.editing == Some(TaskEditField::GeneratorAcceptDestination)
                            && !self.generator_accept_destination_suggestions.is_empty(),
                        |el| {
                            let (list_hover, popover, border) = {
                                let theme = cx.theme();
                                (theme.list_hover, theme.popover, theme.border)
                            };
                            el.child(
                                v_flex()
                                    .w(gpui::rems(20.))
                                    .p_1()
                                    .bg(popover)
                                    .border_1()
                                    .border_color(border)
                                    .rounded_md()
                                    .children(
                                        self.generator_accept_destination_suggestions
                                            .iter()
                                            .enumerate()
                                            .map(|(index, (slug, title))| {
                                                let slug = slug.clone();
                                                div()
                                                    .id(("task-edit-accept-dest-suggestion", index))
                                                    .px_2()
                                                    .py_0p5()
                                                    .rounded_sm()
                                                    .cursor_pointer()
                                                    .text_sm()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .hover(|el| el.bg(list_hover))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, window, cx| {
                                                            cx.stop_propagation();
                                                            this.accept_destination_suggestion(
                                                                slug.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                    .child(title.clone())
                                            }),
                                    ),
                            )
                        },
                    ),
            ),
        );

        let mut chips = h_flex().gap_1().flex_wrap();
        let inherited_files = self.generator_accept_files_inherited_from.clone();
        for cap in Capability::ALL {
            let checked = self.generator_accept_capabilities.contains(&cap);
            let focused = self.field_nav_focused(TaskEditField::GeneratorAcceptCapability(cap));
            chips = chips.child(
                div()
                    .id(field_anchor_id(TaskEditField::GeneratorAcceptCapability(cap)))
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .text_xs()
                    .cursor_pointer()
                    .border_1()
                    .border_color(if focused {
                        cx.theme().list_active_border
                    } else {
                        cx.theme().border
                    })
                    .when(checked, |el| el.bg(cx.theme().list_active))
                    .text_color(if checked { cx.theme().foreground } else { muted })
                    .child(match (&inherited_files, cap) {
                        (Some(from), Capability::Files) => {
                            format!("{} (inherited from {from})", cap.label())
                        }
                        _ => cap.label().to_string(),
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_accept_capability(cap, cx);
                        }),
                    ),
            );
        }
        col = col.child(chips);

        if let Some(err) = &self.generator_accept_error {
            col = col.child(div().text_xs().text_color(danger).child(selectable_text(
                "task-edit-gen-accept-error",
                err.clone(),
                window,
                cx,
            )));
        }

        col
    }

    /// The data source picker, or — once a config is saved — the source it is
    /// bound to. A generator's source cannot be changed after the fact.
    fn render_generator_source_row(
        &self,
        muted: gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let sources = tod_core::generator::available_data_sources();
        if let Some(saved) = &self.generator_data_source_type {
            let name = sources
                .iter()
                .find(|(key, _, _)| key == saved)
                .map(|(_, name, _)| name.clone())
                .unwrap_or_else(|| saved.clone());
            return h_flex()
                .items_center()
                .justify_between()
                .child(Self::render_field_label("Data source", cx))
                .child(div().text_xs().text_color(muted).child(name))
                .into_any_element();
        }

        let selected = self.generator_pending_source_type.clone();
        let focused = self.field_nav_focused(TaskEditField::GeneratorSource);
        let active = cx.theme().list_active;
        let active_border = cx.theme().list_active_border;
        self.apply_focus_scroll_anchor(
            TaskEditField::GeneratorSource,
            v_flex()
                .id(field_anchor_id(TaskEditField::GeneratorSource))
                .gap_1()
                .child(Self::render_field_label("Data source", cx))
                .child(
                    h_flex()
                        .gap_1p5()
                        .flex_wrap()
                        .p_1()
                        .rounded_md()
                        .when(focused, |el| {
                            el.bg(active).border_1().border_color(active_border)
                        })
                        .children(sources.into_iter().enumerate().map(
                            |(idx, (key, name, description))| {
                                let is_selected = selected.as_deref() == Some(key);
                                let key_owned = key.to_string();
                                Button::new(("task-edit-gen-source", idx))
                                    .label(name)
                                    .compact()
                                    .selected(is_selected)
                                    .tooltip(description)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.select_generator_data_source(
                                            key_owned.clone(),
                                            window,
                                            cx,
                                        );
                                    }))
                            },
                        )),
                ),
        )
        .into_any_element()
    }

    /// One schema field: an input for the text kinds, a cycling button for the
    /// rest, with its help text and any "required" marker underneath.
    fn render_generator_field(
        &self,
        index: usize,
        muted: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(field) = self.generator_fields.get(index) else {
            return div().into_any_element();
        };
        let stop = TaskEditField::GeneratorField(index);
        let invalid = self.generator_invalid_fields.contains(&index);
        let danger = cx.theme().danger;
        let active = cx.theme().list_active;
        let active_border = cx.theme().list_active_border;
        let label = if field.schema.required {
            format!("{} *", field.schema.label)
        } else {
            field.schema.label.clone()
        };

        let control = match &field.schema.field_type {
            ConfigFieldType::Text => self
                .render_nav_input(
                    stop,
                    field.input.clone().expect("text field has an input"),
                    None,
                    window,
                    cx,
                )
                .into_any_element(),
            ConfigFieldType::TextArea => self
                .render_nav_input(
                    stop,
                    field.input.clone().expect("textarea field has an input"),
                    Some(4.),
                    window,
                    cx,
                )
                .into_any_element(),
            ConfigFieldType::Boolean => self
                .render_generator_choice_button(
                    index,
                    if field.toggle { "On" } else { "Off" }.to_string(),
                    cx,
                )
                .into_any_element(),
            ConfigFieldType::Select { .. } => self
                .render_generator_choice_button(
                    index,
                    field
                        .choice
                        .clone()
                        .unwrap_or_else(|| "Not set".to_string()),
                    cx,
                )
                .into_any_element(),
            ConfigFieldType::Custom { type_hint, .. } => {
                if type_hint == LINEAR_FILTER_FIELDS_HINT {
                    self.render_linear_filter_ui(muted, window, cx)
                        .into_any_element()
                } else if type_hint == LINEAR_SORT_FIELDS_HINT {
                    self.render_query_editor(QueryKind::Sort, muted, window, cx)
                } else {
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(format!("Custom field type: {}", type_hint))
                        .into_any_element()
                }
            }
        };

        let mut row = v_flex()
            .id(("task-edit-gen-field", index))
            .gap_1()
            .p_1()
            .rounded_md()
            .when(self.field_nav_focused(stop), |el| {
                el.bg(active).border_1().border_color(active_border)
            })
            .child(Self::render_field_label(&label, cx))
            .child(control);

        if !field.schema.help.is_empty() {
            row = row.child(div().text_xs().text_color(muted).child(selectable_text(
                ("task-edit-gen-field-help", index),
                field.schema.help.clone(),
                window,
                cx,
            )));
        }
        if invalid {
            row = row.child(div().text_xs().text_color(danger).child("Required"));
        }

        self.apply_focus_scroll_anchor(stop, row).into_any_element()
    }

    fn render_generator_choice_button(
        &self,
        index: usize,
        value: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        Button::new(("task-edit-gen-choice", index))
            .label(value)
            .outline()
            .compact()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.enter_field_edit(TaskEditField::GeneratorField(index), window, cx);
            }))
    }

    fn render_linear_filter_ui(
        &self,
        muted: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        v_flex()
            .gap_3()
            .child(self.render_linear_credential_status(muted, cx))
            .child(self.render_linear_introspection_section(muted, cx))
            .child(self.render_linear_preset_section(muted, window, cx))
            .child(self.render_query_editor(QueryKind::Filter, muted, window, cx))
    }

    fn render_linear_credential_status(
        &self,
        muted: gpui::Hsla,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let status_text = match &self.linear_credential_status {
            Some(Ok(())) => "✓ Linear API key configured".to_string(),
            Some(Err(msg)) => msg.clone(),
            None => "Checking credentials...".to_string(),
        };
        let status_color = match &self.linear_credential_status {
            Some(Ok(())) => gpui::white(),
            _ => muted,
        };
        let show_link = matches!(&self.linear_credential_status, Some(Err(_)));

        h_flex()
            .gap_2()
            .items_center()
            .child(div().text_xs().text_color(status_color).child(status_text))
            .when(show_link, |el| {
                el.child(
                    Button::new("linear-cred-link")
                        .label("Settings")
                        .xsmall()
                        .ghost(),
                )
            })
    }

    fn render_linear_introspection_section(
        &self,
        muted: gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let age_text = self
            .linear_introspection_age
            .as_deref()
            .unwrap_or("unknown age");
        let has_cache = self.linear_introspection_cache.is_some();

        h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .text_xs()
                    .text_color(if has_cache { gpui::white() } else { muted })
                    .child(if self.linear_introspection_fetching {
                        "Fetching schema...".to_string()
                    } else if let Some(ref error) = self.linear_introspection_error {
                        format!("Schema fetch failed: {}", error)
                    } else if has_cache {
                        format!("Schema cached ({})", age_text)
                    } else {
                        "No cached schema".to_string()
                    }),
            )
            .child(
                Button::new("linear-refetch")
                    .label(if self.linear_introspection_fetching {
                        "Fetching..."
                    } else {
                        "Re-fetch schema"
                    })
                    .xsmall()
                    .ghost()
                    .disabled(self.linear_introspection_fetching)
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.trigger_linear_introspection_fetch(cx);
                    })),
            )
    }

    fn render_linear_preset_section(
        &self,
        muted: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let names: Vec<String> = self.linear_presets.iter().map(|p| p.name.clone()).collect();
        let wanted = (names.clone(), self.linear_selected_preset.clone());
        if *self.linear_preset_select_synced.borrow() != wanted {
            self.linear_preset_select.update(cx, |select, cx| {
                select.set_items(SearchableVec::new(names), window, cx);
                match &wanted.1 {
                    Some(name) => select.set_selected_value(name, window, cx),
                    None => select.set_selected_index(None, window, cx),
                }
            });
            *self.linear_preset_select_synced.borrow_mut() = wanted;
        }

        let selected = self.linear_selected_preset.clone();
        let modified = self.linear_preset_modified(cx);

        let mut row = h_flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .child(div().text_xs().child("Preset:"))
            .child(
                div().w(px(220.)).child(
                    Select::new(&self.linear_preset_select)
                        .placeholder(if self.linear_presets.is_empty() {
                            "No saved presets"
                        } else {
                            "Load a preset"
                        })
                        .xsmall()
                        .menu_width(px(240.)),
                ),
            );

        if let Some(name) = &selected {
            row = row
                .when(modified, |el| {
                    el.child(div().text_xs().text_color(muted).child("Modified"))
                })
                .child(
                    Button::new("linear-preset-overwrite")
                        .label(format!("Overwrite \"{name}\""))
                        .xsmall()
                        .outline()
                        .disabled(!modified)
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.overwrite_linear_preset(cx);
                        })),
                );
        }
        row = row.child(
            Button::new("linear-preset-save-as")
                .label("Save as new preset…")
                .xsmall()
                .ghost()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.start_linear_preset_action(LinearPresetAction::SaveAs, window, cx);
                })),
        );
        if selected.is_some() {
            row = row
                .child(
                    Button::new("linear-preset-rename")
                        .label("Rename…")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_linear_preset_action(LinearPresetAction::Rename, window, cx);
                        })),
                )
                .child(
                    Button::new("linear-preset-delete")
                        .label("Delete")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.delete_linear_preset(window, cx);
                        })),
                );
        }

        let action = self.linear_preset_action.clone();
        v_flex().gap_1().child(row).when_some(action, |el, action| {
            el.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().text_xs().child(match action {
                        LinearPresetAction::SaveAs => "New preset name:",
                        LinearPresetAction::Rename => "Rename to:",
                    }))
                    .child(
                        div()
                            .w(px(220.))
                            .child(Input::new(&self.linear_preset_name_input).xsmall()),
                    )
                    .child(
                        Button::new("linear-preset-confirm")
                            .label(match action {
                                LinearPresetAction::SaveAs => "Save",
                                LinearPresetAction::Rename => "Rename",
                            })
                            .xsmall()
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm_linear_preset_action(window, cx);
                            })),
                    )
                    .child(
                        Button::new("linear-preset-cancel")
                            .label("Cancel")
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _, _window, cx| {
                                this.linear_preset_action = None;
                                cx.notify();
                            })),
                    ),
            )
        })
    }

    /// The query editor: one long input, with a dropdown of what may come
    /// next at the cursor — a field, its operator, its values, `AND` / `OR`.
    fn render_query_editor(
        &self,
        kind: QueryKind,
        muted: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let field = kind.field();
        let editor = self.editor(kind);
        let editing = self.field_editing(field);
        let text = editor.text(cx);
        // The error's short message (shown as a hint while typing) and its
        // full text with the column.
        let error: Option<(String, String)> = match kind {
            QueryKind::Filter => {
                let fields = linear_query::fields(self.linear_introspection_cache.as_ref());
                linear_query::parse(&text, &fields)
                    .err()
                    .map(|e| (e.message.clone(), e.to_string()))
            }
            QueryKind::Sort => linear_sort::parse(&text)
                .err()
                .map(|e| (e.message.clone(), e.to_string())),
        };
        let (danger, list_active, list_hover, popover, border) = {
            let theme = cx.theme();
            (
                theme.danger,
                theme.list_active,
                theme.list_hover,
                theme.popover,
                theme.border,
            )
        };

        let dropdown = self.query_dropdown_open(kind).then(|| {
            let chosen = self.query_chosen(kind);
            let rows: Vec<gpui::AnyElement> = editor
                .completion
                .items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    let item_kind = match item.kind {
                        SuggestionKind::Field => "field",
                        SuggestionKind::Operator => "operator",
                        SuggestionKind::Value => "value",
                        SuggestionKind::Keyword => "keyword",
                        SuggestionKind::Punctuation => "",
                    };
                    let detail = if item.detail.is_empty() {
                        item_kind.to_string()
                    } else {
                        item.detail.clone()
                    };
                    h_flex()
                        .id((kind.suggestion_id(), index))
                        .px_2()
                        .py_0p5()
                        .gap_3()
                        .justify_between()
                        .rounded_sm()
                        .cursor_pointer()
                        .when(chosen == Some(index), |el| el.bg(list_active))
                        .hover(|el| el.bg(list_hover))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.accept_query_suggestion(kind, index, window, cx);
                            }),
                        )
                        .child(div().text_sm().child(item.label.clone()))
                        .child(div().text_xs().text_color(muted).child(detail))
                        .into_any_element()
                })
                .collect();
            // Below the field, shrunk to the room there, unless that is too
            // little to be useful and there is more above. The field's
            // bounds are last frame's, which is fine for something that
            // only moves when the panel scrolls.
            const MAX_HEIGHT: f32 = 240.;
            const MIN_HEIGHT: f32 = 100.;
            let gap = px(4.);
            let bounds = editor.input.read(cx).input_bounds();
            let wanted = px((28. * rows.len() as f32 + 12.).min(MAX_HEIGHT));
            let below = window.viewport_size().height - bounds.bottom() - gap;
            let above = bounds.top() - gap;
            let (anchor, position, room) = if below < wanted.min(px(MIN_HEIGHT)) && above > below {
                (
                    gpui::Anchor::BottomLeft,
                    gpui::point(bounds.left(), bounds.top() - gap),
                    above,
                )
            } else {
                (
                    gpui::Anchor::TopLeft,
                    gpui::point(bounds.left(), bounds.bottom() + gap),
                    below,
                )
            };
            deferred(
                gpui::anchored().anchor(anchor).position(position).child(
                    div()
                        .id(kind.dropdown_id())
                        .occlude()
                        .min_w(px(280.))
                        .max_h(wanted.min(room).max(px(60.)))
                        .overflow_y_scroll()
                        .track_scroll(&editor.scroll)
                        .p_1()
                        .bg(popover)
                        .border_1()
                        .border_color(border)
                        .rounded_md()
                        .shadow_md()
                        .children(rows),
                ),
            )
            .with_priority(1)
        });

        // While editing, a query that does not parse yet is usually one
        // being typed, so its error reads as a hint rather than a failure.
        let status: Option<(String, gpui::Hsla)> = match &error {
            _ if self.query_dropdown_open(kind) => None,
            Some((message, _)) if editing => Some((message.clone(), muted)),
            Some((_, full)) => Some((full.clone(), danger)),
            None if editing => editor.completion.hint.clone().map(|hint| (hint, muted)),
            None => None,
        };
        let mut carried: Vec<String> = if kind == QueryKind::Filter {
            self.linear_filter_passthrough
                .iter()
                .map(|(key, value)| format!("{key}: {value}"))
                .collect()
        } else {
            Vec::new()
        };
        carried.sort();

        self.apply_focus_scroll_anchor(
            field,
            v_flex()
                .id(kind.container_id())
                .gap_1()
                .child(
                    div()
                        .key_context(LINEAR_QUERY_CONTEXT)
                        .on_action(cx.listener(move |this, _: &LinearQueryNext, _, cx| {
                            this.move_query_highlight(kind, 1, cx)
                        }))
                        .on_action(cx.listener(move |this, _: &LinearQueryPrev, _, cx| {
                            this.move_query_highlight(kind, -1, cx)
                        }))
                        .on_action(cx.listener(move |this, _: &LinearQueryAccept, window, cx| {
                            this.query_accept(kind, window, cx)
                        }))
                        .on_action(cx.listener(move |this, _: &LinearQueryTab, window, cx| {
                            this.query_tab(kind, window, cx)
                        }))
                        .on_action(cx.listener(move |this, _: &LinearQueryEscape, window, cx| {
                            this.query_escape(kind, window, cx)
                        }))
                        .on_action(cx.listener(move |this, _: &LinearQueryOpen, _, cx| {
                            this.reopen_query_dropdown(kind, cx)
                        }))
                        .child(self.render_nav_input(
                            field,
                            editor.input.clone(),
                            None,
                            window,
                            cx,
                        ))
                        .children(dropdown),
                )
                .when_some(status, |el, (message, color)| {
                    el.child(div().text_xs().text_color(color).child(selectable_text(
                        kind.status_id(),
                        message,
                        window,
                        cx,
                    )))
                })
                .when(!carried.is_empty(), |el| {
                    el.child(
                        v_flex()
                            .gap_1()
                            .child(div().text_xs().text_color(muted).child(
                                "Other stored filters, and-ed with the query (kept as they are)",
                            ))
                            .child(div().text_xs().child(selectable_text(
                                "task-edit-linear-carried-filters",
                                carried.join("\n"),
                                window,
                                cx,
                            ))),
                    )
                }),
        )
        .into_any_element()
    }

    /// Refresh, and whether the form is saved (edits autosave).
    fn render_generator_actions(
        &self,
        muted: gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let busy = self.generator_busy.clone();
        let dirty = self.generator_dirty(cx);
        let configured = self.generator_data_source_type.is_some();
        let active = cx.theme().list_active;
        let active_border = cx.theme().list_active_border;
        let refresh_focused = self.field_nav_focused(TaskEditField::GeneratorRefresh);

        let mut row = h_flex().gap_2().items_center().flex_wrap();

        if configured {
            row = row.child(
                self.apply_focus_scroll_anchor(
                    TaskEditField::GeneratorRefresh,
                    div()
                        .id(field_anchor_id(TaskEditField::GeneratorRefresh))
                        .rounded_md()
                        .when(refresh_focused, |el| {
                            el.bg(active).border_1().border_color(active_border)
                        })
                        .child(
                            Button::new("task-edit-gen-refresh")
                                .label("Refresh now")
                                .outline()
                                .compact()
                                .disabled(busy.is_some())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.enter_field_edit(
                                        TaskEditField::GeneratorRefresh,
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                ),
            );
        }

        let untouched = !configured
            && self.generator_blank_config.as_ref() == Some(&self.generator_config_value(cx));
        let hint = match (&busy, dirty) {
            (Some(label), _) => label.clone(),
            (None, true) if untouched => String::new(),
            (None, true) if self.generator_config_error.is_some() => "Unsaved changes".to_string(),
            (None, true) => "Saving…".to_string(),
            (None, false) => "Saved".to_string(),
        };
        if !hint.is_empty() {
            row = row.child(div().text_xs().text_color(muted).child(hint));
        }

        row
    }

    fn render_managed_detail(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let accent = theme.primary;
        let background = theme.background;
        let secondary = theme.secondary;
        let muted = theme.muted_foreground;
        let link = self.managed_link.clone();
        let source_type = self.managed_source_type.clone();
        let external_url = self.managed_external_url();

        let mut body = v_flex().gap_3().p_3().w_full();
        body = body.child(div().text_lg().font_semibold().child(selectable_text(
            "task-edit-managed-title",
            self.display_title(),
            window,
            cx,
        )));
        if !self.tags.is_empty() {
            body = body.child(
                h_flex().gap_1().flex_wrap().children(
                    self.tags
                        .iter()
                        .map(|tag| Tag::secondary().small().outline().child(tag.clone())),
                ),
            );
        }

        // Linear metadata row (priority, state, assignee)
        if source_type.as_deref() == Some(tod_core::generator::DATA_SOURCE_LINEAR) {
            if let Some(metadata) = &self.managed_metadata {
                let priority = metadata
                    .get("priority")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "—".to_string());
                let state = metadata
                    .get("state")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "—".to_string());
                let assignee = metadata
                    .get("assignee")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "—".to_string());

                body = body.child(
                    h_flex()
                        .gap_4()
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(muted)
                                        .child("Priority:"),
                                )
                                .child(div().text_xs().child(priority)),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(muted)
                                        .child("State:"),
                                )
                                .child(div().text_xs().child(state)),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(muted)
                                        .child("Assignee:"),
                                )
                                .child(div().text_xs().child(assignee)),
                        ),
                );
            }
        }

        let origin_ticket = link.as_ref().map(|link| link.external_id.clone());
        let origin_prefix = match (&source_type, &origin_ticket) {
            (Some(source_type), Some(_)) => format!("{source_type} · "),
            _ => String::new(),
        };
        body = body.child(
            v_flex()
                .gap_1()
                .child(Self::render_field_label("Origin", cx))
                .child(match (origin_ticket, external_url.clone()) {
                    // The ticket id is a link to the ticket.
                    (Some(ticket), Some(url)) => h_flex()
                        .child(div().child(origin_prefix))
                        .child(
                            crate::ui::style::text_link_external(
                                div().id("task-edit-managed-origin-ticket"),
                            )
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.open_url(&url)
                            })
                            .child(ticket),
                        )
                        .into_any_element(),
                    (Some(ticket), None) => selectable_text(
                        "task-edit-managed-origin",
                        format!("{origin_prefix}{ticket}"),
                        window,
                        cx,
                    )
                    .into_any_element(),
                    (None, _) => selectable_text(
                        "task-edit-managed-origin",
                        String::new(),
                        window,
                        cx,
                    )
                    .into_any_element(),
                }),
        );
        body = body.child(
            v_flex()
                .gap_1()
                .child(Self::render_field_label("Body", cx))
                .child(selectable_markdown(
                    "task-edit-managed-body",
                    self.loaded_details.clone(),
                    window,
                    cx,
                )),
        );
        if let Some(url) = external_url.clone() {
            body = body.child(
                Button::new("task-edit-managed-open-external")
                    .label("Open in browser")
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.open_url(&url);
                    })),
            );
        }

        v_flex()
            .key_context(TASK_EDIT_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .h_full()
            .bg(background)
            .border_l_2()
            .border_color(accent)
            .on_action(cx.listener(Self::on_close))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .bg(secondary)
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .child("Managed item (read-only)"),
                    )
                    .child(div().flex_1())
                    .child(chrome_control_with_shortcut(
                        Button::new("task-edit-managed-close")
                            .label("Close")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close(cx);
                            })),
                        window,
                        &TaskEditClose,
                        TASK_EDIT_CONTEXT,
                        cx,
                    )),
            )
            .child(
                div()
                    .id("task-edit-managed-scroll")
                    .flex_1()
                    .min_h_0()
                    .h_full()
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("Read-only · sourced from an external data source"),
                    ),
            )
            .into_any_element()
    }

    fn render_generator_detail(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let accent = theme.primary;
        let background = theme.background;
        let secondary = theme.secondary;
        let muted = theme.muted_foreground;
        let danger = theme.danger;

        // Get data source display name
        let sources = tod_core::generator::available_data_sources();
        let source_display_name = self
            .generator_data_source_type
            .as_ref()
            .and_then(|ds_type| {
                sources
                    .iter()
                    .find(|(key, _, _)| key == ds_type)
                    .map(|(_, name, _)| name.to_string())
            })
            .unwrap_or_else(|| "Unknown".to_string());

        // Build config summary
        let config_summary = if self.generator_fields.is_empty() {
            "No configuration".to_string()
        } else {
            let filter_count = self
                .generator_fields
                .iter()
                .filter(|f| f.schema.name != "result_cap" && !f.is_empty(cx))
                .count()
                + self.linear_filter_passthrough.len()
                + linear_query::parse(
                    &self.linear_query_text(cx),
                    &linear_query::fields(self.linear_introspection_cache.as_ref()),
                )
                .ok()
                .flatten()
                .map_or(0, |query| query.condition_count());
            let result_cap = self
                .generator_fields
                .iter()
                .find(|f| f.schema.name == "result_cap")
                .and_then(|f| f.value_as_string(cx))
                .unwrap_or_else(|| "200".to_string());
            format!("{} filters · cap: {}", filter_count, result_cap)
        };

        // Check credential status
        let credential_status = if let Some(data_source_type) = &self.generator_data_source_type {
            if data_source_type == tod_core::generator::DATA_SOURCE_LINEAR {
                if matches!(self.linear_credential_status, Some(Ok(()))) {
                    "Linear API key configured".to_string()
                } else {
                    "Linear API key not configured".to_string()
                }
            } else {
                "Credentials OK".to_string()
            }
        } else {
            "No data source selected".to_string()
        };

        let mut body = v_flex().gap_3().p_3().w_full();

        // Title
        body = body.child(div().text_lg().font_semibold().child(selectable_text(
            "task-edit-generator-title",
            self.display_title(),
            window,
            cx,
        )));

        // Data source type
        body = body.child(
            v_flex()
                .gap_1()
                .child(Self::render_field_label("Data source", cx))
                .child(selectable_text(
                    "task-edit-generator-source",
                    source_display_name,
                    window,
                    cx,
                )),
        );

        // Configuration summary
        body = body.child(
            v_flex()
                .gap_1()
                .child(Self::render_field_label("Configuration", cx))
                .child(selectable_text(
                    "task-edit-generator-config-summary",
                    config_summary,
                    window,
                    cx,
                )),
        );

        // Last refresh status
        let status_text = if let Some(status) = &self.generator_last_status {
            format!("Last refresh: {}", status)
        } else {
            "Never refreshed".to_string()
        };
        body = body.child(
            v_flex()
                .gap_1()
                .child(Self::render_field_label("Status", cx))
                .child(selectable_text(
                    "task-edit-generator-status",
                    status_text,
                    window,
                    cx,
                )),
        );

        // Detailed error message if present
        if let Some(error) = &self.generator_last_error {
            body = body.child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(danger)
                            .child("Error"),
                    )
                    .child(div().text_xs().text_color(danger).child(selectable_text(
                        "task-edit-generator-error-detail",
                        error.clone(),
                        window,
                        cx,
                    ))),
            );
        }

        // Credential status
        body = body.child(
            v_flex()
                .gap_1()
                .child(Self::render_field_label("Credentials", cx))
                .child(selectable_text(
                    "task-edit-generator-credentials",
                    credential_status,
                    window,
                    cx,
                )),
        );

        // Action buttons
        body = body.child(
            h_flex()
                .gap_2()
                .child(
                    Button::new("task-edit-generator-edit-config")
                        .label("Edit configuration")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            // Switch to edit view
                            this.generator_show_detail = false;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("task-edit-generator-refresh")
                        .label("Refresh")
                        .ghost()
                        .compact()
                        .disabled(self.generator_busy.is_some())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_generator_now(cx);
                        })),
                ),
        );

        v_flex()
            .key_context(TASK_EDIT_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .h_full()
            .bg(background)
            .border_l_2()
            .border_color(accent)
            .on_action(cx.listener(Self::on_close))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .bg(secondary)
                    .child(div().text_sm().font_semibold().child("Generator Detail"))
                    .child(div().flex_1())
                    .child(chrome_control_with_shortcut(
                        Button::new("task-edit-generator-close")
                            .label("Close")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close(cx);
                            })),
                        window,
                        &TaskEditClose,
                        TASK_EDIT_CONTEXT,
                        cx,
                    )),
            )
            .child(
                div()
                    .id("task-edit-generator-scroll")
                    .flex_1()
                    .min_h_0()
                    .h_full()
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("Generator node · manages child items from an external source"),
                    ),
            )
            .into_any_element()
    }

    fn render_capability_section(
        &self,
        cap: Capability,
        cap_index: usize,
        background: gpui::Hsla,
        border: gpui::Hsla,
        muted: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        match cap {
            Capability::Spec => self
                .render_spec_section(cap_index, background, border, muted, window, cx)
                .into_any_element(),
            Capability::Lifecycle => self
                .render_lifecycle_section(cap_index, background, border, muted, cx)
                .into_any_element(),
            Capability::Agent | Capability::Files | Capability::Ticket => self
                .render_action_capability_section(
                    cap, cap_index, background, border, muted, window, cx,
                )
                .into_any_element(),
            Capability::Generator => self
                .render_generator_section(cap_index, background, border, muted, window, cx)
                .into_any_element(),
            Capability::Tags => self
                .render_tags_section(cap_index, background, border, window, cx)
                .into_any_element(),
            Capability::Environment => self
                .render_environment_section(cap_index, background, border, cx)
                .into_any_element(),
            Capability::LifecycleConfig => self
                .render_lifecycle_config_section(cap_index, background, border, cx)
                .into_any_element(),
            Capability::Groups => self
                .render_groups_section(cap_index, background, border, window, cx)
                .into_any_element(),
        }
    }

    fn on_close(&mut self, _: &TaskEditClose, _: &mut Window, cx: &mut Context<Self>) {
        self.close(cx);
    }
}

impl EventEmitter<TaskEditEvent> for TaskEditView {}

impl DisplayTitle for TaskEditView {
    fn title_parts(&self) -> TitleParts<'_> {
        TitleParts::new(self.loaded_ticket.as_deref(), &self.loaded_title)
    }
}

impl Focusable for TaskEditView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TaskEditView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drain_pending(window, cx);
        self.schedule_generator_autosave(cx);
        self.schedule_generator_accept_autosave(cx);

        for kind in [QueryKind::Filter, QueryKind::Sort] {
            if let Some(text) = self.editor_mut(kind).pending.take() {
                self.editor(kind)
                    .input
                    .update(cx, |input, cx| input.set_value(text, window, cx));
            }
        }

        if !self.is_open() {
            return div().size_full().into_any_element();
        }

        if self.is_managed() {
            return self.render_managed_detail(window, cx);
        }

        if self.is_configured_generator() {
            return self.render_generator_detail(window, cx);
        }

        if self.env_editor.is_none()
            && let Some(node) = self.node_uuid()
        {
            let (fleet, root) = (self.fleet.clone(), self.paths.data_root().to_path_buf());
            self.env_editor = Some(cx.new(|cx| {
                crate::views::environment_editor::EnvironmentEditor::new(fleet, root, node, cx)
            }));
        }
        if self.lifecycle_config_editor.is_none()
            && let Some(node) = self.node_uuid()
        {
            let fleet = self.fleet.clone();
            self.lifecycle_config_editor = Some(cx.new(|cx| {
                crate::views::lifecycle_config_editor::LifecycleConfigEditor::new(fleet, node, cx)
            }));
        }
        self.sync_input_tab_stops(cx);
        self.reconcile_input_focus(window, cx);

        let theme = cx.theme();
        let border = theme.border;
        let accent = theme.primary;
        let background = theme.background;
        let secondary = theme.secondary;
        let muted = theme.muted_foreground;
        let mut body = v_flex().gap_3().p_3().w_full();

        body = body.child(
            self.apply_focus_scroll_anchor(
                TaskEditField::Title,
                v_flex()
                    .id(field_anchor_id(TaskEditField::Title))
                    .gap_1()
                    .w_full()
                    .child(Self::render_field_label("Title", cx))
                    .child(self.render_nav_input(
                        TaskEditField::Title,
                        self.title_input.clone(),
                        None,
                        window,
                        cx,
                    )),
            ),
        );
        body = body.child(
            self.apply_focus_scroll_anchor(
                TaskEditField::Details,
                v_flex()
                    .id(field_anchor_id(TaskEditField::Details))
                    .gap_1()
                    .w_full()
                    .child(self.render_collapse_header(
                        "Details",
                        self.details_collapsed,
                        cx.listener(|this, _, _, cx| {
                            this.details_collapsed = !this.details_collapsed;
                            cx.notify();
                        }),
                        cx,
                    ))
                    .when(!self.details_collapsed, |el| {
                        el.child(self.render_nav_input(
                            TaskEditField::Details,
                            self.details_input.clone(),
                            Some(DETAILS_ROWS),
                            window,
                            cx,
                        ))
                    }),
            ),
        );
        body = body.child(self.render_notes_section(window, cx));

        body = body.child(self.render_capability_picker(window, cx));
        for (cap_index, cap) in Capability::ALL.into_iter().enumerate() {
            if !self.shown_caps().contains(&cap) {
                continue;
            }
            body =
                body.child(self.render_capability_section(
                    cap, cap_index, background, border, muted, window, cx,
                ));
        }

        self.clamp_focus_index();

        v_flex()
            .key_context(TASK_EDIT_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .h_full()
            .bg(background)
            .border_l_2()
            .border_color(accent)
            .on_action(cx.listener(|this, _: &PaneFocusLeft, _, cx| {
                if this.editing.is_some() || this.embedded {
                    cx.propagate();
                    return;
                }
                cx.emit(TaskEditEvent::FocusTaskList);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &TaskEditFieldUp, window, cx| {
                this.move_field_stop(-1, window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &TaskEditFieldDown, window, cx| {
                this.move_field_stop(1, window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &TaskEditTabForward, window, cx| {
                this.move_field_stop(1, window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &TaskEditTabBack, window, cx| {
                this.move_field_stop(-1, window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &TaskEditActivate, window, cx| {
                this.activate_focused(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &TaskEditEscape, window, cx| {
                if key_context::focus_in_menu(window, TASK_EDIT_CONTEXT) {
                    cx.propagate();
                    return;
                }
                this.handle_escape(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(Self::on_close))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .bg(secondary)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_sm()
                                    .font_semibold()
                                    .child("Edit"),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .text_sm()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(self.display_title()),
                            )
                            .child(
                                selectable_text(
                                    "task-edit-slug-value",
                                    self.loaded_slug.clone(),
                                    window,
                                    cx,
                                )
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(muted),
                            ),
                    )
                    .child(chrome_control_with_shortcut(
                        Button::new("task-edit-close")
                            .label("Close")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close(cx);
                            })),
                        window,
                        &TaskEditClose,
                        TASK_EDIT_CONTEXT,
                        cx,
                    )),
            )
            .child(
                div()
                    .id("task-edit-body")
                    .flex_1()
                    .min_h_0()
                    .h_full()
                    .relative()
                    .child(
                        div()
                            .id("task-edit-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.body_scroll_handle)
                            .child(body),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .bottom_0()
                            .left_0()
                            .child(Scrollbar::vertical(&self.body_scroll_handle)),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("↑↓ or Tab field · Enter activate or finish · Ctrl+Enter finish details · Esc exit edit/close"),
                    ),
            )
            .into_any_element()
    }
}

pub fn register_task_edit_keyboard_bindings(cx: &mut App) {
    let context = Some(key_context::excluding_input(TASK_EDIT_CONTEXT));
    let input_context = Some(key_context::including_input(TASK_EDIT_CONTEXT));
    cx.bind_keys([
        KeyBinding::new("up", TaskEditFieldUp, context),
        KeyBinding::new("down", TaskEditFieldDown, context),
        KeyBinding::new("tab", TaskEditTabForward, context),
        KeyBinding::new("shift-tab", TaskEditTabBack, context),
        KeyBinding::new("enter", TaskEditActivate, context),
        KeyBinding::new("space", TaskEditActivate, context),
        KeyBinding::new("escape", TaskEditEscape, context),
        KeyBinding::new("escape", TaskEditEscape, input_context),
    ]);
    // The query editor's dropdown takes these keys while the query is being
    // edited. Bound after gpui-component's own, so they win at the same depth.
    let query_context = Some(key_context::including_tag(
        LINEAR_QUERY_CONTEXT,
        key_context::INPUT,
    ));
    cx.bind_keys([
        KeyBinding::new("down", LinearQueryNext, query_context),
        KeyBinding::new("up", LinearQueryPrev, query_context),
        KeyBinding::new("enter", LinearQueryAccept, query_context),
        KeyBinding::new("tab", LinearQueryTab, query_context),
        KeyBinding::new("escape", LinearQueryEscape, query_context),
        KeyBinding::new("ctrl-space", LinearQueryOpen, query_context),
    ]);
    // Field stops move with Up/Down, so the plain arrows are free to cross panels.
    bind_pane_nav(cx, TASK_EDIT_CONTEXT);
}

/// A change to the Files settings that waits on removing worktrees or
/// sandboxes (see [`crate::ui::files_impact`]).
struct PendingFilesChange {
    affected: Vec<AffectedLocation>,
    title: String,
    intro: String,
    confirm_label: &'static str,
    apply: Box<dyn FnOnce(&mut TaskEditView, &mut Window, &mut Context<TaskEditView>)>,
}

/// Where this node's files are, in a line: its worktree or sandbox (and
/// branch) once made, what will be made otherwise, or why there is none.
/// `inherited` names what the settings make, since they are not shown.
fn files_summary(files: &ResolvedFiles, inherited: bool) -> Option<String> {
    if let Some(stale) = files.stale_location.as_ref().filter(|_| files.location.is_none()) {
        return Some(format!(
            "Its {} was made from Files settings that have changed. Remove it; the next \
             launch makes a new one.",
            stale.describe()
        ));
    }
    let branch = files
        .branch()
        .filter(|_| files.per_node())
        .map(|branch| format!(" · branch {branch}"))
        .unwrap_or_default();
    let mut summary = match files.directory() {
        FilesDirectory::Ready(path) => match files.repo_sandbox() {
            Some(sandbox) => format!("Sandbox {sandbox}, {path}{branch}"),
            None => format!("{path}{branch}"),
        },
        FilesDirectory::NotMade => format!(
            "{} for this node{branch}, made when it first needs its files",
            capitalize(&files.describe_recipe())
        ),
        FilesDirectory::Missing(reason) => reason,
    };
    if inherited
        && let Some(container) = files
            .dev_container
            .as_ref()
            .and_then(|dev| dev.mounted_container())
    {
        summary = format!("{summary} · in dev container {container}");
    }
    Some(summary)
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod accept_config_tests;

#[cfg(test)]
mod navigation_tests;
