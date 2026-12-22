-- The app's one scrollbar, for every view that scrolls:
-- `ui.list { scrollbar = Scrollbar, … }`, `ui.scroll { … }`, `ui.scroll_x { … }`.
--
-- NEVER HIDE A SCROLLBAR. Whenever a view has more than it shows, its bar
-- shows: not only while it scrolls, not only under the pointer, never fading
-- out, whatever the system's own setting is
-- (doc/redesign/visual-language.md, "Scrollbars never hide").
--
-- The same bar as the Rust views' (`scrollbar_style` in src/list.rs): change
-- both together. `cargo test` (src/list.rs) fails for a scrolling view that
-- does not use it.
return {
	platform = false,
	strip = 14,
	-- (What holds it shown where the system hides scrollbars at rest.)
	hint = function(): boolean
		return true
	end,
	track_fill = true,
	-- The view's own keys scroll it: the bar is no focus stop of its own.
	focusable = false,
}
