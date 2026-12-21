use tod_store::outline::DisplayTitle as _;
use std::cell::RefCell;
use std::rc::Rc;

use crate::ui::item_list::ItemDrag;
use crate::views::obligations::DRAG_LIST as OBLIGATION_DRAG_LIST;
use gpui::{
    Context, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement, StatefulInteractiveElement, Styled,
    SharedString, WeakEntity, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::IndexPath;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::Input;
use gpui_component::input::InputState;
use gpui_component::list::{ListDelegate, ListItem, ListState};
use gpui_component::menu::PopupMenu;
use gpui_component::tag::Tag;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Sizable, StyledExt, h_flex};

use super::TaskListView;
use super::model::TaskItem;
use super::standing::{self, Counts, Glyph, Mark, Shape, Tone};
use tod_core::next_actor::NodeStanding;
use super::row_menu::{RowMenuKind, popup_anchor, popup_at, row_menu_anchor};

/// Checkvist-style uniform tree row height.
pub const TREE_ROW_HEIGHT: gpui::Pixels = gpui::px(28.0);
/// Horizontal step per depth level — child chevron aligns with parent text start.
const TREE_LEVEL_STEP: f32 = 18.0;
const TREE_CHEVRON_WIDTH: f32 = 16.0;

#[derive(Debug, Clone)]
pub enum RowAction {
    OpenEdit {
        task_id: String,
    },
    InlineEdit {
        task_id: String,
    },
    ToggleTagFilter {
        task_id: String,
        tag: String,
    },
    ActionsControl {
        task_id: String,
    },
    ShellsControl {
        task_id: String,
    },
    LifecycleControl {
        task_id: String,
        _lifecycle: String,
    },
    ToggleCollapsed {
        task_id: String,
    },
    /// Ctrl+click: add the row to, or take it out of, the marked set.
    ToggleMark {
        task_id: String,
    },
    OpenObligations {
        task_id: String,
    },
    DropObligation {
        task_id: String,
        obligation_id: uuid::Uuid,
    },
    RefreshGenerator {
        task_id: String,
    },
    OpenExternal {
        task_id: String,
    },
    /// A click on the ticket id shown in the row's title.
    OpenTicket {
        task_id: String,
    },
    FlipGeneratorSort {
        task_id: String,
    },
    ToggleGeneratorFilter {
        task_id: String,
    },
    /// The row's Accept chip (or Space). A no-op if the row's generator has
    /// no quick-accept destination configured — the handler checks
    /// `accept_ready` itself.
    AcceptTicket {
        task_id: String,
    },
    /// Right-click anywhere on the row: select it and open the context menu.
    OpenContextMenu {
        task_id: String,
        position: gpui::Point<gpui::Pixels>,
    },
    /// The row's attention badge (needs-you count).
    #[cfg(test)]
    OpenTaskPanel {
        task_id: String,
    },
}

pub struct TaskListDelegate {
    items: Vec<TaskItem>,
    selected_index: Option<IndexPath>,
    tag_filter: Option<String>,
    action_sink: Rc<RefCell<Vec<RowAction>>>,
    editing_id: Option<String>,
    inline_edit_input: Option<Entity<InputState>>,
    open_row_menu: Option<(RowMenuKind, String)>,
    row_menu: Option<Entity<PopupMenu>>,
    /// Generator node whose filter popup is open, and the input it edits. The
    /// popup is drawn by the generator's own row so it lands under the chip
    /// that opened it.
    generator_filter_open: Option<String>,
    generator_filter_input: Option<Entity<InputState>>,
    /// The view that owns this delegate, for row popups that drive it directly.
    view: Option<WeakEntity<TaskListView>>,
    recently_updated: std::collections::HashSet<String>,
    /// Rows marked for a multi-node action (Space / Ctrl+click).
    marked: std::collections::HashSet<String>,
    /// Who is next for each node (`tod_core::next_actor`), as the host last
    /// said: what the status cell draws.
    standings: std::collections::HashMap<String, NodeStanding>,
    /// What is below each node, for a collapsed branch.
    below: std::collections::HashMap<String, Counts>,
}

impl TaskListDelegate {
    pub fn new(items: Vec<TaskItem>, action_sink: Rc<RefCell<Vec<RowAction>>>) -> Self {
        Self {
            items,
            selected_index: None,
            tag_filter: None,
            action_sink,
            editing_id: None,
            inline_edit_input: None,
            open_row_menu: None,
            row_menu: None,
            generator_filter_open: None,
            generator_filter_input: None,
            view: None,
            recently_updated: std::collections::HashSet::new(),
            marked: std::collections::HashSet::new(),
            standings: std::collections::HashMap::new(),
            below: std::collections::HashMap::new(),
        }
    }

    pub fn set_standings(
        &mut self,
        standings: std::collections::HashMap<String, NodeStanding>,
        below: std::collections::HashMap<String, Counts>,
    ) {
        self.standings = standings;
        self.below = below;
    }

    pub fn set_marked(&mut self, marked: std::collections::HashSet<String>) {
        self.marked = marked;
    }

    pub fn set_recently_updated(&mut self, recently_updated: std::collections::HashSet<String>) {
        self.recently_updated = recently_updated;
    }

    pub fn set_row_menu(
        &mut self,
        open: Option<(RowMenuKind, String)>,
        menu: Option<Entity<PopupMenu>>,
    ) {
        self.open_row_menu = open;
        self.row_menu = menu;
    }

    pub fn set_generator_filter(
        &mut self,
        open: Option<String>,
        input: Entity<InputState>,
        view: WeakEntity<TaskListView>,
    ) {
        self.generator_filter_open = open;
        self.generator_filter_input = Some(input);
        self.view = Some(view);
    }

    pub fn set_inline_edit(
        &mut self,
        editing_id: Option<String>,
        inline_edit_input: Entity<InputState>,
    ) {
        self.editing_id = editing_id;
        self.inline_edit_input = Some(inline_edit_input);
    }

    pub fn set_items(&mut self, items: Vec<TaskItem>) {
        self.items = items;
    }

    pub fn items(&self) -> &[TaskItem] {
        &self.items
    }

    pub fn items_count(&self) -> usize {
        self.items.len()
    }

    pub fn selected_item(&self) -> Option<&TaskItem> {
        self.selected_index.and_then(|ix| self.items.get(ix.row))
    }

    pub fn set_tag_filter(&mut self, tag_filter: Option<String>) {
        self.tag_filter = tag_filter;
    }
}

impl ListDelegate for TaskListDelegate {
    type Item = ListItem;

    fn items_count(&self, _section: usize, _cx: &gpui::App) -> usize {
        self.items.len()
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<Self::Item> {
        let item = self.items.get(ix.row)?.clone();
        let selected = self.selected_index.map(|s| s.eq_row(ix)).unwrap_or(false);
        let tag_filter = self.tag_filter.clone();
        let sink = self.action_sink.clone();
        let chip_border = cx.theme().muted_foreground.opacity(0.5);
        let border = chip_border;
        let primary = cx.theme().primary;
        let secondary = cx.theme().secondary;
        let background = cx.theme().background;
        let foreground = cx.theme().foreground;
        let muted_foreground = cx.theme().muted_foreground;
        let link_color = cx.theme().link;
        let muted_bg = cx.theme().muted;
        let danger = cx.theme().danger;

        if let Some(state) = item.group_header.clone() {
            // A lifecycle group header: a label for the rows under it, not a
            // node. It is never selected; a click only folds the group.
            let id = item.id.clone();
            let collapsed = item.collapsed;
            let label = group_label(&state);
            let chevron = div()
                .w(px(TREE_CHEVRON_WIDTH))
                .flex_shrink_0()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        sink.borrow_mut()
                            .push(RowAction::ToggleCollapsed { task_id: id.clone() });
                        cx.notify();
                    }),
                )
                .child(if collapsed { "▸" } else { "▾" });
            // Laid out like a node row: the status cell's width, then the
            // depth indent, so headers line up with the nodes at their depth.
            let row = h_flex()
                .size_full()
                .items_center()
                .child(div().w(px(16.0)).flex_shrink_0())
                .child(
                    h_flex()
                        .items_center()
                        .flex_1()
                        .min_w_0()
                        .pl(px(item.depth as f32 * TREE_LEVEL_STEP))
                        .text_xs()
                        .font_semibold()
                        .text_color(muted_foreground)
                        .child(chevron)
                        .child(label),
                );
            return Some(
                ListItem::new(group_row_id(&item))
                    .aria_label(group_label(&state))
                    .selected(selected)
                    .h(TREE_ROW_HEIGHT)
                    .child(row),
            );
        }

        let is_work = item.is_work_node;
        // The ticket is drawn as an element of its own, ahead of the title.
        let title = match item.title_parts().title {
            "" => "(new item)".to_string(),
            title => title.to_string(),
        };
        let ticket_prefix = item.title_parts().ticket_prefix();
        let managed = item.managed;
        let depth_indent = px(item.depth as f32 * TREE_LEVEL_STEP);
        let task_id_toggle = item.id.clone();
        let sink_toggle = sink.clone();
        let collapsed = item.collapsed;
        let chevron_cell = div()
            .w(px(TREE_CHEVRON_WIDTH))
            .flex_shrink_0()
            .text_xs()
            .text_color(muted_foreground)
            .when(item.has_children, |el| {
                el.cursor_pointer().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        sink_toggle.borrow_mut().push(RowAction::ToggleCollapsed {
                            task_id: task_id_toggle.clone(),
                        });
                        cx.notify();
                    }),
                )
            })
            .child(if item.has_children {
                if collapsed { "▸" } else { "▾" }
            } else {
                ""
            });

        let mut chips = h_flex().gap_1().items_center().ml_auto();
        if item.linked_copy && self.recently_updated.contains(&item.id) {
            chips = chips.child(
                div()
                    .size(px(6.0))
                    .rounded_full()
                    .bg(link_color)
                    .flex_shrink_0(),
            );
        }
        if let (true, Some("linear"), Some(_)) = (
            managed,
            item.source_type.as_deref(),
            item.external_id.as_ref(),
        ) {
            let task_id_open = item.id.clone();
            chips = chips.child(action_chip(
                cx,
                border,
                primary,
                secondary,
                background,
                foreground,
                "↗".to_string(),
                selected,
                if selected { Some("X") } else { None },
                {
                    let sink = sink.clone();
                    move || {
                        sink.borrow_mut().push(RowAction::OpenExternal {
                            task_id: task_id_open.clone(),
                        });
                    }
                },
            ));
        }
        if managed && item.external_id.is_some() {
            let task_id_accept = item.id.clone();
            let ready = item.accept_ready;
            let sink = sink.clone();
            let label = if selected {
                "Accept (Space)".to_string()
            } else {
                "Accept".to_string()
            };
            chips = chips.child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .text_xs()
                    .when(ready, |el| el.cursor_pointer())
                    .border_1()
                    .border_color(border)
                    .bg(background)
                    .text_color(if ready { foreground } else { muted_foreground })
                    .opacity(if ready { 1.0 } else { 0.5 })
                    .child(label)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            if ready {
                                sink.borrow_mut().push(RowAction::AcceptTicket {
                                    task_id: task_id_accept.clone(),
                                });
                                cx.notify();
                            }
                        }),
                    ),
            );
        }
        if item.has_spec {
            let mut obl_label = format!(
                "{} req · {} con",
                item.requirement_count, item.constraint_count
            );
            // Pending incoming changes: the count joins the Spec chip, and
            // at zero nothing is added.
            if item.incoming_count > 0 {
                obl_label.push_str(&format!(" · {} incoming", item.incoming_count));
            }
            let task_id_obl = item.id.clone();
            chips = chips.child(action_chip(
                cx,
                border,
                primary,
                secondary,
                background,
                foreground,
                obl_label,
                selected,
                if selected { Some("O") } else { None },
                {
                    let sink = sink.clone();
                    move || {
                        sink.borrow_mut().push(RowAction::OpenObligations {
                            task_id: task_id_obl.clone(),
                        });
                    }
                },
            ));
        }
        if let Some(count) = item.managed_count {
            chips = chips.child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .text_xs()
                    .border_1()
                    .border_color(border)
                    .bg(background)
                    .text_color(muted_foreground)
                    .child(format!("⚙ {count}")),
            );
            let refreshing = item.generator_status.as_deref() == Some("in_progress");
            if !refreshing {
                let task_id_refresh = item.id.clone();
                chips = chips.child(action_chip(
                    cx,
                    border,
                    primary,
                    secondary,
                    background,
                    foreground,
                    "⟳".to_string(),
                    selected,
                    if selected { Some("R") } else { None },
                    {
                        let sink = sink.clone();
                        move || {
                            sink.borrow_mut().push(RowAction::RefreshGenerator {
                                task_id: task_id_refresh.clone(),
                            });
                        }
                    },
                ));
            }
            let task_id_sort = item.id.clone();
            chips = chips.child(action_chip(
                cx,
                border,
                primary,
                secondary,
                background,
                foreground,
                "⇅".to_string(),
                selected,
                if selected { Some("S") } else { None },
                {
                    let sink = sink.clone();
                    move || {
                        sink.borrow_mut().push(RowAction::FlipGeneratorSort {
                            task_id: task_id_sort.clone(),
                        });
                    }
                },
            ));
            let task_id_filter = item.id.clone();
            let filter_chip = action_chip(
                cx,
                border,
                primary,
                secondary,
                background,
                foreground,
                "🔎".to_string(),
                selected,
                if selected { Some("F") } else { None },
                {
                    let sink = sink.clone();
                    move || {
                        sink.borrow_mut().push(RowAction::ToggleGeneratorFilter {
                            task_id: task_id_filter.clone(),
                        });
                    }
                },
            )
            .into_any_element();
            let filter_popup = (self.generator_filter_open.as_deref() == Some(item.id.as_str()))
                .then(|| self.generator_filter_input.clone())
                .flatten()
                .zip(self.view.clone())
                .map(|(input, view)| {
                    generator_filter_popup(cx, input, item.id.clone(), view).into_any_element()
                });
            chips = chips.child(popup_anchor(filter_chip, filter_popup));
            match item.generator_status.as_deref() {
                Some("in_progress") => {
                    chips = chips.child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .text_xs()
                            .border_1()
                            .border_color(border)
                            .bg(background)
                            .text_color(muted_foreground)
                            .child("refreshing…"),
                    );
                }
                // Only the fact of the failure sits in the row; the message
                // itself goes to the toast and the status bar, and stays on
                // the generator's edit panel.
                Some("error") => {
                    chips = chips.child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .text_xs()
                            .border_1()
                            .border_color(danger)
                            .bg(background)
                            .text_color(danger)
                            .child("refresh failed"),
                    );
                }
                _ => {}
            }
        }
        if is_work {
            if !item.lifecycle.is_empty() {
                // The unified view (W11) may override the plain lifecycle
                // name with its status label (`state`, `state →`, `→
                // state`), precomputed by the host from `AgentRuns` and fed
                // in via `TaskListView::set_status_overrides`; the existing
                // Tasks view never calls it, so `status_override` stays
                // `None` there and this chip shows the plain lifecycle name
                // exactly as before.
                let lifecycle = lifecycle_chip_label(&item);
                let task_id_lc = item.id.clone();
                chips = chips.child(action_chip(
                    cx,
                    border,
                    primary,
                    secondary,
                    background,
                    foreground,
                    lifecycle.clone(),
                    selected,
                    if selected { Some("L") } else { None },
                    {
                        let sink = sink.clone();
                        move || {
                            sink.borrow_mut().push(RowAction::LifecycleControl {
                                task_id: task_id_lc.clone(),
                                _lifecycle: lifecycle.clone(),
                            });
                        }
                    },
                ));
            }
        }
        // The Action chip shows whenever the node resolves Agent or Files —
        // inherited values count, so it also shows on nodes with no
        // capabilities of their own. Activating it only opens the Action panel.
        if item.has_actions {
            let actions_label = if item.live_run_count > 0 {
                format!("Actions · {} running", item.live_run_count)
            } else {
                "Actions".to_string()
            };
            let task_id_actions = item.id.clone();
            chips = chips.child(action_chip(
                cx,
                border,
                primary,
                secondary,
                background,
                foreground,
                actions_label,
                selected,
                if selected { Some("F") } else { None },
                {
                    let sink = sink.clone();
                    move || {
                        sink.borrow_mut().push(RowAction::ActionsControl {
                            task_id: task_id_actions.clone(),
                        });
                    }
                },
            ));
        }
        if is_work {
            for (tag_ix, tag) in item.sorted_tags().iter().enumerate() {
                let tag = tag.clone();
                let active = tag_filter
                    .as_ref()
                    .map(|f| f.eq_ignore_ascii_case(&tag))
                    .unwrap_or(false);
                let badge = if selected && tag_ix < 10 {
                    Some(if tag_ix == 9 {
                        "0".to_string()
                    } else {
                        (tag_ix + 1).to_string()
                    })
                } else {
                    None
                };
                let sink = sink.clone();
                let tag_for_filter = tag.clone();
                let task_id_for_tag = item.id.clone();
                chips = chips.child(tag_chip(cx, tag, active, badge, move || {
                    sink.borrow_mut().push(RowAction::ToggleTagFilter {
                        task_id: task_id_for_tag.clone(),
                        tag: tag_for_filter.clone(),
                    });
                }));
            }
        }

        let mut title_row = h_flex()
            .gap_1()
            .items_center()
            .flex_1()
            .min_w_0()
            .pl(depth_indent)
            .child(chevron_cell)
            .when_some(ticket_prefix.clone().filter(|_| item.ticket_id.is_some()), |row, prefix| {
                // The generator link colors the ticket id, not the title.
                let ticket_color = if item.linked_copy {
                    // `styles.node-ticket-linked-copy`
                    crate::ui::style::color::linked_copy_text()
                } else {
                    link_color
                };
                let sink = sink.clone();
                let task_id_ticket = item.id.clone();
                row.child(
                    div()
                        .id(SharedString::from(format!("row-ticket-{}", item.id)))
                        .text_xs()
                        .font_semibold()
                        .text_color(ticket_color)
                        .underline()
                        // A done or canceled ticket is struck through.
                        .when(item.ticket_terminal, |el| el.line_through())
                        .cursor_pointer()
                        .flex_shrink_0()
                        .child(prefix)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |_, _, _, cx| {
                                cx.stop_propagation();
                                sink.borrow_mut().push(RowAction::OpenTicket {
                                    task_id: task_id_ticket.clone(),
                                });
                                cx.notify();
                            }),
                        ),
                )
            })
            .when(item.ticket_id.is_none(), |row| {
                row.when_some(ticket_prefix, |row, prefix| {
                    // A managed row with a linked copy colors its ticket id.
                    let external_color = if item.has_copies {
                        // `styles.node-ticket-has-copies`
                        crate::ui::style::color::linked_source_text()
                    } else {
                        muted_foreground
                    };
                    row.child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(external_color)
                            .when(item.ticket_terminal, |el| el.line_through())
                            .flex_shrink_0()
                            .child(prefix),
                    )
                })
            });
        if !managed && self.editing_id.as_deref() == Some(item.id.as_str()) {
            if let Some(input) = &self.inline_edit_input {
                title_row =
                    title_row.child(div().flex_1().min_w_0().child(Input::new(input).w_full()));
            }
        } else {
            let title_color = if item.title.is_empty() {
                muted_foreground
            } else if matches!(
                self.standings.get(&item.id).map(|s| &s.actor),
                Some(tod_core::next_actor::NextActor::Others { .. })
            ) {
                // A wait nobody owes anything to: out of the way.
                muted_foreground
            } else if managed {
                muted_foreground
            } else {
                foreground
            };
            title_row = title_row.child(div().flex_1().min_w_0().overflow_hidden().child(
                title_label(
                    window,
                    cx,
                    title_color,
                    title.clone(),
                    selected,
                    managed,
                    item.id.clone(),
                    sink.clone(),
                ),
            ));
        }
        if let Some(chip) = self.standings.get(&item.id).and_then(deferral_chip) {
            chips = chips.child(chip);
        }
        if item.collapsed && item.has_children {
            if let Some(below) = self.below.get(&item.id) {
                chips = chips.children(rollup_chip(below));
            }
        }
        let chips_menu_open = self.open_row_menu.as_ref().is_some_and(|(kind, id)| {
            (selected && matches!(kind, RowMenuKind::Shells | RowMenuKind::Defer)
                || matches!(kind, RowMenuKind::Context(None)))
                && id == &item.id
        });
        // A right-click menu opens where the click landed, not at the chips.
        let menu_at = self
            .open_row_menu
            .as_ref()
            .and_then(|(kind, id)| match kind {
                RowMenuKind::Context(Some(at)) if id == &item.id => Some(*at),
                _ => None,
            })
            .zip(self.row_menu.clone());
        let title_line = if chips_menu_open {
            title_row.child(row_menu_anchor(chips, self.row_menu.clone()))
        } else {
            title_row.child(chips)
        };

        let has_spec = item.has_spec;
        let drop_task_id = item.id.clone();
        let drop_sink = sink.clone();
        let marked = self.marked.contains(&item.id);
        let mark_task_id = item.id.clone();
        let mark_sink = sink.clone();
        let row_content = h_flex()
            .h(TREE_ROW_HEIGHT)
            .items_center()
            .px_2()
            .border_b_1()
            .border_color(border)
            .relative()
            .when(selected, |el| {
                el.bg(muted_bg).child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(3.))
                        .bg(primary),
                )
            })
            .when(marked, |el| {
                el.bg(primary.opacity(0.12)).child(
                    div()
                        .absolute()
                        .right_0()
                        .top_0()
                        .bottom_0()
                        .w(px(3.))
                        .bg(primary),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, event: &gpui::MouseDownEvent, _, cx| {
                    if event.modifiers.control || event.modifiers.platform {
                        mark_sink.borrow_mut().push(RowAction::ToggleMark {
                            task_id: mark_task_id.clone(),
                        });
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(MouseButton::Right, {
                let task_id = item.id.clone();
                let sink = sink.clone();
                cx.listener(move |_, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    sink.borrow_mut().push(RowAction::OpenContextMenu {
                        task_id: task_id.clone(),
                        position: event.position,
                    });
                    cx.notify();
                })
            })
            .when(has_spec, |el| {
                // An obligation dragged off the obligations panel: the same
                // payload every item list drags, so the row it came from did
                // not have to be built twice.
                el.can_drop(|any, _, _| {
                    any.downcast_ref::<ItemDrag>()
                        .is_some_and(|drag| drag.list == OBLIGATION_DRAG_LIST)
                })
                .on_drop::<ItemDrag>(cx.listener(move |_, drag: &ItemDrag, _, cx| {
                    let Ok(obligation_id) = uuid::Uuid::parse_str(&drag.key) else {
                        return;
                    };
                    drop_sink.borrow_mut().push(RowAction::DropObligation {
                        task_id: drop_task_id.clone(),
                        obligation_id,
                    });
                    cx.notify();
                }))
                .drag_over::<ItemDrag>(move |style, _, _, _| {
                    style.cursor_pointer().bg(primary.opacity(0.15))
                })
            })
            .when(!has_spec, |el| {
                el.drag_over::<ItemDrag>(|style, _, _, _| style.cursor_not_allowed())
            })
            .child(status_icon_cell(
                &item.id,
                self.standings.get(&item.id),
                item.incoming_count > 0,
            ))
            .when_some(self.standings.get(&item.id).and_then(|s| s.dependency_detail.clone()), |row, detail| {
                row.child(
                    div()
                        .id(SharedString::from(format!("row-dependency-{}", item.id)))
                        .flex_shrink_0()
                        .child(gpui_component::Icon::new(gpui_kit_assets::IconName::Lock).xsmall())
                        .tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx)),
                )
            })
            .child(pr_icon_cell(&item.id, &item))
            .child(chat_icon_cell(&item.id, &item))
            .child(title_line)
            .when_some(menu_at, |el, (at, menu)| el.child(popup_at(at, menu)));

        Some(
            ListItem::new(row_element_id(&item))
                .role(gpui::accesskit::Role::TreeItem)
                .aria_label(row_label(&item))
                .selected(selected)
                .h(TREE_ROW_HEIGHT)
                .child(row_content),
        )
    }

    fn set_selected_index(
        &mut self,
        ix: Option<IndexPath>,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) {
        self.selected_index = ix;
    }

    fn confirm(
        &mut self,
        _secondary: bool,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) {
    }
}

/// The element id of a node's row: keyed by the node's id, never its
/// position, so a control-socket selector (`#task-row-<node id>`) still finds
/// the row after the tree scrolls, filters or reorders. (The wrapper the list
/// component puts around it, `list-item-IndexPath(..)`, is positional; the
/// path suffix `#task-row-<id>` matches through it.)
pub(crate) fn row_element_id(item: &TaskItem) -> SharedString {
    SharedString::from(format!("task-row-{}", item.id))
}

/// The element id of a lifecycle group header row, keyed by its group.
fn group_row_id(item: &TaskItem) -> SharedString {
    SharedString::from(format!("task-group-{}", item.id))
}

/// What the accessibility tree (and `tree --label`) calls a node's row.
pub(crate) fn row_label(item: &TaskItem) -> String {
    match item.display_title() {
        title if title.is_empty() => "(new item)".to_string(),
        title => title,
    }
}

/// The lifecycle chip's text: the host's status label while a run is
/// working the node (`PR draft →`, already words), else the stored state
/// read as words (`PR draft`), so a node reads the same at rest and mid-run.
fn lifecycle_chip_label(item: &TaskItem) -> String {
    item.status_override
        .clone()
        .unwrap_or_else(|| tod_store::settings::lifecycle_display_name(&item.lifecycle))
}

/// The header text for a lifecycle state.
fn group_label(state: &str) -> String {
    tod_store::settings::lifecycle_display_name(state)
}

/// The fixed-width cell at the left of a row: one glyph for who is next
/// (`standing::glyph`), or the incoming-changes dot when there is none.
/// Static on purpose (a tree of animated rows would distract), and always
/// reserved so rows do not shift when the actor changes. The hover says the
/// same in words (`standing::tooltip_lines`).
fn status_icon_cell(
    task_id: &str,
    standing: Option<&NodeStanding>,
    pending_changes: bool,
) -> gpui::Stateful<gpui::Div> {
    use gpui_kit_assets::IconName;
    let cell = div()
        .id(SharedString::from(format!("row-status-{task_id}")))
        .w(px(16.0))
        .flex_shrink_0()
        .flex()
        .items_center();
    if let Some(standing) = standing {
        if let Some(glyph) = standing::glyph(standing) {
            let now = chrono::Utc::now().timestamp_millis();
            let text = standing::tooltip_lines(standing, now).join("\n");
            return cell
                .child(actor_glyph(glyph))
                .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx));
        }
    }
    if pending_changes {
        // `styles.node-status-pending-changes`: incoming changes not yet
        // checked against; rare, so it stands out from the other rows.
        return cell.child(
            gpui_component::Icon::new(IconName::CircleDot)
                .xsmall()
                .text_color(crate::ui::style::color::incoming_text()),
        );
    }
    cell
}

/// One line per linked pull request: which one, and where it stands.
fn pr_lines(prs: &[super::model::PrMark]) -> Vec<String> {
    use tod_store::github::PullState;
    prs.iter()
        .map(|pr| {
            let state = match pr.state {
                PullState::Draft => "draft",
                PullState::Open => "open, ready for review",
                PullState::Merged => "merged",
                PullState::Closed => "closed without merging",
            };
            format!("{}: {state}", pr.label)
        })
        .collect()
}

/// Hover text of one line per entry; no hover when there are none.
fn hover_lines(cell: gpui::Div, id: String, lines: Vec<String>) -> gpui::Stateful<gpui::Div> {
    let cell = cell.id(SharedString::from(id));
    if lines.is_empty() {
        return cell;
    }
    let text = SharedString::from(lines.join("\n"));
    cell.tooltip(move |window, cx| {
        gpui_component::tooltip::Tooltip::new(text.clone()).build(window, cx)
    })
}

/// `styles.node-pr`: the cell right of the status icon for the node's pull
/// request (its earliest state). Always reserved, so titles stay aligned whether or not a row
/// has one.
fn pr_icon_cell(id: &str, item: &TaskItem) -> gpui::Stateful<gpui::Div> {
    use gpui_kit_assets::IconName;
    use tod_store::github::PullState;
    let cell = hover_lines(
        div().w(px(16.0)).flex_shrink_0().flex().items_center(),
        format!("row-pr-{id}"),
        pr_lines(&item.pull_requests),
    );
    match item.earliest_pr_state() {
        Some(PullState::Draft) => cell.child(
            gpui_component::Icon::new(IconName::GitPullRequestDraft)
                .xsmall()
                .text_color(crate::ui::style::color::node_pr_draft_text()),
        ),
        Some(PullState::Open) => cell.child(
            gpui_component::Icon::new(IconName::GitPullRequest)
                .xsmall()
                .text_color(crate::ui::style::color::node_pr_open_text()),
        ),
        Some(PullState::Merged) => cell.child(
            gpui_component::Icon::new(IconName::GitMerge)
                .xsmall()
                .text_color(crate::ui::style::color::node_pr_merged_text()),
        ),
        Some(PullState::Closed) => cell.child(
            gpui_component::Icon::new(IconName::GitPullRequestClosed)
                .xsmall()
                .text_color(crate::ui::style::color::node_pr_closed_text()),
        ),
        None => cell,
    }
}

fn tone_color(tone: Tone) -> gpui::Hsla {
    use crate::ui::style::color;
    match tone {
        Tone::Running => color::node_running_text(),
        Tone::NeedsYou => color::node_needs_you_text(),
        Tone::Failure => color::node_failed_text(),
        Tone::Warning => color::node_retrying_text(),
        Tone::Muted => color::node_others_text(),
    }
}

/// `styles.node-status-working` (ring), `node-status-you` (filled triangle;
/// `-failed` with a cross, `-deferred` muted with a clock) and
/// `node-status-others` (outlined diamond; `-retrying`, `-overdue`): one
/// 16px glyph per actor.
fn actor_glyph(glyph: Glyph) -> gpui::Div {
    use gpui::{PathBuilder, canvas, point};
    let color = tone_color(glyph.tone);
    let base = div().relative().size(px(16.0)).flex_shrink_0();
    let base = match glyph.shape {
        Shape::Ring => base.child(
            div()
                .absolute()
                .top(px(1.0))
                .left(px(1.0))
                .size(px(14.0))
                .rounded_full()
                .border(px(1.5))
                .border_color(color),
        ),
        Shape::Triangle | Shape::Diamond => base,
    };
    base.child(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let at = |x: f32, y: f32| point(bounds.origin.x + px(x), bounds.origin.y + px(y));
                match glyph.shape {
                    Shape::Ring => {}
                    Shape::Triangle => {
                        let mut path = PathBuilder::fill();
                        path.move_to(at(8.0, 2.6));
                        path.line_to(at(13.6, 12.4));
                        path.line_to(at(2.4, 12.4));
                        path.close();
                        if let Ok(path) = path.build() {
                            window.paint_path(path, color);
                        }
                    }
                    Shape::Diamond => {
                        let mut path = PathBuilder::stroke(px(1.5));
                        path.move_to(at(8.0, 2.5));
                        path.line_to(at(13.0, 8.0));
                        path.line_to(at(8.0, 13.5));
                        path.line_to(at(3.0, 8.0));
                        path.close();
                        if let Ok(path) = path.build() {
                            window.paint_path(path, color);
                        }
                    }
                }
                match glyph.mark {
                    Mark::None => {}
                    // A cross cut out of the triangle's body.
                    Mark::Cross => {
                        let mut path = PathBuilder::stroke(px(1.4));
                        path.move_to(at(6.6, 7.2));
                        path.line_to(at(9.4, 10.0));
                        path.move_to(at(9.4, 7.2));
                        path.line_to(at(6.6, 10.0));
                        if let Ok(path) = path.build() {
                            window.paint_path(path, crate::ui::style::color::surface());
                        }
                    }
                    // A small clock at the lower right.
                    Mark::Clock => {
                        let mut path = PathBuilder::stroke(px(1.0));
                        let (cx0, cy0, r) = (12.2_f32, 12.2_f32, 3.0_f32);
                        let steps = 16;
                        for i in 0..=steps {
                            let a = i as f32 / steps as f32 * std::f32::consts::TAU;
                            let p = at(cx0 + r * a.cos(), cy0 + r * a.sin());
                            if i == 0 {
                                path.move_to(p);
                            } else {
                                path.line_to(p);
                            }
                        }
                        path.move_to(at(cx0, cy0 - 1.8));
                        path.line_to(at(cx0, cy0));
                        path.line_to(at(cx0 + 1.4, cy0));
                        if let Ok(path) = path.build() {
                            window.paint_path(path, crate::ui::style::color::text());
                        }
                    }
                }
            },
        )
        .absolute()
        .size_full(),
    )
}

/// `styles.node-chat-working` (a spinner, the one animated element in the
/// tree) while the chat agent works; `styles.node-chat-new` (a speech bubble
/// with a dot) once it replied or is waiting on the user and the row has not
/// been seen since. A cell of its own right of the pull-request icon, always
/// reserved so titles stay aligned.
fn chat_icon_cell(id: &str, item: &TaskItem) -> gpui::Stateful<gpui::Div> {
    use gpui_kit_assets::IconName;
    let (lines, child): (Vec<String>, Option<gpui::AnyElement>) = if item.chat_running {
        (
            vec!["The chat agent is working".to_string()],
            Some(
                gpui_component::spinner::Spinner::new()
                    .xsmall()
                    .color(crate::ui::style::color::node_chat_text())
                    .into_any_element(),
            ),
        )
    } else if item.chat_finished {
        (
            vec!["The chat agent replied; select the row to clear this".to_string()],
            Some(
                gpui_component::Icon::new(IconName::MessageSquareDot)
                    .xsmall()
                    .text_color(crate::ui::style::color::node_chat_text())
                    .into_any_element(),
            ),
        )
    } else {
        (Vec::new(), None)
    };
    hover_lines(
        div().w(px(16.0)).flex_shrink_0().flex().items_center(),
        format!("row-chat-{id}"),
        lines,
    )
    .children(child)
}

/// A deferred node's return time at its trailing edge, so the Deferred
/// filter shows when each comes back.
fn deferral_chip(standing: &NodeStanding) -> Option<gpui::Div> {
    let deferral = standing.deferred.as_ref()?;
    Some(
        div()
            .flex_shrink_0()
            .text_xs()
            .text_color(crate::ui::style::color::node_others_text())
            .child(standing::deferral_chip_text(deferral.until)),
    )
}

/// A collapsed branch's counts: whether anything below is on me.
fn rollup_chip(below: &Counts) -> Option<gpui::Div> {
    use crate::ui::style::color;
    let (text, tone) = if below.failures > 0 {
        (format!("{} failed", below.failures), color::node_failed_text())
    } else if below.requests > 0 {
        (format!("{} on you", below.requests), color::node_needs_you_text())
    } else {
        return None;
    };
    Some(div().flex_shrink_0().text_xs().text_color(tone).child(text))
}

fn title_label(
    _window: &mut Window,
    cx: &mut Context<ListState<TaskListDelegate>>,
    foreground: gpui::Hsla,
    title: String,
    selected: bool,
    managed: bool,
    task_id: String,
    sink: Rc<RefCell<Vec<RowAction>>>,
) -> impl gpui::IntoElement {
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .when(selected, |el| el.cursor_pointer())
        .child(
            div()
                .text_sm()
                .font_medium()
                .text_color(foreground)
                .overflow_hidden()
                .text_ellipsis()
                .child(title),
        )
        .when(selected, |el| {
            el.on_mouse_down(MouseButton::Left, {
                let task_id = task_id.clone();
                let sink = sink.clone();
                cx.listener(move |_, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        if !managed {
                            sink.borrow_mut().push(RowAction::InlineEdit {
                                task_id: task_id.clone(),
                            });
                        }
                    } else if event.click_count == 1 {
                        sink.borrow_mut().push(RowAction::OpenEdit {
                            task_id: task_id.clone(),
                        });
                    }
                    cx.notify();
                })
            })
        })
}

/// The generator's filter popup, drawn under its magnifying-glass chip. Clicks
/// inside it stay inside; a mouse-down anywhere else dismisses it. Its buttons
/// drive the view directly rather than through the row-action sink, so a
/// dismissal always reaches the view that owns the popup.
fn generator_filter_popup(
    cx: &mut Context<ListState<TaskListDelegate>>,
    input: Entity<InputState>,
    task_id: String,
    view: WeakEntity<TaskListView>,
) -> impl gpui::IntoElement {
    let border = cx.theme().border;
    let background = cx.theme().background;
    let muted_foreground = cx.theme().muted_foreground;
    let clear_view = view.clone();
    div()
        .min_w(px(220.))
        .p_2()
        .border_1()
        .border_color(border)
        .bg(background)
        .shadow_lg()
        .rounded_md()
        .v_flex()
        .gap_1()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_down_out(move |_, window, cx| {
            view.update(cx, |this, cx| {
                this.close_generator_filter(window, cx);
            })
            .ok();
        })
        .child(
            div()
                .text_xs()
                .text_color(muted_foreground)
                .child("Filter this generator's items"),
        )
        .child(Input::new(&input))
        .child(
            Button::new("generator-filter-clear")
                .label("Clear")
                .ghost()
                .w_full()
                .on_click(move |_, window, cx| {
                    clear_view
                        .update(cx, |this, cx| {
                            this.clear_generator_filter(&task_id, window, cx);
                        })
                        .ok();
                }),
        )
}

fn action_chip(
    cx: &mut Context<ListState<TaskListDelegate>>,
    border: gpui::Hsla,
    primary: gpui::Hsla,
    secondary: gpui::Hsla,
    background: gpui::Hsla,
    foreground: gpui::Hsla,
    label: impl Into<String>,
    selected: bool,
    badge: Option<&str>,
    on_click: impl Fn() + 'static,
) -> impl gpui::IntoElement {
    let label = label.into();
    div()
        .px_2()
        .py_0p5()
        .rounded_md()
        .text_xs()
        .cursor_pointer()
        .border_1()
        .border_color(if selected { primary } else { border })
        .bg(if selected { secondary } else { background })
        .text_color(foreground)
        .child(
            h_flex()
                .gap_1()
                .items_center()
                .when_some(badge, |row, badge| {
                    row.child(div().text_xs().opacity(0.5).child(badge.to_string()))
                })
                .child(label),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                on_click();
                // The action only reaches the view when it renders and drains
                // the sink, and nothing else here marks anything dirty.
                cx.notify();
            }),
        )
}

fn tag_chip(
    cx: &mut Context<ListState<TaskListDelegate>>,
    tag: String,
    active: bool,
    badge: Option<String>,
    on_click: impl Fn() + 'static,
) -> impl gpui::IntoElement {
    div()
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                on_click();
                cx.notify();
            }),
        )
        .child(
            h_flex()
                .gap_1()
                .items_center()
                .when_some(badge, |row, b| {
                    row.child(div().text_xs().opacity(0.7).child(b))
                })
                .child(if active {
                    Tag::primary().small().outline().child(tag)
                } else {
                    Tag::secondary().small().outline().child(tag)
                }),
        )
}

#[cfg(test)]
mod hover_tests {
    use super::*;
    use crate::views::task_list::model::PrMark;
    use tod_store::github::PullState;

    #[test]
    fn lifecycle_chip_reads_the_same_at_rest_and_mid_run() {
        use crate::ui::agent_runs::NodeRun;
        use tod_store::conversation::ProtocolKind;
        let mut item = crate::views::task_list::fixtures::large_fixture_set(1).remove(0);
        item.lifecycle = "pr_draft".into();
        item.status_override = None;
        assert_eq!(lifecycle_chip_label(&item), "PR draft");
        let run = NodeRun {
            conversation_id: Some(uuid::Uuid::new_v4()),
            protocol: ProtocolKind::GateCheck,
            running: true,
            from_state: None,
            to_state: None,
        };
        item.status_override = Some(crate::unified::status_label::text("pr_draft", &[run]).to_string());
        assert_eq!(lifecycle_chip_label(&item), "PR draft \u{2192}");
    }

    // What the status glyph's hover says is `standing::tooltip_lines`'s,
    // tested there.
    #[test]
    fn pr_hover_names_each_pull_request_and_its_state() {
        let prs = [
            PrMark { label: "acme/widgets#1".into(), state: PullState::Draft },
            PrMark { label: "acme/widgets#3".into(), state: PullState::Merged },
        ];
        assert_eq!(
            pr_lines(&prs),
            ["acme/widgets#1: draft", "acme/widgets#3: merged"]
        );
    }

    #[test]
    fn row_id_follows_the_node_and_label_is_ticket_then_title() {
        let mut item = crate::views::task_list::fixtures::large_fixture_set(1)[0].clone();
        item.id = "0190aaaa-0000-7000-8000-000000000001".into();
        item.ticket_id = Some("COF-12".into());
        item.title = "Fix the bom import".into();
        assert_eq!(row_element_id(&item).as_ref(), "task-row-0190aaaa-0000-7000-8000-000000000001");
        assert_eq!(row_label(&item), "COF-12: Fix the bom import");
        // The same node keeps its id wherever it sits in the list.
        let mut moved = item.clone();
        moved.depth += 3;
        assert_eq!(row_element_id(&moved), row_element_id(&item));
        item.ticket_id = None;
        assert_eq!(row_label(&item), "Fix the bom import");
        item.title.clear();
        assert_eq!(row_label(&item), "(new item)");
    }
}
