# Window

The new tod GUI on ZGX, interactive with mock data from `doc/redesign`: the thing to iterate on. Click inside it first so it takes the keyboard.

- **Title bar**: the view picker (⌘⌥V: switch, new or copy, rename, delete; changes save themselves), the **Layout** menu, **Search tod** (⌘K), Settings (gear, ⌘,), keyboard reference.
- **Slots**: Layout menu (⌘⌥L) to split right or below, span a neighbour's column or row, set the panel, resize, remove. ⌘⌥ arrows focus a slot, ⌘⌥⇧ arrows push its edge, or drag a divider. ⌘P sets the panel. An item or chat with no slot of its own opens as a floating panel.
- **Workbench view**: three slots, as `doc/redesign/workbench.md` starts. The **collection panel** (config name as the disclosure, chip strip, rows with an icon area (type, status, flags) and chosen fields, groups with counts, marks distinct from the cursor). The **inspector** (fields, relationships you can follow, effective obligations with their source, the decision card, activity). The **conversation panel** (visible target, kept while a message is unsent, sessions, structured results beside a short reply, composer with model picker).
- **Settings**: pages on the left, settings on the right. `/` finds a setting; ↑↓ move, ↵ changes, ←→ pick a choice or open and close an entry. Changes save at once and can be undone; the arrow beside a control puts back its default. Secrets are never shown again. Shortcuts can be changed, and every hint follows. Pages are drawn from one list, `TodZ.SETTINGS`.
- **Settings › Lifecycle workflows**: pick one to see it as a graph. Duplicate one or add a draft; pan and zoom it (GraphView); select a step or a route to see its action or its typed condition in the inspector.
- A decision answered with 1 or 2 in the inspector or the conversation updates both.
- **Shepherding** and **Resolve blockers** views: the two panels for supervising many tasks. The status bar's counts open them. The mock agents take a step every 5 seconds, so tasks move between groups while you watch.
- **What a panel follows**: the pin in the title bar of an inspector or conversation (⌘⌥P) chooses any panel, one panel, or only the item shown. The menu outlines the panel it names, and the title bar then shows that name (`doc/ui/shell-redesign.md`).
- **Undo and redo**: ⌘Z and ⌘⇧Z cover layout, views, collections, marks, decisions, tags, workflows and settings. The **Activity** panel (⌘K, Activity) lists what you did; undo back to an entry or redo up to it. A sent message is listed as one that can't be undone.

Not modelled: saving to disk (a reload starts over), detail targets, and more than one window.

F1 shows the keys that work where focus is now; ⇧F1 keeps them open as a Keys slot on the right that follows focus.
