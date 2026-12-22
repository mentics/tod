# Command palette

One overlay, opened with ⌘K from the title bar's Search button, for finding things and running commands without leaving the keyboard. It is a button in the title bar, never a text field ([visual language](visual-language.md)).

## REQ-PALETTE-01 · Find items and run commands from one place

The palette finds items, saved collections, and commands. A command applies to the focused panel or to the selected items, and shows the exact scope before it runs. A command behaves the same from the palette, a menu, or a shortcut, and shows its shortcut wherever it is offered. A task's own commands (its [runner's](panel-types.md#runner-actions), its conversation) are listed first and act on the current task: the one in the focused inspector, else the collection's current row.

- **Set Panel** puts a collection or another [panel type](panel-types.md) into the focused slot ([slots and views](../ui/shell-redesign.md)).
- **New collection** and **Open collection** are palette commands as well as panel menu entries ([collection panel](collection-panel.md#req-collection-02--save-and-manage-configs)).
- Layout commands (split, resize, span, remove) run from the palette as well as the Layout menu.
- An empty query lists the commands (Set Panel for each panel type, New and Open collection, the layout commands, view commands), then the views, collections and Settings pages. A search ranks a command, view, collection or Settings page above an item for an equal match ("shepherd" finds the Shepherding view and its Settings page before any item), and shows at most 100 item rows.
- Every Settings page and every Settings section ([settings](settings.md#pages-and-sections)) is a result. A section is found by searching (an empty query lists pages, not sections), shows its page beside it, and choosing it opens Settings in the focused slot, jumps to the page, scrolls to the section and focuses its first control.
- Escape closes it and returns focus to where it was.

**Acceptance** — Press ⌘K, type part of a collection's name, set it as the focused slot's panel, and see focus return to that slot. Run a command that acts on marked rows and see its scope first.

**Decided** — Ranking is the order above with the bounded frequency boost (counted by command, from the palette, menus and keys), alphabetical otherwise; recent use does not influence it. The counts are kept in the data root's `tod.db` (machine-local, like command shortcuts), so every window and a new `--state` file share them. Shift+Enter on a command gives it a shortcut. **Open** — the full command list.
