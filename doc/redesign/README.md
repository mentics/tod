# tod redesign

Working requirements for the redesign. The workspace should let a user define the product, direct people and agents doing the work, and improve the process using evidence from that work.

| Document | Covers |
|---|---|
| [Product definitions](product-definitions.md) | Durable descriptions of the product, requirements, constraints, and work that implements them |
| [Tags and relationships](tags-and-relationships.md) | Reusable obligations, custom relationships, and how their effects are explained |
| [Slots and views](../ui/shell-redesign.md) | Window layout, saved views, and what each panel follows |
| [Panel types](panel-types.md) | The panel types a slot can hold, and what lives inside Settings |
| [Command palette](command-palette.md) | Finding items and running commands from one place |
| [Conversation panel](conversation.md) | Chatting with an agent and answering its decisions |
| [Task setup](task-setup.md) | Changing a task's capabilities, files, branch, phases and state, and the dialog for a change that removes its files |
| [Suggestions and opening work](suggestions-and-opening.md) | Accepting or dismissing out-of-scope work, and opening a task's shell, editor, code and agent session |
| [A task's pull requests](pull-requests.md) | Where each pull request of a task stands, and its labels, draft state and reviewer |
| [Lifecycle workflows](lifecycles.md) | Workflow authoring, typed gate conditions, execution, and self-improvement |
| [Collection panel](collection-panel.md) | Collection config, inline chips, autosave, configurable row display, and collection pane interactions |
| [Supervising many tasks](supervision.md) | The Shepherd and Resolve blockers panels, and when a draft is ready for the user |
| [Self-improvement](self-improvement.md) | Lessons, analysis, process changes, metrics, and alerts |
| [Undo, saving, and activity](undo-and-activity.md) | Undo and redo of every action, automatic saving, the activity list, and never blocking the UI |
| [First run](first-run.md) | Choosing the folder tod keeps its data in, when none is configured |
| [Settings](settings.md) | Every setting, how they are grouped, and the control each one uses |
| [Status bar](status-bar.md) | The counts, notices and incidents along the bottom of the window, and where a count opens |
| [Visual language](visual-language.md) | Colour, status, type and spacing rules, and shared interaction patterns, as set in the design mockup |
| [Design mockup](mockup/README.md) | The interactive mockup of the ZGX app, checked in and opened from disk |
| [Interactive prototype](prototype.md) | Mock data, keyboard bindings to try, and walkthroughs |

[Switching to the ZGX app](switch-over.md) is the plan for making it the only app, and is deleted once done.

[Handoff: follow links, Shepherd, and Resolve blockers](handoff-panels.md) lists what to build next, and is deleted once built.

## Working in these files

- Give each requirement or constraint a stable ID, a short statement, and an observable acceptance condition. Use `REQ-` for an outcome, `CON-` for a rule that limits how work is done, and `WORK-` for a unit of execution. Reuse the ID when the title changes.
- Keep each item in the document that owns it. Link to its heading when a component, task, or decision refers to it. Add a separate file once an item requires enough detail to justify one.
- Record relationships in plain language with links to both endpoints. For example, “`WORK-QUERY-PROTOTYPE` exercises `REQ-QUERY-01`.” Tag assignments and the obligations they apply are explicit in the text.
- Treat entries here as working requirements. Mark disputed or unsettled behavior as **Open** next to the relevant entry. Track execution in linked work items so a completed task does not close the durable requirement.

The [current architecture](../architecture.md) and [unified view](../ui/unified-view.md) describe the existing application. This folder describes the intended redesign.

The [native ZGX frontend](../../crates/tod-ui/README.md#collection-panels) opens selected requirements from this directory as items. The Markdown files supply the initial requirement text.

## Keep the mockup and the app in step

The [design mockup](mockup/README.md) (open `mockup/index.html` in a browser) and the [ZGX app](../../crates/tod-ui/README.md) show one design. These documents decide when the two differ.

- Design changes normally start in the mockup. A change that starts in the app is brought back to the mockup in the same piece of work.
- Either way, update the document that owns the behavior, and use the same names, wording, keys, and defaults in both.
- A difference kept on purpose is written down as **Open**, with which side has what.
