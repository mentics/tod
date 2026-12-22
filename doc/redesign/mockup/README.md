# Design mockup

The interactive mockup of the ZGX app, with mock data. Open [index.html](index.html) in a browser: it is one self-contained file (styles, script and fonts inlined) and needs no server or network.

```bash
open doc/redesign/mockup/index.html
```

Online copies, for comments: [full screen](https://claude.ai/artifact/KzUzGnQDTNMsfZspe9xkEN) and the [design system](https://claude.ai/artifact/KG4HDYccriEoGR13urnodG) with each component on its own. The files here are the source; the online copies are published from them.

## Changing it

- `design-system/` is the source: `components/bundle.js` (every component and the window, namespace `TodZ`), `components/bundle.css`, `tokens.json` (colours, spacing, type), and `fonts/` (Geist, under the OFL texts beside them).
- `index.html` is generated. After editing the source, run `python3 doc/redesign/mockup/build.py` and commit both.
- Each `components/<Name>/` holds that component's notes and its preview card for the design system page. The previews run only there, where the bundle is loaded for them.
- Change the [document that owns the behavior](../README.md#keep-the-mockup-and-the-app-in-step) in the same piece of work.

## Demo paths

- **See and edit a task's work**: open **Merge duplicate suppliers** in an inspector. Its obligations, plan steps and review findings follow the fields; click a row for what can be done to it and the keys ([panel types](../panel-types.md#a-tasks-work-in-the-inspector)).
- **A task's pull requests** (REQ-PULLS-01, 02): open **Review retry policy** in an inspector. Choose Ready for review and a reviewer, then **Update pull request…**: it says each step and what is not clear, and the refusal stays. **Export totals match the ledger** is clear, so its update goes through ([pull requests](../pull-requests.md)).
- **Choose what a task implements** (REQ-PRODUCT-02): open the **Exercise the query bar** task in an inspector. Its **Implements · Query bar** section lists the product's obligations as not implemented, changed (with the words that differ) and current (collapsed: **Show current**). Choose rows, or **Take the change set** (`T` with the inspector focused); ⌘Z undoes it. Open **Query bar** itself to see each obligation's standing, who chose it and which ones no open task has chosen.
- **Choose the data folder on the first run** (REQ-FIRST-RUN-01): ⌘K, `first run`, Enter. **Continue** (or Enter) opens tod; an empty or partial path says why not; **Quit** writes nothing.
- **Undo asks per conflict** (REQ-UNDO-01): ⌘K, type `undo conflict`, Enter. It shows who changed what since, when, the before and after, and **keep theirs / take mine / undo both** (↑ ↓ or 1–3, Enter, Esc keeps everything). ⌘K, `undo prompt for a workflow run` shows the other form: a run that already acted outside tod, which says what undo cannot reverse and offers to leave the run as it is or restore its rows anyway.
- **Runner actions** ([Runner actions](../panel-types.md#runner-actions)): right-click a task row (its menu), or open a task in an inspector and use **Runner**: the button does what its state calls for, the arrow lists the rest. **Migrate to…** and **Reset environment…** say what is removed and start on Cancel. **Defer…** always has an end. ⌘K lists the same actions for the selected task.
