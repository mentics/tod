# tod on ZGX

The design system and working mockup for the **new tod GUI**: the native `frontends/tod-zgx` app (Rust + ZGX) that replaces the GPUI app. Try it full screen at [tod ZGX mockup](https://claude.ai/artifact/KzUzGnQDTNMsfZspe9xkEN) (the **Window** card is the same thing, scaled down); every other card is a part of it.

## What the new GUI is

One workbench instead of fixed screens (`doc/redesign/workbench.md`). The window is a **view**: a saved arrangement of **slots**, each holding a panel (`doc/ui/shell-redesign.md`). The title bar's picker switches views; the Layout menu splits, spans, resizes and removes slots. Every change saves itself, and ⌘Z / ⌘⇧Z undo and redo all of it (`doc/redesign/undo-and-activity.md`). Panels:

- **Collection panel**: any query over every kind of item (tasks, requirements, constraints, components, lessons), arranged by one strip of chips. A saved config has a name; the name is the disclosure that shows the strip.
- **Inspector**: one item's fields, relationships you can follow, its *effective* obligations with where each comes from (a tag, a link, the item itself), and its open decision.
- **Shepherd**: gets stalled tasks moving again and shows it live: being shepherded, up next, moving, handed to you (`doc/redesign/supervision.md`).
- **Resolve blockers**: what waits for you, one task at a time, each with a brief: the decision or the draft, a diagram, and what it affects.
- **Conversation**: talk to an agent about a visible target. A turn returns a short reply beside structured results (decisions, recorded changes, suggested changes to accept).

Around them: **Search tod** (⌘K) for items, collections and commands; **Settings** (gear): 144 settings on fifteen pages in five groups, with search and a list of what has been changed, plus the lifecycle workflows, each a graph whose steps are agent actions and whose routes are typed conditions.

## Principles

1. **Keyboard first** (`CON-KEYBOARD-01`). Every operation has a key; focus is always visible; closing a transient puts focus back.
2. **Cursor and marks are different things.** The cursor is where you are; marks are what you chose. An action names its scope (focused, marked, this group, all matches) before it runs.
3. **One item, one card, everywhere.** A decision answered in the inspector is answered in the conversation and the queue.
4. **Show the target.** Every contextual command and every conversation says what it acts on.
5. **Agents act, you decide.** Recorded changes can be reversed; changes that widen scope (a tag that brings a constraint) are suggested, not made.
6. **Colour never carries information alone** (`CON-VISUAL-01`). Every fact has a shape or a word; colour only reinforces it. Greyed out means inactive or disabled.
7. **One way per fact in a row** (`CON-VISUAL-02`). Type and status are icons in the row's icon area, never also columns. No checkboxes.

## Look

Zeron's visual language, from `frontends/tod-zgx/chat/ui/themes/zeron-{dark,light}.json` and `chat/ds/palette.luau`: a near-black glass window with raised surfaces, white-wash controls, and one **dusty violet** accent (`#9277b0` dark, `#7a55c4` light) kept for focus, marks and tags. Status is an icon, each with its own shape, and its colour reinforces it: working (spinner, `CON-VISUAL-04`; nothing pulses), needs decision (question, indigo), approval (badge, amber), planning (list, violet), waiting (clock, gray), done (check, emerald), failed (cross, red), blocked (slash, red), limited (hourglass, orange). Three themes: Dark, Light and **Monochrome**, which uses no hue at all.

Type is **Geist** for UI (13px body, 12 secondary, 11 labels), **Geist Mono** for ids, and **Instrument Serif** only for display moments (empty states, the cover). Spacing on a 4px grid; 32px controls, 24px in rows and cards, 28px rows; corners 4/6/8/12.

## Open questions

- The zgx shell's placeholder navy palette (`main.rs`) is ignored here in favour of Zeron. Confirm Zeron is the direction.
- Where does the attention queue live: a saved collection ("Needs my decision", as here), a slot of its own, or the status bar?
- Does a lifecycle route's condition editor reuse the chip strip (as drawn), or a form?
- A task's workflow run: content to come.
