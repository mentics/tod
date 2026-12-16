# Panel types

A view is a layout of slots, and each slot holds one panel ([slots and views](../ui/shell-redesign.md)). These are the panel types a slot can hold. Set Panel in the [command palette](command-palette.md) offers them, along with every saved collection.

| Panel type | Shows |
|---|---|
| [Collection](collection-panel.md) | The items a collection config selects, with the config widget above them. Browse and mark items, and see the scope of a bulk action before it runs |
| Inspector | The selected item's relevant fields, relationships, effective obligations, history, and actions. It follows a collection's selection or stays pinned to an item |
| [Conversation](conversation.md) | A chat with an agent about a visible target, with structured results alongside a short reply |
| Settings | Individual flags and numbers, and the larger managers that live inside it (below) |

Every panel follows [CON-KEYBOARD-01](product-definitions.md#con-keyboard-01--operate-every-component-by-keyboard). A command behaves the same whether it comes from the palette, a menu, or a shortcut. Marked rows and the cursor are distinct. A conversation draft stays on its original target while the user browses elsewhere.

## Inside Settings

Settings holds plain settings (a theme, a hover delay) and also the places where larger things are managed. These are parts of Settings, not panel types of their own:

- **Appearance** — theme and hover delay.
- **Lifecycle editor** — author and publish workflows ([Lifecycle workflows](lifecycles.md)).
- **Locations** — where a node's files come from (this machine, a dev container, a cloud sandbox).

**Open** — The complete list of Settings sections, and how a section is reached from the palette.

## What is not a panel type

Anything that is a set of items is a collection with a config: work waiting on the user, failed or blocked work, metric alerts. Such a config is saved data, never code. **Open** — Whether activity and changes ([undo and activity](undo-and-activity.md)) can be a collection with the filtering and search it needs, or needs a panel of its own. Try it in the mockup against the real data first.
