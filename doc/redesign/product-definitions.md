# Product definitions

## Product items and work items

A **product item** describes something about the product that should persist across releases. Examples include a feature, a reusable component, a workflow, or an interaction pattern. A product item can describe how it looks and behaves, carry obligations, and link to design references, other product items, and evidence of conformance.

A **work item** describes a change someone can carry out. It can be imported or created locally, assigned to a person or agent, run through a lifecycle, and completed. Multiple work items can implement or verify one product item over time. The product definition preserves its own history and remains available for future work.

Both kinds of item can be found, tagged, grouped, inspected, and discussed through the same panels. Their inspectors show the actions and fields appropriate to each kind.

## REQ-PRODUCT-01 · Trace a product definition to the work

A user can open a product item and find its direct and effective obligations, work in progress, completed implementation work, and verification evidence. From a work item the user can follow the same links back to the product definition and see the version relevant to that work.

**Acceptance** — Open **Query bar**, follow an `Exercised by` link to the prototype task, and return to the product definition from the task using `Exercises`. Completion of the task preserves the product item's requirements and links.

## REQ-OBLIGATIONS-01 · Manage requirements and constraints

A **requirement** describes an outcome to deliver or demonstrate. A **constraint** limits how that outcome can be achieved. Both are obligations. Each can be edited, reused, linked to evidence, and inspected from an item it applies to. A product item or task may own an obligation directly or receive it through one of its own tags, never from the item above it in the outline. [Tag effects](tags-and-relationships.md#req-tag-01--explain-effective-obligations) explain how it was applied, and the tag's description says what scope it stands for.

**Acceptance** — Apply **Keyboard-first** to **Query bar**. Its inspector shows the keyboard constraint, the originating tag, the product item's direct requirements, and links to any evidence. When one obligation reaches the item through multiple paths, the inspector shows it once with each source available.

## REQ-PRODUCT-02 · Choose what a task implements

A work item that implements a product item receives none of its obligations automatically: a task implements a change to the product, not all of it. The user chooses which obligations the task takes, and the choice leads with what is new or changed.

- Each product obligation keeps its revisions (REQ-SPEC-01), and a passing verdict records the revision it checked. So for each obligation the product item knows whether it is **not implemented** (no passing verdict at any revision), **changed** (its current revision is newer than the last one verified) or **current**.
- The picker on the task groups the product's obligations that way. Changed ones show the difference since the verified revision, and current ones are collapsed but can still be chosen for deliberate rework.
- **Take the change set** chooses every not-implemented and changed obligation at once; the user then removes what this task will not cover.
- A chosen obligation is linked by id, not copied, as a tag carries one. The task's gates count it, and its verdicts reach the product item.
- The product item lists the not-implemented and changed obligations that no open task has chosen, so none is lost.
- The link records which revision of each obligation the task implemented, which is the version REQ-PRODUCT-01 shows from the work item.

**Acceptance** — Revise one requirement of **Query bar** and add another. Create a task that implements it: the picker shows the new one as not implemented and the revised one as changed with its difference, and the rest as current. Take the change set, remove one, and run the task to a passing verification. The product item then shows the taken obligations as current at their new revisions and lists the removed one as not yet implemented.

**Built.** `tod_store::implements` (schema v165): `obligation_revisions` (a trigger writes revision 1 when an obligation is made and the next whenever its body changes, so every write path is covered; synced, owned by the obligation's node), `obligation_verdicts.revision` (set when a verdict is written), and `node_chosen_obligations` (the task's link by id, with the revision chosen; synced and journaled). A product definition is a node with obligations and no lifecycle. An obligation is *not implemented* with no passing verdict at any revision, *changed* when its current revision is newer than the newest one a passing verdict checked (a verdict later reopened still counts: reopening withdraws it from its task, it does not make the product forget what was built), else *current*. A task's gates count what it chose (`VerdictRepo::standings`, the proposed and planning gates); its verdicts on it are the obligation's own, which is how they reach the product. The product lists not-implemented and changed obligations no open task has chosen (`implements::unclaimed`). The ZGX inspector shows the picker on a task linked to a product (rows are buttons; **Take the change set** or `T`; changed rows show a word difference; current ones are collapsed) and, on the product, each obligation's standing, who chose it and what is unclaimed. Agents use `tod-cli obligations scope|choose|unchoose|take-change-set|unclaimed|revisions`. A task's lifecycle baseline counts its chosen obligations like its own (`lifecycle_baseline::Baseline::chosen`, judged in `lifecycle_validity`): choosing one, dropping one or rewording one after `ready` sends the task back to `design` until the net difference is gone, and a snapshot taken before this is not judged on them. The [mockup](mockup/README.md#demo-paths) shows the picker (Task inspector of **Exercise the query bar**, and the product's own list on **Query bar**). Not yet: a task chooses only from a product it is linked to.

## CON-KEYBOARD-01 · Operate every component by keyboard

Core operations can be completed with the keyboard, including selecting rows, opening actions, editing criteria, inspecting linked items, and navigating between panels. Controls show visible focus. Closing a transient panel or menu restores focus to its origin. Navigation shortcuts respect editable text fields.

**Acceptance** — Complete both [prototype walkthroughs](prototype.md#walkthroughs) using only the keyboard and identify which control has focus at each step.

## REQ-SPEC-01 · Manage tod's own specifications in tod

Product components, requirements, and constraints can describe tod itself. Give each specification a stable identity, editable text, and links to its implementation work and verification evidence. A revision preserves the identity and history so someone can see which version a task implemented.

**Acceptance** — Find `REQ-COLLECTION-01` in a collection, open its text, revise it, and follow its link to the work that implements it. The previous revision remains available from the same requirement.

The native ZGX frontend uses the existing Markdown as the starting text for `REQ-COLLECTION-01`. Its inspector saves local revisions and links to the implementation task. [Native frontend](../../frontends/tod-zgx/README.md#collection-panels)

## Applying this to the redesign today

The [Query bar](collection-panel.md#req-query-01--compose-and-reuse-a-query) is a product component. It owns `REQ-QUERY-01`. It carries the **Keyboard-first** tag, which applies [CON-KEYBOARD-01](#con-keyboard-01--operate-every-component-by-keyboard). [WORK-QUERY-PROTOTYPE](prototype.md#work-query-prototype--exercise-the-query-bar) exercises the requirement. This is an example of the same product, obligation, tag, and task links we can maintain in Markdown and eventually manage through tod.
