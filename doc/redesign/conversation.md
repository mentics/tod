# Conversation panel

## REQ-CHAT-01 · Converse and act in the same interface

The conversation panel takes ordinary conversation with an agent, about a target the panel shows. A turn can return a short text reply alongside structured decisions, proposed tags, findings, changes, or evidence. A decision can be answered from its card in the conversation panel or in the inspector. A collection of items waiting on the user shows the same decision, so answering it in any of them answers it in all. Each shows the same evidence and the same resolved state. The user can inspect the full transcript and can tell a suggested change from a recorded change.

**Acceptance** — Start a chat from a task, switch the collection's selection without moving an open draft, and answer a structured decision with a keyboard shortcut. The updated decision appears in the inspector and the conversation, and the item leaves a collection that shows only items waiting on the user.

**Any number at once** — Conversations run in `tod-agentd` through core (`tod_core::chat`), not in the window. Any number work at the same time, several about one item included, and they go on when the panel shows another, when its slot closes and when the app quits. Nothing refuses to open an item or start a conversation because an agent is replying; one conversation takes one message at a time. Conversations about one item share its files, and a panel says so while another is working there.

**A panel is a view** — Each slot has its own panel, with its own conversation and pin; two may show the same one. It draws what its source gives it (`chat::Source` in the ZGX app) and holds no transcript, agent process or provider rule of its own. Going back to an item opens the conversation last open there.

**What it runs on** — The agent (Claude, Codex, Cursor or Antigravity), its model and its effort are picked above the transcript. They start at the item's default, and a pick overrides it for that conversation until **Use the default**. No agent process starts before a message is sent, and only the picked one starts. Cursor has no effort to pick: its models carry their own.

**Reversing its changes** — Under the header, a conversation says how many items it changed. Open, the list has one entry an item, however often the agent changed it, with its text before and now, and **Reverse** or, once reversed, **Apply again**; **Reverse all** takes every change still in effect. The word is "reverse", never "undo": it is built from the conversation's own record, not from what the user did last. Before anything the user would not expect is lost, the panel names it and waits: edits made to the item since, changes of the conversation that depend on it, and items others made inside a task it added. What was confirmed is what is done; if something changes meanwhile, it asks again. A task with a worktree or sandbox of its own is not deleted this way. A lifecycle session's changes can be read, not reversed. The rules are `tod_core::chat::changes`.

**Reading a task's sessions** — Its implementation, verification, review, fix and phase sessions open here too, from Activity. A session shows each reply as the agent writes it and says that only the task's runner continues it; there is no message box.

**"This is confusing"** — Highlight words of any request, wherever its card is, and **This is confusing** appears under it. The conversation that read the request (its triage session, while the request is open) opens in the panel with the question asked in the user's name; where none read it, the words are noted as a lesson, and the card says which. The rule is `tod_core::confusing`; what triage does with it is in [triage](../lifecycle/triage.md).

**Opening it outside tod** — A file and line a reply names (`path:line`) is a link that opens in the editor, wherever the item's files are. **Continue in a terminal**, in the title bar, goes on with the conversation in its agent's own command line, where the agent ran: the daemon lets go of the session first, and the next message here resumes it. It is refused while an agent works on the item, and for Antigravity, whose command line cannot resume one. What it came to, or why it did not open, shows under the header.

**Images** — An image pasted into the message box, or an image file copied or dropped there, is attached to the message being written: a thumbnail over the text, with a × to take it off. It goes with Send, waits in the queue with its message, and stays with the message in the transcript. Text on the clipboard wins over an image. Core makes each one a size and format agents take (`tod_core::chat::images`) and keeps it under the data root, so only its name reaches the daemon. What is no image is refused by name; an agent that takes no images says so in the transcript.

**Marks** — Each conversation, and each item with one, shows whether it is working, needs permission or has an unread reply ([visual language](visual-language.md)). A reply counts as seen once its panel is on screen in the front window.

See [Define and assign lifecycles](lifecycles.md#req-lifecycle-01--define-and-assign-lifecycles) for workflow authoring and execution.
