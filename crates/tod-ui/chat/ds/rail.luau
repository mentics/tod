-- The app's scrollbar (@self/scrollbar) as a scroll view's sibling, for a view
-- whose own clip would cut its bar with its rows (the file tree's, under its
-- stuck folders). Any other view takes `scrollbar = Scrollbar` instead.
--
-- NEVER HIDE A SCROLLBAR: it shows whenever there is more than the view
-- shows, and never fades (doc/redesign/visual-language.md, "Scrollbars never
-- hide"). It takes the pointer: dragged, the view follows; pressed beside the
-- thumb, the thumb comes under the pointer and follows from there.
--
-- It lays over the scroll view: a `relative` box holds the view and, after
-- it, `Rail { offset, extent, view }`: the view's offset (the state the
-- view scrolls by), how long its content is, and how long the view is.
--
-- `ui.div { relative = true, ui.list { offset = at, … }, Rail { offset = at, extent = total, view = seen } }`

local Scrollbar = require("@self/scrollbar")

export type Length = (() -> number) | State<number>

export type Props = {
	-- The scroll view's offset: read for the thumb, written as it is dragged.
	offset: State<number>,
	-- The content's length, and the view's.
	extent: Length,
	view: Length,
	-- An id for the strip, for tools that look for it.
	id: string?,
}

-- The engine's own bar's geometry (zgx `compose_scrollbar.rs`, BUILT_IN): the
-- strip that takes the pointer, the thumb at rest and under the pointer,
-- centred across it, its ends in from the view's, the shortest thumb.
local HIT = Scrollbar.strip
local THUMB, THUMB_ACTIVE = 6, 8
local END = 2
local MIN = 20

local function read(v: Length): number
	return if type(v) == "function" then v() else v:get()
end

return ui.component(function(props: Props): Node
	local offset = props.offset
	local hovered = ui.use_state(false)
	local dragging = ui.use_state(false)
	local grab = 0

	-- Where the thumb stands: its top and length, how far it can travel,
	-- and how far the view can scroll; nothing when the content fits.
	-- (What the view and its content make, apart: a scroll moves only the
	-- thumb's top, so only that is worked out again as it scrolls.)
	type Span = { fits: boolean, length: number, travel: number, limit: number }
	local span = ui.computed(function(): Span
		local view, extent = read(props.view), read(props.extent)
		local track = view - 2 * END
		local limit = extent - view
		if limit <= 0 or track <= 0 then
			return { fits = true, length = 0, travel = 0, limit = 0 }
		end
		local length = math.max(MIN, math.min(track, track * view / extent))
		return { fits = false, length = length, travel = math.max(0, track - length), limit = limit }
	end)
	local function geometry(): (number?, number, number, number)
		local sp = span:get()
		if sp.fits then
			return nil, 0, 0, 0
		end
		local at = math.clamp(offset:get(), 0, sp.limit)
		return END + sp.travel * at / sp.limit, sp.length, sp.travel, sp.limit
	end

	local function active(): boolean
		return hovered:get() or dragging:get()
	end

	-- Where the pointer is along the track, from its start.
	local function along(e: any): number
		return e.local_y - END
	end
	local function follow(e: any)
		local top, _, travel, limit = geometry()
		if top == nil or travel <= 0 then
			return
		end
		local to = math.clamp(along(e) - grab, 0, travel)
		offset:set(to / travel * limit)
	end

	return ui.div {
		id = props.id,
		absolute = true,
		top = 0,
		bottom = 0,
		right = 0,
		w = HIT,
		aria_hidden = true,
		-- Nothing to scroll: no bar, and the pointer reaches what is under it.
		hidden = function(): boolean
			return span:get().fits
		end,
		on_hover = function(inside: boolean)
			hovered:set(inside)
		end,
		on_press = function(e)
			local top, length = geometry()
			if top == nil then
				return
			end
			-- On the thumb, it keeps its place under the pointer; beside it,
			-- the thumb's middle comes to the pointer.
			local at = along(e)
			local thumb_top = top - END
			grab = if at >= thumb_top and at <= thumb_top + length then at - thumb_top else length / 2
			dragging:set(true)
			follow(e)
		end,
		on_pointer_move = function(e)
			if dragging:peek() then
				follow(e)
			end
		end,
		on_release = function()
			dragging:set(false)
		end,
		ui.div {
			absolute = true,
			right = function(): number
				return (HIT - (if active() then THUMB_ACTIVE else THUMB)) / 2
			end,
			top = function(): number
				local top = geometry()
				return top or END
			end,
			w = function(): number
				return if active() then THUMB_ACTIVE else THUMB
			end,
			h = function(): number
				return span:get().length
			end,
			rounded = "$radius.full",
			bg = function(): string
				return if active() then "$scrollbar.thumb.active" else "$scrollbar.thumb"
			end,
			pointer_events = "none",
			aria_hidden = true,
		},
	}
end)
