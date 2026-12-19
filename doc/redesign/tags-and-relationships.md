# Tags and relationships

## REQ-TAG-01 · Explain effective obligations

Users can tag any addressable entity, including product components, tasks, sessions, rules, and built-in definitions. A tag can organize items, link to a collection of reusable items, or apply behavior through explicit rules. The tag inspector shows **Applied to**, **Includes**, and **Effects** so users can see what a tag labels, what it contains, and what applying it will do.

For example, **Keyboard-first** includes [CON-KEYBOARD-01](product-definitions.md#con-keyboard-01--operate-every-component-by-keyboard). An effect applies that constraint to product components that carry the tag. Both the tag assignment and the source of the effective constraint appear on **Query bar**. Users can preview effects when tagging one item, a marked selection, or an entire result set.

An item's effective obligations are its own direct ones plus those its tags carry, each showing its source tag. Nothing is inherited through outline position, through a relationship, or through another tag (tags tagged by tags may come later); the inspector reads no parent for obligations.

A tag has a **description**: its scope, settled for every item that carries it. An agent working on a tagged task is given each tag's description and the obligations it carries, each naming the tag, and is told that a gap in a tag's scope belongs on the tag, not the task. A tag carries an obligation in one of three ways: written on the tag itself (with its kind and phase), an obligation item of another item it carries, or every constraint of one item it **holds**, those added later included. An item it carries or holds keeps its id, so verdicts and plan-step links on it stay valid. A tagged task's gates count only its own obligations; a verdict may still be recorded on one a tag carries.

What a task receives changes when a tag is added to it or removed, or a tag's description or effects change: that reaches every task carrying the tag (`tod_core::impact`), is checked against a settled task's snapshot (`tod_core::lifecycle_validity`), and an obligation a tag carries or holds that is added, reworded or deleted is queued as an incoming change (`tod_store::incoming`, `via = tag`). Being under a changed node no longer does any of that.

**Migration** — `tod-cli tags from-ancestors` previews turning each Spec ancestor whose summary or constraints its descendants used to inherit into a tag that holds its constraints, described by its summary, and applied to those descendants that have Spec or Lifecycle; generator-managed nodes are listed and skipped, and the ancestor's requirements, which descendants only ever got through the summary, stay on it and are counted. Nothing changes without `--apply`, which only the user runs; running it again converts only what is left. Schema 164 adds the tag definitions and never converts on upgrade.

Each automatic tag assignment shows its source. Imports and deterministic rules may assign tags. Agents can suggest a tag with a reason, and users can accept, correct, or suppress the suggestion. A tag whose effect changes obligations is presented as a change to those obligations before it takes effect unless the user has configured a rule to apply it automatically.

**Acceptance** — Preview applying **Keyboard-first** to two components. Inspect the affected items and obligations, apply it, and navigate from the resulting constraint back to its source tag. Conflicting constraints are visible and can be resolved explicitly. Changes to a shared tag's effects show which existing items would be affected.

**Decided: tag changes reach tagged items at once.** An item reads its tags' obligations live, by reference, so a change to a tag's description or obligations is what every item carrying it sees immediately, wherever the item runs (on this machine, in a dev container or a cloud sandbox: no place keeps its own copy). There is no "under" any more: a tag reaches an item only by being applied to it, never by where the item sits.

A tagged task whose tag changed must check whether the change needs action. tod detects the change itself (the lifecycle baseline's tag digest) and, for a task past `planning`, runs one small, fast model call (Haiku at low effort, given only the tag's difference and the task's state) that answers: no action, re-verify these obligations, or send the task back to a named phase with a reason. The answer is recorded in the task's Activity; anything but "no action" is acted on as an agent send-back would be.

## REQ-RELATIONSHIP-01 · Define a relationship when linking items

A user can create a relationship type from the link picker and reuse it elsewhere. A type can have a name, a reverse label, and optional restrictions on what it can connect. Follow both directions of a link in an inspector and filter results through the same relationship. The picker supports linking multiple targets in one action.

Starter types can make common work easier. A type such as `Blocked by` can have a rule that pauses a transition until its targets are resolved. A similarly named custom type can be descriptive. A type's effect is explicit, inspectable, and editable separately from its label. Agents can propose new types and links using the same definitions people use.

**Acceptance** — From **Query bar**, define `Shares interaction with` and link it to **Command palette**. Find the link from both endpoints and use it as a query criterion. Create a dependency with two targets and inspect why it blocks a transition. A later rename keeps existing links attached to the same type.

**Decided** — Relationship targets are a fixed selection for now; a link does not follow a saved query.

**Built** — A type's effect `blocks` holds the item the link starts from at the gate out of its current state until every target is resolved (released or done; a target with no lifecycle never resolves and the hold says so). `tod_core::relationship_hold` is a gate criterion on every transition and the inspector shows the held move, the rule and a reason per link. A user's own move of the state is not held.

## Native frontend

The ZGX inspector edits tags with an obligation preview, defines and follows typed relationships from the keyboard, and a collection can use `Relationship` as a criterion; tag definitions (name, description, the item a tag holds), tag effects and relationship types are data in `tod.db`, synced with the outline (schema v161, v162, v164; a link's id is derived from (type, from, to) and a tag effect's from (tag, obligation), so the same one made on two machines is one row and nothing lands in `sync_rejects`; the starters ship in `crates/tod-store/defaults/relationships.json` with fixed ids, so every copy seeds the same rows; a link syncs with the item it starts from, and a node's slice carries its own outgoing links plus every type, tag definition and tag effect, and the obligation items its tags carry or hold). The inspector edits a tag's description. Not yet built: the tag inspector (**Applied to**, **Includes**, **Effects**), automatic tag sources and agent tag suggestions, previewing a tag on a marked selection or result set from the list (the preview function takes any set of items), restricting a type's kinds from the UI, [Details](../../frontends/tod-zgx/README.md)
