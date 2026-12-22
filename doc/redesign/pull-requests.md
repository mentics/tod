# A task's pull requests

A section of the inspector, on any task that has a pull request or a repository to look in. The rules and every call to GitHub are `tod_core::pr_panel`'s; what each check means is [pull request readiness](../lifecycle/pr-readiness.md).

## REQ-PULLS-01 · See where every pull request stands

- One card for each pull request of the task, under its repository (submodules included): its title, which opens it on GitHub, its state in words, and **Copy link**.
- One that is linked, and neither merged nor closed, says where each thing that has to clear stands, each with a mark: whether it is ready, its checks, open review threads (file and line), each review bot, tod's own review of the head commit, its base branch, and people's reviews.
- **A pull request that is open while tod's review or its checks are not clear carries a warning** that says what is not clear.
- GitHub is read by itself only while the task is in a pull request state (`pr`, `pr_draft`, `pr_review`), once it has stayed selected a moment, and only for the linked pull requests: that runs no git and wakes no sandbox. **Check GitHub again** reads them anew.
- **From its branch** and **Every open one** look in each repository of the task's work. A repository with nothing to show says why (no pull request from that branch, not on GitHub, no remote). **Show** narrows the list to one state.
- The last reading stays, with its time, while the next one is on its way. One pull request or repository that cannot be read says so in its own place and hides no other.

## REQ-PULLS-02 · Change one, once it is clear what that does

While the task is in a pull request state, each linked, unfinished pull request has **Labels** (several; type to search), **State** (Draft, Ready for review) and **Reviewer** (one; the suggested first). Each list has **Refresh this list**.

- A choice is kept, also when the app closes, and sends nothing: the card says **Not sent to GitHub yet**.
- **Update pull request…** says every step in the order it happens (merging the base branch in first when it is behind, labels, state, the reviewer asked) and asks. **Cancel** comes first and keeps the choice.
- Marking it ready, or asking for a reviewer, while something is not clear is warned about in that question. tod refuses to mark a draft ready, or to ask for a review of one, until it is clear, and refuses both while a prerequisite is not released.
- A failure stays on the card after GitHub is read again. What was sent before it stays sent, and the reading shows it.
- What was sent is recorded in the task's Activity as the user's.

tod never merges or closes a pull request, and no control here does.

**Acceptance** — With a draft whose checks are running, choosing Ready for review and a reviewer changes nothing on GitHub; Update pull request… names both steps and what is not clear; Cancel leaves the choice; and a refusal is still shown once GitHub has been read again.
