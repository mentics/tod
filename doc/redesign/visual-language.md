# Visual language and interaction patterns

The rules the redesign's look and shared interactions follow. They are set in the [design mockup](mockup/README.md), which takes its values from Zeron (`crates/tod-ui/chat/ui/themes/zeron-{dark,light}.json`, `chat/ds/palette.luau`). Change a rule here first, then the mockup.

Zeron supplied the starting values; it is not an ongoing direction. tod's own tokens are the source from here on.

## CON-VISUAL-01 · Colour never carries information alone

Every piece of information has a shape, word, or position of its own. Colour may reinforce it, for example on a status icon, but is never the only signal. Greyed-out text and controls mean inactive or disabled, and nothing else. The violet accent (`#9277b0` dark, `#7a55c4` light) is reserved for marks, tags, links, and control focus rings; the focused slot uses the brighter, bluer focus colour (`focus-edge`, `focus-wash`). Titles keep the default ink so users can colour them as they like ([collection panel](collection-panel.md)).

**Acceptance** — In the monochrome theme, every state, mark, and focus can still be told apart.

## CON-VISUAL-02 · One way per fact in a row

A row shows each fact once. Type and status are icons in the row's icon area, with their name on hover and in accessible text, and they are not repeated as columns. Fields chosen in the Show chip carry the rest. There are no checkboxes: marking is shown by the mark styling.

| Status | Icon | Colour (reinforces only) |
|---|---|---|
| Working | spinner | text ink |
| Needs decision | question in a circle | indigo |
| Approval (awaiting the user's approval) | check in a badge | amber |
| Planning | list | violet |
| Waiting on others | clock | gray |
| Done | for a task, its type icon filled with a check (no status icon) | emerald |
| Failed | cross in a circle | red |
| Blocked | circle with a slash | red |
| Limited | hourglass | orange |
| Stalled (an agent could go on, and none is) | exclamation in a broken circle | amber |

A task's type icon is a dashed rounded square, never a checkbox. An item with a conversation shows a bubble: outlined when seen, with a spinner while the agent takes a turn, filled when the agent has finished a turn the user has not seen, and filled in the approval colour when the agent waits for the user's permission. The most urgent of an item's conversations shows. The conversation panel's session list marks each conversation the same way, leaving seen ones bare.

**Acceptance** — A row with type and status shown has no Status or Type column, and no two of its states share an icon.

## CON-VISUAL-03 · Type, spacing, and size

- **Typefaces:** Geist for the UI and Geist Mono for IDs. Nothing else: headlines, empty states included, are Geist.
- **Text sizes:** 13px body, 12px secondary, 11px labels.
- **Spacing:** a 4px grid.
- **Heights:** 32px controls, 24px controls in rows and cards, 28px rows.
- **Corners:** 4, 6, 8, or 12px radius.
- **Themes:** dark (the default), light, and monochrome, chosen in **Settings › Appearance**, not with a title-bar toggle. Monochrome uses no hue anywhere, and greyed out still means inactive or disabled.
- **Hover information:** appears after a delay set in **Settings › Appearance** (default 500 ms).

## CON-VISUAL-04 · Activity is a spinner

Ongoing work is shown with a spinner: a circle of radial lines, animating. Nothing pulses or blinks.

## CON-VISUAL-05 · Column headers sit over the rows they apply to

A column applies to an item type when that type has the field. When the visible rows are one item type, or groups mix types, the headers sit once at the top, listing only columns that apply to something shown. When each group is a single item type and the collection has several, each group's headers sit on its group row, in the space to its right, and list only that type's columns; rows show only their own columns. Headers are never repeated on groups of the same type.

The collection's chip count and item count belong to the whole collection, so they sit in the slot title bar after the collection name ("4 chips · 16 items"), in tertiary text. The chip count is on trial.

**Acceptance** — No header names a column that no row beneath it has.

## Patterns

- **Cursor and marks.**
  - The cursor row uses the selected fill, plus a strong ring while its pane has focus.
  - A marked row uses the accent wash with a 2px accent leading edge.
  - Moving the cursor never changes the marks ([REQ-COLLECTION-03](collection-panel.md)).
- **An item's ticket leads its title.** Wherever an item with a ticket id is named (rows, title bars, links, pickers, messages), it reads `ENG-512: Exercise the query bar`; the ticket gets no field of its own. The ticket is never stored in the title (`tod_store::outline::DisplayTitle`).
- **Ticket ids and pull requests are links.** Wherever one is shown, in a title, a value, a message or prose, it is an underlined accent link that the system opens in the browser. Pickers, menus and the palette stay plain: a click there chooses the row.
- **Slot title bars name what is shown.** A slot's title bar (36px) starts with its panel kind as a narrow full-height tab at the left edge, the kind's icon inverted on a filled block (focus colour when focused; the kind's name on hover), then the title of the object it shows: the collection's name, the inspected item's title, the conversation's session name. An inspector's title bar also carries the item's icon strip (type, status, conversation), exactly as its collection row shows it, minus empty slots (rows keep them so titles align down a list). Neither the title nor what the icons say is repeated in the slot body. Controls for the whole panel go at the right of the title bar, never in the body: an inspector or conversation has its [pin](../ui/shell-redesign.md#req-follow-01--choose-what-a-panel-follows) there.
- **Slot focus.** The focused slot has a focus-coloured edge and a washed header (neutral when the window is inactive). Focus colour is its own token, brighter and bluer than the violet accent, so it stands out from marks and tags. ⌘⌥←/→ moves focus between slots. A key acts only in the focused slot.
- **One decision card.** A decision renders the same way in the inspector, the conversation, and any collection that shows it, and answering it in one place answers it everywhere ([REQ-CHAT-01](conversation.md#req-chat-01--converse-and-act-in-the-same-interface)).
  - Options are numbered buttons, the first one primary, and 1–9 answer from the keyboard.
- **Suggested and recorded changes.**
  - A recorded change has a solid outline and **Reverse**.
  - A suggested change has a dashed outline and **Accept** / **Dismiss**.
  - A change that widens scope, such as a tag that brings an obligation, is always suggested, never recorded directly.
- **Arrangement chips.** Criteria chips are solid. Show, Sort, Group, and Nest chips are dashed, appear at most once each, and come after the criteria in that order.
- **Show the target.** Every contextual command and conversation names its target ("Stop runner now · Fix sync retries", "About Exercise the query bar").
- **Counts are links.** A count in the status bar opens the panel or collection behind it as a peek ([status bar](status-bar.md)). The log is the exception: it is read beside the work, so it opens in a window of its own.
- **Peek, then dock.** Anything opened from a link-like control (a status-bar count, F1, an item no inspector shows) opens as a **peek**: the panel itself, with its own keys and selection, floating over the slots and anchored to what opened it. A peek is never saved into the view and is not an undo step. One is open at a time, and opening another replaces it.
  - **The trigger toggles it.** Clicking the same count again, Esc, or focusing a slot outside it closes the peek, and focus goes back to where it was. Acting on an item in it (Enter, a link) opens the item by the usual rules, which takes focus away and closes the peek.
  - **Dock keeps it.** The dock button at the right of the peek's title bar moves the same panel, with its selection and scroll position, into a slot: the next empty one beside the slot it came from, else a new one to its right. That is one undo step. A floating inspector is docked as an inspector pinned to its item.
  - **A docked trigger goes to its slot.** While a slot shows what a count opens, the count is drawn bold and clicking it focuses that slot. Closing the slot puts the count back to peeking.
- **Navigate to.** An item's title in an inspector's title bar, peek or docked, is a button (chevron) that opens **Navigate to**: every view with a collection panel that lists the item, this view first, each with the collection's name. Choosing one closes the peek, switches to the view, focuses that panel and selects the item there. No peek stays open afterwards, even when the view has no inspector. When none lists it, the menu says so. Anything else that shows an item's title can open the same menu.
- **Keys reference follows focus.** F1 shows only the keys that would do something where focus is now (rows, chips, chip editor, composer, palette, a number field…), plus a short Anywhere group; never keys for another context. It is a peek of the Keys panel, under the title bar's Keys button, and it does not take focus, so it lists the keys of the slot that has focus. F1 again or Esc closes it. ⇧F1, or the peek's dock button, docks it as a Keys slot at the right edge that updates as focus moves; that slot never takes focus itself.
- **Key hints never move layout.** A key that works only in the focused slot (1, 2 on a decision) shows as a chip floating over its control's corner, only while it works. Anything that comes and goes with focus is an overlay, so focusing a slot changes no size or wrapping.
- **The palette opens from an icon, not a field.** The title bar shows only a magnifier icon button (tooltip "Search tod  ⌘K"). Anything that does not take typed text never looks like a text box, since typing happens in the palette.
- **Every icon has a tooltip.** Hovering any icon (a button, a status mark, a count) shows a tooltip after a brief delay (400 ms by default; Settings › Appearance changes it). It says enough to explain the icon, often one word. An icon that acts and has a shortcut shows the shortcut after the words ("Layout  ⌘⌥L"). Build icon buttons with `icon_button`, which carries the tooltip, and wrap them in `tip` to add a shortcut.
- **A click elsewhere closes a menu.** Any menu or popup closes on a press anywhere outside it: another slot, the title bar, the status bar, empty space. That press only closes it and does nothing else. So clicking the control that opened it closes it and never reopens it. Escape closes it too. A dialog that asks a question (unsaved collection, undo conflict) is not a menu: it waits for its answer.
- **Scrollbars never hide.** Never, anywhere, for any reason. Whenever a view holds more than it shows, its scrollbar is on screen: at rest as well as while scrolling, with the pointer elsewhere, and whatever the system's "Show scroll bars" setting says. It never fades out, never waits for a hover or a scroll, and is never left off because a view "obviously" scrolls. There is one bar, the same everywhere: `list::scrolled` / `list::scrollbar_style` in Rust (`crates/tod-ui/src/list.rs`) and `scrollbar = Scrollbar` in the chat's Luau (`chat/ds/scrollbar.luau`). Multi-line text boxes too, the message box included: `text_box::text_box` in Rust, `TextScrollbar` in Luau (`chat/ds/text_scrollbar.luau`), never a bare `text_area` or `ui.textarea`. Its colours are the theme's (`src/theme.rs`), one neutral pair everywhere: the thumb is `text-tertiary`, `text-secondary` under the pointer, with no track colour. Leave room for it (14 px) rather than hiding it. A `cargo test` in `list.rs` fails for a scrolling view without it.
- **Every scrolling list is the shared list.** A list scrolls, shows a scrollbar, and moves its cursor with the arrow keys (the cursor's row scrolls into view), Home/End and Page keys; a click on a row moves the cursor to it and selects it, and the inspector that follows the slot shows it ([REQ-FOLLOW-01](../ui/shell-redesign.md#req-follow-01--choose-what-a-panel-follows)); ←/→ close and open groups. In ZGX build on `crates/tod-ui/src/list.rs` (`scrolled`, `Reveal`) rather than a list of your own; the collection pane and the Shepherd panel are the reference uses.
- **An update changes what is shown in place; it never rebuilds it.** New data keeps the scroll position, focus, typed text and what is open. Build every list that can change while it shows with `list::rows` (rows are kept by the item's id, and only a changed row is built again). Keep scroll views, inputs and their state outside anything rebuilt on data, and key a `switch` on what is shown (which item, which mode), not on everything it holds.
- **Whole numbers use IntegerField.** Every integer setting uses the one control: type digits, with an optional unit and range. ↑/↓ step by 1 (Shift: 10), Enter commits, Escape reverts. Invalid input is refused with a short message beside the field. There are no per-setting steppers or fixed increments.
- **What opens over other content is solid.** Dialogs, menus and popups never let the page show through: `dialog` (`src/main.rs`) for every dialog, the theme's `menu` or `popover` colour for the rest. The raised and field surfaces are tints for use within a panel only.
- **Graphs use GraphView.** Every node-and-edge display uses the one component: pan, zoom, fit, minimap, arrow-key selection, and automatic layout. It opens at a readable size (100%, with the selection in view) and never shrinks a graph to fit unless asked. **Editing in place** — a graph that stands for something editable (a lifecycle, a workflow) is edited in the graph itself: select a node or edge and act on it by key or pointer (add, connect, rename, delete, reorder), with the result shown at once and on the undo stack. It is direct and quiet, never a form behind a dialog. The pattern: the selection has a small toolbar under it and a one-line key hint under the graph; names and conditions are typed in the box or on the arrow, Enter keeps them and Esc leaves them as they were; every edit is one undo step; what is wrong is marked on the step or arrow itself and the reason is said under the graph; a step added after another opens its name at once. See [Editing the graph in place](lifecycles.md#editing-the-graph-in-place).
  **Later: a graph editor component.** ZGX's GraphView (`crates/tod-ui/src/graph_view.rs`) is a small stand-in written for tod: pan, zoom, fit, minimap and in-place editing, but no animated re-layout. When tod adopts a real graph editor component, it replaces the stand-in, and the rules above stay what it must meet.
- **Set Panel is one menu.** Splitting a slot opens it on the new slot, a slot's type icon opens it for that slot, ⌘P opens it for the focused one, and Enter opens it on a focused empty slot. It opens under the slot's title and is driven like every menu.
- **Transients restore focus.** Escape closes the palette, menus, and a peek (the key reference among them), and puts focus back where it was.
