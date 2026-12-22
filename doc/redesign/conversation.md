# Conversation panel

## REQ-CHAT-01 · Converse and act in the same interface

The conversation panel takes ordinary conversation with an agent, about a target the panel shows. A turn can return a short text reply alongside structured decisions, proposed tags, findings, changes, or evidence. A decision can be answered from its card in the conversation panel or in the inspector. A collection of items waiting on the user shows the same decision, so answering it in any of them answers it in all. Each shows the same evidence and the same resolved state. The user can inspect the full transcript and can tell a suggested change from a recorded change.

**Acceptance** — Start a chat from a task, switch the collection's selection without moving an open draft, and answer a structured decision with a keyboard shortcut. The updated decision appears in the inspector and the conversation, and the item leaves a collection that shows only items waiting on the user.

**Any number at once** — Conversations run in `tod-agentd` through core (`tod_core::chat`), not in the window. Any number work at the same time, several about one item included, and they go on when the panel shows another, when its slot closes and when the app quits. Nothing refuses to open an item or start a conversation because an agent is replying; one conversation takes one message at a time. Conversations about one item share its files, and a panel says so while another is working there.

**A panel is a view** — Each slot has its own panel, with its own conversation and pin; two may show the same one. It draws what its source gives it (`chat::Source` in the ZGX app) and holds no transcript, agent process or provider rule of its own. Going back to an item opens the conversation last open there.

**What it runs on** — The agent (Claude, Codex, Cursor or Antigravity), its model and its effort are picked above the transcript. They start at the item's default, and a pick overrides it for that conversation until **Use the default**. No agent process starts before a message is sent, and only the picked one starts. Cursor has no effort to pick: its models carry their own.

**Marks** — Each conversation, and each item with one, shows whether it is working, needs permission or has an unread reply ([visual language](visual-language.md)). A reply counts as seen once its panel is on screen in the front window.

See [Define and assign lifecycles](lifecycles.md#req-lifecycle-01--define-and-assign-lifecycles) for workflow authoring and execution.
