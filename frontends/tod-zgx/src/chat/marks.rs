//! An item's or a conversation's bubble (`doc/redesign/visual-language.md`):
//! outlined once seen, turning while the agent works, filled when a finished
//! turn is unseen, and in the approval colour when the
//! agent waits for the user.

use tod_core::chat::Mark;
use zgx::compose::prelude::*;

/// The turning ring a working chat shows. Still where motion is reduced.
fn spinner(size: f32) -> View {
    zgx::compose::component(move |cx| {
        let turn = cx.state(0.0f32);
        let step = turn.clone();
        cx.tasks().spawn(async move {
            loop {
                zgx::timer::sleep(std::time::Duration::from_millis(80)).await;
                step.update(|angle| *angle = (*angle + 0.5) % std::f32::consts::TAU);
            }
        });
        crate::icons::icon("refresh", size).reactive_style(move || Styles::new().rotate(turn.get()))
    })
}

/// The bubble alone, `size` points.
pub(crate) fn bubble(mark: Mark, size: f32) -> View {
    let named = |view: View| view.accessible_label(mark.label());
    let colored = |view: View, color: fn(&crate::theme::Tokens) -> u32| {
        named(view)
            .reactive_style(move || Styles::new().text_color(rgba(color(crate::theme::theme()))))
    };
    match mark {
        Mark::Seen => named(crate::icons::icon("chat-round-line", size))
            .text_color(zgx::theme::tok::TEXT_TERTIARY),
        Mark::Working => colored(spinner(size), |theme| theme.status_working),
        Mark::Unread => named(crate::icons::icon("chat-round-filled", size))
            .text_color(zgx::theme::tok::TEXT_PRIMARY),
        Mark::Permission => colored(crate::icons::icon("chat-round-filled", size), |theme| {
            theme.status_approval
        }),
    }
}
