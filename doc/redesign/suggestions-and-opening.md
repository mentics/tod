# Suggestions and opening a task's work

Both are sections of the inspector. Neither runs on the window's thread.

## REQ-SUGGEST-01 · Take up out-of-scope work, or not

A suggestion is work an agent found outside its task, most often a follow-up ticket.

- The inspector lists a task's suggestions after its obligations, in any state, done included, with the likely duplicates (each a link) or why none were looked for. A task with none shows no section.
- **Accept** creates the ticket exactly as written. **Dismiss** records the decline. The decided one stays as one muted line, linking to its ticket.
- A refusal is shown on the suggestion, which stays open.
- A suggestion is never a request: it does not make a task wait on the user or stop a run.

## REQ-OPEN-01 · Open a task's work where it is

- **Open a shell**, **Open in Zed** and **Continue in a terminal** use the task's Files directory, on this machine, in a dev container or in a cloud sandbox, making its worktree or sandbox first when it has none.
- **Continue in a terminal** resumes the task's latest agent session in the agent's own CLI, or starts its agent there when it has none. It is refused while an agent is at work on the task.
- Code named in the text (`src/a.rs:12`) in a request, description, obligation, plan step, review finding or suggestion is a link that opens that line in the task's directory. Text inside a button or an option is not linked: a click there answers.
- Each step shows under the buttons and as a toast. A failure stays under the buttons, to read and copy. A container with no SSH server offers **Install OpenSSH in the container**.

**Open** — Code named in a chat reply is not linked yet, and a chat of the Conversation panel cannot be continued in a terminal: both wait for chats to move to `tod-agentd`.
