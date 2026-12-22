# Tod shell redesign

Tod opens into a window of user-configured slots. The shell owns layout, keyboard focus, window management, saved views, global settings, and overlays. Each panel owns its content, optional title, and actions. The window uses a compact toolbar for global actions. A compact Layout menu holds slot-specific commands. A status bar can be added if there is information users need to see continuously.

## Slots, panels, and views

- A **slot** is a region of the window. It holds one panel or offers a panel picker when empty.
- A **panel** shows content such as a named collection configuration, agent activity, or notes. A configuration can appear in several slots or windows, with independent selection, scroll position, and other local interaction state.
- A **view** is a named layout for one window. It stores the split arrangement, sizes, panel assignments, and [what each panel follows](#req-follow-01--choose-what-a-panel-follows). Each window can load any saved view. Every change to it saves automatically ([REQ-SAVE-01](../redesign/undo-and-activity.md#req-save-01--save-every-action-automatically)).

What each level holds:

| Level | Holds | Saved in |
|---|---|---|
| **Data root** | Every view and saved collection. Every window on the same data root reads and writes the same ones, so a change in one window shows in the others | `tod.db` |
| **View** | A name and a layout: the slots | The data root |
| **Slot** | Its place and size in the split arrangement, and one panel: the panel's type and that panel's configuration | The view |
| **Panel configuration** | What this panel shows and how, for this slot only: for a collection panel, which saved collection and its column widths; for an inspector or a conversation, what it follows; for Resolve blockers, its source collection | The slot |
| **Saved collection** | The query only: criteria, the fields shown and their order, sort and group. No layout | The data root |

So layout (sizes, column widths, what a panel follows) is never stored in a saved collection, and two slots that show the same saved collection keep their own widths, selection and scroll.

**Shipped defaults** are configuration too (`frontends/tod-zgx/defaults/`). A new data root is seeded with every shipped view and collection once. A default shipped later reaches an older data root through a migration, once: `defaults/upgrades.json` lists each set by version (add a shipped collection, give a shipped collection a chip it gained), and the data root records the latest version it received (`saved_defaults_state`). Each step applies only where the data root still has things as shipped: a collection is added only when none has its id or name, and a chip only when the collection's chips are still exactly the shipped ones without it. So a default the user deleted or changed is never put back, and a read-only window leaves the migration to the next window that writes. Adding a default later means adding it to `views.json` or `collections.json` and a step under a new version in `upgrades.json`.

A window shows one view at a time and can switch to any. A window's local interaction state (focus, selection, scroll, an unsent message) is not saved.

The starter view in the mockup is an example configuration. Every slot follows the same rules.

The title bar starts with the view picker (Command-Option-V). It names the open view and lists them all, with **New View…**, **Rename View…**, and **Delete View**. **New View…** takes a name and starts empty or as a copy of any existing view. There are no screen tabs. A gear opens Settings (Command-comma), which covers the view until closed and holds the lifecycle workflows.

## Keyboard and layout

Use Command-Option and the arrow keys to focus a neighboring slot within the active window. Settings also offers Control-arrow when macOS leaves it available. Option-Left and Option-Right are reserved for Tod's Back and Forward navigation. At an uneven split, choose the slot that best lines up with the current one. A high-contrast border identifies the slot receiving input. The border becomes inactive when the window loses focus. Panels retain their own control-level focus cues.

Open the command palette with Command-K. **Set Panel** searches collections and other panel types and applies the selection to the focused slot. It is available during everyday use and layout editing. Replacing one assignment leaves other assignments intact.

Open the **Layout** menu from the window header or with Command-Option-L, or run its commands directly from the palette. The focused slot can be split on either axis, resized, spanned, or removed. A split preserves the source and focuses its new empty neighbor. Removing a slot expands its sibling. Drag any divider to resize adjacent regions, including nested splits. The arrangement updates as you drag. Undo and redo cover every layout change ([REQ-UNDO-01](../redesign/undo-and-activity.md#req-undo-01--undo-and-redo-every-action)).

A slot can span columns or rows. **Span Right** (or Left, Up, Down) extends the focused slot across its neighbor on that side, and the neighbor moves beside the rest of the slot's old column. For example, a slot below one column spans right to run below both. The command appears only where it is possible. To reverse it, undo or span the neighbor back.

Use Command-Option-Shift and an arrow to push the focused slot's edge in that direction. The whole shared divider moves and highlights, while focus stays in the slot. Hold the arrow to repeat until the adjacent slots reach their minimum size. Window edges stay fixed. One hold counts as one undoable change. To push the divider back, focus a slot on the other side or use **Resize Slot…** to shrink from the current slot.

## REQ-FOLLOW-01 · Choose what a panel follows

An inspector or a conversation shows one item. The panel that shows the item chooses where it comes from, so each has exactly one source. The setting is the **pin** in the slot's title bar. It opens a menu:

| Choice | The panel shows | Title bar |
|---|---|---|
| **Any panel** (default) | The last item selected in any panel | Pin outline |
| **A panel in this view**, listed by name | The last item selected in that panel | Pin outline and the panel's name |
| **Only this item** | The item it shows now, until changed | Filled pin |

- **Selecting** is a click, or Enter on a collection row. Moving the cursor in a collection selects nothing. In the [Shepherd and Resolve blockers](../redesign/supervision.md) panels, the task under the cursor is the selected one.
- **Where the pin appears:** only on panels that show one item from elsewhere, which today are the inspector and the conversation. A collection has none.
- **What can be followed:** a collection, the Shepherd, Resolve blockers, or an inspector. Choices that would form a loop are left out. Panels with the same name are numbered.
- **Keyboard:** Command-Option-P opens the menu for the focused slot. **Follow…** is also in the Layout menu and the palette.
- As the menu highlights a panel, that slot is outlined. Pointing at the panel's name in the title bar outlines it too. In a narrow slot the name is left out and shows on hover.
- A link belongs to the slot, so it stays when the followed collection is swapped for another.
- If the followed slot is removed, or no longer holds a panel that can be followed, the panel goes back to **Any panel** and a toast says so.
- Links are saved with the view, and a copied view links to its own copies. Each change is one undo step, and undoing a removed slot restores the links to it.
- Following never stops an agent: the conversation left behind goes on ([REQ-CHAT-01](../redesign/conversation.md)).
- An unsent message is kept with its conversation and is there on the way back.

**Links inside an inspector** open in that inspector. One that follows a panel goes back to it at that panel's next selection. One pinned to an item leaves the link to another inspector.

**When no inspector shows the item**, Enter on it, or a link from a pinned inspector, opens a floating inspector in the same window. Opening it moves keyboard focus into its body, so the number keys answer a decision without a click. Escape closes it and returns focus to where it was. A link inside it opens in it. It is a peek ([peek, then dock](../redesign/visual-language.md)): its dock button keeps it as an inspector slot pinned to the item.

**Acceptance** — Put two collections and two inspectors in a view and pair them. Select in each collection and see only its own inspector change. Remove one collection: its inspector says it now follows any panel. Undo, and the pair is back. Do all of it from the keyboard.

## Windows and overlays

**New Window** starts with one empty slot. **Pop Out Panel** opens a window with the source panel's configuration, leaving the source assignment intact. The new window can be split, edited, and saved like any other window: it shows a view, and every window on the data root saves into the same views. Window switching follows platform conventions. Whole-session restoration (which windows were open) is a separate decision.

The palette, pickers, and confirmations return focus predictably when dismissed. Toasts briefly acknowledge completed actions without taking keyboard focus. Errors that require a response stay visible until acted on or dismissed.

## Interactive mockup

The [ZGX design mockup](../redesign/mockup/README.md) (`doc/redesign/mockup/index.html`) shows the current design. The prototype below is older: it still has **Set Detail Target…**, which REQ-FOLLOW-01 replaces.

The standalone macOS prototype uses mock data and its own local preferences. It remembers saved views and the main window's latest applied arrangement. Other windows can save their own views. The production shell can be developed alongside Tod's existing UI and connected to shared services when the interaction model is ready.

From the repository root, run:

```sh
./prototypes/shell/run.sh
```
