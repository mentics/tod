# Sync: what happens when two machines change or create the same thing

Code: `crates/tod-store/src/sync/` (the change log, `export_changes`, `apply_changes`),
`crates/tod-store/src/natural_ids.rs` (derived ids and the audit list). The
transport (app, orchestrator, supervisors) is in
[autonomous-nodes.md](autonomous-nodes.md), "Sync with the app".

## The model in one paragraph

Every table in `SYNCED_TABLES` has triggers that log each insert, update and
delete to `sync_changes` (table, primary key, operation, the row as it was).
A copy exports the net change per row since its cursor (`before` = the row when
the window opened, `after` = the row now, `None` = deleted) and the other copy
applies it in one transaction, each change in its own savepoint. Apply is
suppressed from the log on a client (nothing echoes) and logged with the
sender's origin on the orchestrator (every other client gets it). The app pushes
its outbox first and pulls the feed second.

## Conflict rule (same row, changed differently)

**Implemented.** There is one rule, in `apply_one`, the same for every table:

- **Granularity: the whole row.** A change replaces the receiver's row; there
  is no per-field merge. Two machines editing different columns of one row
  leave the arriving version (the other machine's column edit is lost, though
  reported).
- **No clocks.** `updated_at` is not compared; it is even left out when
  deciding whether two rows differ (`same_content`). Nothing orders edits by
  time: the version applied last on a copy wins there.
- **Who is "last".** The sender wins on the receiver: a change whose
  `before` and `after` both differ from the receiver's row is applied anyway
  and returned in `ApplyReport::conflicts` (the app records them in its log and
  the orchestrator on the node). On the orchestrator that is arrival order.
  The app pushes before it pulls, so against a cloud edit that has not reached
  the orchestrator yet the app's version wins there, and what comes back to the
  app is the orchestrator's row, which then already holds it.
- **Echoes and identical edits** are not conflicts: a row equal to `before` (no
  local change) or to `after` (already there) applies silently.
- **Deleted vs edited.** A change that deletes a row deletes it, even if the
  receiver edited it (reported). A change that edits a row the receiver has
  deleted puts it back with the sender's contents (reported), except
  `cloud_nodes`, where a removal wins (`revival_dropped`). A child added under
  a parent the receiver deleted is dropped with its parent (`drop_orphans`,
  reported): the delete of the parent wins.
- **Tombstones** do not exist; a delete is a log entry, and is forgotten once
  sent (`prune_sent`). A copy that was offline longer than the other side
  keeps nothing for it to resurrect: its stale edit of a deleted row arrives
  as an edit and brings the row back. This is the known weak spot of the rule.
- Uniqueness conflicts are not edit conflicts and never reject; see below.

**Consistent across tables?** Yes for the row rule: one code path. The
differences are the tables' own keys (below) and the two named exceptions
(`cloud_nodes` removal, `learn_outputs` replaced rather than updated).

**Proposed, not implemented.** The rule loses an edit silently when two
machines change different fields of one row, and trusts arrival order, which
a laptop that was closed for a day can invert. If this matters:
1. per-column merge for rows where the sides' changed columns are disjoint
   (compare each of `before`, `after`, local, column by column; conflict only
   where both changed the same column);
2. a hybrid logical clock stamped on each log entry, used to pick the winner
   of a true same-column conflict instead of arrival order;
3. tombstones kept until every client's cursor has passed them, so a stale
   edit cannot resurrect a deleted row.
No bug was found in the implemented rule; the "edit resurrects a deleted row"
behaviour is deliberate (and tested for cloud nodes).

## Same data created on two machines (never a reject)

Rule: any synced table can end up with the same data created on two machines,
and sync must resolve it, never reject it. A row with no natural identity (a
task, an obligation, a conversation, a decision) is never auto-merged: two
look-alike rows stay two. Per table, one of these holds
(`natural_ids::Resolution`; a test, `every_unique_constraint_of_a_synced_table_is_audited`,
fails when a synced table gains a unique constraint that is not decided in
`natural_ids::AUDIT`):

1. **Derived id** (`DerivedId`). The id is a function of the natural key
   (`natural_ids`, `relationships::link_id`, `tag_effect_id`), so both machines
   make the same row, and the arrival is an ordinary update. Schema 163
   (`natural_ids::migrate_163`, after 162's `relationships::migrate_162`)
   gives existing rows the same ids and repoints their children; each rewrite
   is in the change log, so other copies follow (a receiver sees the old key's
   delete, then the new key's insert and the children's updates, and reports
   a few conflicts for those once).
2. **Relocation** (`Relocated`, `sync::POSITIONAL_TABLES`, `SLUG_TABLES`).
   Distinct rows that only compete for a position or a name. The receiver moves
   its own row aside (an ordinal to the end of its group, a slug to `x-2`) and
   logs the move, so the other copies get it. Nothing is deleted.
3. **Smaller key wins** (`sync::CONTENT_RULES`). A uniqueness rule that is not
   a derivable identity (one open overlay review per project; a legacy lesson
   whose id is random). Every machine keeps the row with the smaller key, so
   the copies agree; the other is dropped and reported.
4. **Single writer** (`SingleWriter`). The key holds ids only one machine makes.

A unique value the sender's row takes from a different local row that none of
these cover still falls to the generic fallback in `evict_unique_holders`: the
local row is deleted and reported. It is reachable only for the
`SingleWriter` and `PrimaryKey` tables, where a collision means the same row
arrived twice or ids no second machine makes.

## Audit

Every table in `SYNCED_TABLES`. "Before" is what creating the same thing on two
machines did at schema 162.

| Table | Natural key | Converges before | After | Notes |
|---|---|---|---|---|
| `lists` | lower(slug) | no: slug collision deleted the local list and its outline (or rejected on case) | yes: id from the slug (schema 163) | `natural_ids::list_id`; nodes in it stay distinct |
| `nodes` | none (a task is never merged); slug is a name, unique ignoring case | local task DELETED with everything under it, or REJECTED when only the case differed | both tasks stay: the receiver renames its own slug (`x` becomes `x-2`) | a reference `[[x]]` in text resolves to the winner afterwards |
| `outline_entries` | primary key is the node (conversation) | one row; yes | same | same key on both machines is the same row: whole-row, last arrival wins |
| `node_lifecycle` | primary key is the node (conversation) | one row; yes | same | same key on both machines is the same row: whole-row, last arrival wins |
| `node_capabilities` | primary key (node, capability) | yes | same | the key is the natural key: the same row on both machines |
| `capability_archives` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `node_obligations` | none; (node, kind, ordinal) is a position | local obligation DELETED (and its verdicts and plan-step links) | both stay: the receiver moves its own to the end | `POSITIONAL_TABLES` |
| `node_extra_content` | (node, content_type) | converged by deleting the local row | yes: id from the key (163) | `extra_content_id`; also fixed a copy that gave every row one id |
| `node_fields` | primary key is the node (conversation) | one row; yes | same | same key on both machines is the same row: whole-row, last arrival wins |
| `node_tags` | primary key is the node (conversation) | one row; yes | same | same key on both machines is the same row: whole-row, last arrival wins |
| `media_assets` | relative_path | deleted the local row (no writer exists today) | yes: id from the path (163) | `media_asset_id` |
| `node_media_links` | primary key (node, media, role) | yes | same | the key is the natural key: the same row on both machines |
| `node_gate_evaluations` | primary key (node, criterion) | yes | same | the key is the natural key: the same row on both machines |
| `node_plan_steps` | none; (node, ordinal) is a position | local step DELETED | both stay, as obligations |  |
| `node_plan_step_deps` | primary key (step, depends-on step) | yes | same | the key is the natural key: the same row on both machines |
| `node_plan_step_obligations` | primary key (step, obligation) | yes | same | the key is the natural key: the same row on both machines |
| `node_plan_step_notes` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `node_generator_config` | primary key is the node (conversation) | one row; yes | same | same key on both machines is the same row: whole-row, last arrival wins |
| `node_files` | primary key is the node (conversation) | one row; yes | same | same key on both machines is the same row: whole-row, last arrival wins |
| `node_agent` | primary key is the node (conversation) | one row; yes | same | same key on both machines is the same row: whole-row, last arrival wins |
| `node_environment` | primary key is the node (conversation) | one row; yes | same | same key on both machines is the same row: whole-row, last arrival wins |
| `node_lifecycle_config` | primary key is the node (conversation) | one row; yes | same | same key on both machines is the same row: whole-row, last arrival wins |
| `node_groups` | primary key is the node (conversation) | one row; yes | same | same key on both machines is the same row: whole-row, last arrival wins |
| `obligation_verdicts` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `review_findings` | none; (node, seq) is a number | local finding DELETED | both stay, as obligations |  |
| `review_coverage` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `node_subtree_archives` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `decisions` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `decision_answers` | none (an answer belongs to a decision) | two answers stay two | same | never merged |
| `request_feedback` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `phase_events` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `lifecycle_baselines` | primary key is the node (conversation) | one row; yes | same | same key on both machines is the same row: whole-row, last arrival wins |
| `learn_drafts` | primary key is the node (conversation) | one row; yes | same | same key on both machines is the same row: whole-row, last arrival wins |
| `learn_outputs` | primary key (node, pass) | yes | same | never updated in place: the receiver replaces it |
| `context_versions` | primary key content hash | yes | same | the key is the natural key: the same row on both machines |
| `context_version_parts` | primary key (version, ordinal) | yes | same | the key is the natural key: the same row on both machines |
| `conversations` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `conversation_openings` | primary key is the conversation | one row; yes | same | same as above |
| `conversation_turns` | none; (conversation, seq) is a position | local turn deleted | unchanged: a conversation is driven on one machine at a time | single writer by design; not relocated, because a report names a turn by its seq |
| `conversation_actions` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `conversation_flags` | primary key (conversation, entity, entity id) | yes | same | the key is the natural key: the same row on both machines |
| `conversation_reports` | primary key (conversation, turn) | yes | same | the key is the natural key: the same row on both machines |
| `waits` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `cloud_nodes` | primary key is the node | one row; yes | same | a late update of a removed row is dropped (removal wins), reported |
| `cloud_activity` | primary key is the node (conversation) | one row; yes | same | same key on both machines is the same row: whole-row, last arrival wins |
| `conversation_live` | primary key is the node | one row; yes | same | the supervisor's in-flight reply |
| `node_events` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `node_timeline` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `node_requests` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `run_state` | primary key is the node (conversation) | one row; yes | same | same key on both machines is the same row: whole-row, last arrival wins |
| `node_send_backs` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `pr_pushes` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `node_guidance` | de-facto (node, kind, item) among live rows; no constraint | two live rows, no reject | unchanged (proposed: see below) | rows are kept as history (`removed_at`), so the id cannot derive from the key |
| `node_guidance_runs` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `node_suggestions` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `node_blocks` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `draft_briefs` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `node_quick_fixes` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `improvement_patterns` | (target, cause) | yes (already derived) | same | `patterns::create` |
| `improvement_review_runs` | primary key is the node | yes | same | one run per node |
| `improvement_changes` | (node, pattern, target, commit) | local row deleted | yes (163) | `improvement_change_id`; `contradicts` repointed by the migration |
| `improvement_cases` | (node, event_key) | local row deleted | yes (163) | `improvement_case_id` |
| `improvement_lessons` | event_key (when not empty) | REJECTED (partial index) | new lessons: yes (id from the event); a legacy random-id duplicate: smaller id wins on both machines | `lesson_id`; existing rows are not rekeyed (their ids are quoted in review selections and attribution batches); an empty event key has no identity and stays random |
| `urgent_lesson_requests` | primary key is the lesson | yes | same | two machines file one for one lesson: one row; each machine's own decision stays a separate row |
| `lesson_misses` | (lesson, phase, round, reviewer, lens, cause) | REJECTED (expression index) | yes (163) | `lesson_miss_id` |
| `outside_findings` | primary key is already `node:pr:github id` | yes | same |  |
| `improvement_import_artifacts` | (outside finding, artifact key) | local row deleted | yes (163) | `import_artifact_id` |
| `improvement_audit_events` | (run, event_key) | local row deleted | yes (163) | `audit_event_id` |
| `overlay_reviews` | one open review per (project, repository); primary key is the node | REJECTED (partial index) | yes: the smaller node id keeps it on both machines, the other row is dropped, reported | a business rule over different nodes, not the same data: `CONTENT_RULES` |
| `overlay_proposals` | primary key is the suggestion | yes | same |  |
| `outside_finding_checks` | primary key is already `node:pr:time` | yes | same |  |
| `review_turn_heads` | (conversation, seq, edge) | local row deleted | yes (163) | `review_turn_head_id` |
| `review_rejections` | none: no natural identity | two look-alike rows stay two; no reject | same | never merged |
| `review_stays` | (node, phase, start_at) | local row deleted | yes (163) | `review_stay_id` |
| `attribution_batches` | primary key is the review-round conversation | yes | same |  |
| `session_profiles` | primary key is the conversation | yes | same |  |
| `session_lookups` | (conversation, session, kind, lookup_key) | local row deleted | yes (163) | `session_lookup_id` |
| `efficiency_cases` | (lesson, conversation, first_turn, last_turn) | local row deleted | yes (163) | `efficiency_case_id` |
| `efficiency_reads` | primary key is the reading conversation; (source, session, observed_at) | same | same | the key holds ids that only one machine makes |
| `relationship_types` | de-facto name and reverse label (checked in code, not in the database) | two types of one name, no reject | unchanged (proposed: see below) | the caller of `DefineType` picks the id |
| `relationship_state` | primary key singleton id 1 | yes | same | the key is the natural key: the same row on both machines |
| `tag_effects` | (tag nocase, obligation_id) | no (conflict on arrival) | yes (162) | `relationships::tag_effect_id` |
| `item_links` | (type, from, to) | no (conflict on arrival) | yes (162) | `relationships::link_id` |

### Not done, and why

- **`relationship_types`**: two machines defining a type of the same name each
  make one, and both survive (no reject; links point at either). Fix: derive
  the id from the lowercased name and have `DefineType` callers use it. It
  changes the contract `frontends/tod-zgx/src/live.rs` relies on (it picks the
  id with `Uuid::new_v4()` and links with it), so it is left for the ZGX side:
  call `relationships::type_id(name)` there (add it next to `link_id`).
- **`node_guidance`**: a selected item per (node, kind, item) while live, kept as
  history afterwards, so the id cannot derive from the key; two machines
  selecting one item leave two live rows. Fix: when a live row for the item
  exists on arrival, keep the earlier `created_at` and drop the later.
- **`improvement_lessons` made before schema 163** keep their random ids.
