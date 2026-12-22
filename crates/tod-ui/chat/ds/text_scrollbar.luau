-- The app's scrollbar (@self/scrollbar) for a multi-line text box. zgx's
-- textarea scrolls its own text but draws no bar, so this is a scroll view as
-- long as the text, over the box's right edge, tied to the text's scroll both
-- ways by the host (src/text_box.rs, the Rust boxes' too). Every
-- `ui.textarea` that scrolls itself has one (`cargo test`, src/list.rs):
--
--   local bar = TextScrollbar.use()
--   ui.textarea(bar.on { … })
--   bar.view { shown = function() … end, right = 0, top = 0, bottom = 0 }
--
-- `shown`: whether the box holds more than its tallest. (Not "whether its
-- text scrolls just now": a box growing to its text eases there.)
local Scrollbar = require("@self/scrollbar")

local M = {}
M.STRIP = Scrollbar.strip

export type Place = { shown: () -> boolean, right: any, top: any, bottom: any?, h: any? }
export type Bar = { on: (props: any) -> any, view: (place: Place) -> Node }

-- Ids of boxes gone, used again: each names two values the host shares.
local free: { string } = {}
local made = 0
-- A window shows several chats, each a host of its own: the slot tells their boxes apart.
local slot = ui.shared("tod.chat.slot", 0)

function M.use(): Bar
	local id = table.remove(free)
	if not id then
		made += 1
		id = `text-box-{slot:get()}-{made}`
	end
	ui.on_cleanup(function()
		table.insert(free, id)
	end)
	local offset = ui.shared(`{id}.offset`, 0)
	local limit = ui.shared(`{id}.limit`, 0)
	local strip = ui.ref()
	return {
		on = function(props: any): any
			local p = table.clone(props)
			local on_mount = p.on_mount
			p.id = id
			p.on_mount = function(el)
				ui.invoke("text_box.follow", id)
				if on_mount then
					on_mount(el)
				end
			end
			return p
		end,
		view = function(place: Place): Node
			return ui.show(place.shown, ui.scroll {
				ref = strip,
				absolute = true,
				right = place.right,
				top = place.top,
				bottom = place.bottom,
				h = place.h,
				w = M.STRIP,
				offset = offset,
				scrollbar = Scrollbar,
				ui.div {
					w = 1,
					shrink = 0,
					h = function(): number
						return (strip.height or 0) + limit:get()
					end,
				},
			})
		end,
	}
end

return M
