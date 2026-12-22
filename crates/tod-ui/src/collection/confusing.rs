//! **This is confusing** on a request: words highlighted in it bring up the
//! button, and pressing it asks the session that read the request, or records
//! the words as a lesson (`tod_core::confusing`).

use super::{SavedCollection, Slot, draft::Pending};
use std::{cell::{Cell, RefCell}, collections::BTreeMap, rc::Rc, time::Duration};
use tod_core::confusing::{Flagged, NOTED};
use uuid::Uuid;
use zgx::{
    compose::{ViewHandle, prelude::*},
    input::{EventContext, EventPhase, InputEvent, PointerButton},
    reactive::Signal,
    widgets::WeakUi,
};

/// Flags the words of a request.
pub(crate) type Flags = Rc<dyn Fn(Uuid, String) -> Pending<Flagged>>;
/// Opens the request's conversation and says the message in it.
pub(crate) type Asks = Rc<dyn Fn(Flagged)>;

pub(crate) struct Shared {
    flags: Flags,
    asks: Asks,
    ui: WeakUi,
    /// The highlighted words, by the card (its id) they are in.
    words: Signal<Option<(String, String)>>,
    /// What the last flag of each request came to.
    said: Signal<BTreeMap<Uuid, String>>,
    /// The press being followed; a later one takes over.
    press: Cell<u64>,
}

pub(super) type Hook = RefCell<Option<Rc<Shared>>>;

impl SavedCollection {
    pub(super) fn set_confusing(&self, flags: Flags, asks: Asks, ui: WeakUi) {
        *self.confusing.borrow_mut() = Some(Rc::new(Shared {
            flags,
            asks,
            ui,
            words: self.runtime.signal(None),
            said: self.runtime.signal(BTreeMap::new()),
            press: Cell::new(0),
        }));
    }
}

impl Shared {
    /// Show what a press in `card` leaves highlighted, for as long as it is.
    fn follow(self: &Rc<Self>, saved: &SavedCollection, card: String) {
        let press = self.press.get() + 1;
        self.press.set(press);
        let shared = self.clone();
        saved.tasks.spawn(async move {
            let mut shown = None;
            loop {
                zgx::timer::sleep(Duration::from_millis(60)).await;
                if shared.press.get() != press {
                    return;
                }
                let Some(ui) = shared.ui.upgrade() else { return };
                if ui.is_selecting_text() {
                    continue;
                }
                let now = ui.text_selection_revision();
                if shown == Some(now) {
                    continue;
                }
                let words = ui.selected_text().trim().to_string();
                drop(ui);
                if shown.is_some() || words.is_empty() {
                    shared.words.set(None);
                    return;
                }
                shown = Some(now);
                shared.words.set(Some((card.clone(), words)));
            }
        });
    }

    fn flag(self: &Rc<Self>, saved: &SavedCollection, request: Uuid, words: String) {
        self.press.set(self.press.get() + 1);
        self.words.set(None);
        let (shared, pending) = (self.clone(), (self.flags)(request, words));
        saved.tasks.spawn(async move {
            let said = match pending.await {
                Ok(Flagged::Noted) => NOTED.into(),
                Ok(ask) => {
                    (shared.asks)(ask);
                    "Asked in the conversation about this request.".into()
                }
                Err(error) => format!("Could not flag this: {error}"),
            };
            shared.said.update(|all| {
                all.insert(request, said);
            });
        });
    }
}

/// `card`, which shows request `request`, with the button under it while words
/// in it are highlighted. `id` is the card's own.
pub(crate) fn flaggable(saved: &Rc<SavedCollection>, id: String, request: &str, card: View) -> View {
    let (Ok(request), Some(shared)) = (request.parse::<Uuid>(), saved.confusing.borrow().clone()) else {
        return card;
    };
    let press = {
        let (shared, saved, id) = (shared.clone(), saved.clone(), id.clone());
        move |event: &mut EventContext| {
            if event.phase == EventPhase::Capture
                && matches!(event.event, InputEvent::PointerDown { button: PointerButton::Primary, .. })
            {
                shared.follow(&saved, id.clone());
            }
        }
    };
    let button = {
        let (words, here) = (shared.words.clone(), id.clone());
        let (shared, saved, id) = (shared.clone(), saved.clone(), id.clone());
        switch_or_none(
            move || words.get().filter(|(card, _)| *card == here).map(|(_, words)| words),
            move |words, _| {
                words.map(|words| {
                    let (shared, saved, held) = (shared.clone(), saved.clone(), shared.clone());
                    let button = crate::form::action(format!("{id}-confusing"), "This is confusing", move || {
                        shared.flag(&saved, request, words.clone());
                    });
                    // Pressing it may end the highlight; it stays for the click.
                    row().child(button).on_event(move |event: &mut EventContext| {
                        if event.phase == EventPhase::Capture && matches!(event.event, InputEvent::PointerDown { .. }) {
                            held.press.set(held.press.get() + 1);
                        }
                    })
                })
            },
        )
    };
    let said = {
        let said = shared.said.clone();
        switch_or_none(
            move || said.with(|all| all.get(&request).cloned()),
            move |said, _| said.map(|said| crate::form::says(format!("{id}-flagged"), said)),
        )
    };
    // (The button is apart from what is followed: pressing it is no new highlight.)
    column().w_full().gap(8.).child(column().w_full().on_event(press).child(card)).child(button).child(said)
}

/// Smoke check: highlighting words of a request brings up the button; the
/// words go to the session that read it, or are noted.
pub(crate) async fn smoke(ui: &WeakUi, panels: &super::Panels, chat: &crate::chat::Panel, view: &ViewHandle, show: impl Fn(&str)) -> Result<(), String> {
    let saved = &panels.saved;
    let before = saved.decisions.get();
    let first = before.first().ok_or("no request to show")?.clone();
    let result = async {
        for (request, read) in [(ASKS, true), (NOTES, false)] {
            let found = super::decision::Decision {
                kind: Default::default(),
                id: request.to_string().as_str().into(),
                question: "Which cohort gets the new flow first?".into(),
                answer: None,
                text: None,
                ..first.clone()
            };
            saved.decisions.set(vec![found]);
            show(&first.item);
            let card = until(ui, view, &format!("decision-{request}-question")).await?;
            let button = card.replace("-question", "-confusing");
            if view.find(&button).is_some() {
                return Err("the button is up with nothing highlighted".into());
            }
            drag(ui, view, &card)?;
            until(ui, view, &format!("decision-{request}-confusing")).await?;
            click(ui, view, &button)?;
            if read {
                // (The conversation takes the place of a floating inspector.)
                for _ in 0..50 {
                    if chat.conversation() == Some(SESSION) {
                        break;
                    }
                    zgx::timer::sleep(Duration::from_millis(60)).await;
                }
            } else {
                until(ui, view, &format!("decision-{request}-flagged")).await?;
                if view.find(&button).is_some() {
                    return Err("the button stays after the words were flagged".into());
                }
            }
            let words = crate::smoke_support::doubles().flagged.take().ok_or("nothing was flagged")?;
            if words.0 != request || words.1.is_empty() || !"Which cohort gets the new flow first?".contains(&words.1) {
                return Err(format!("the wrong words were flagged: {words:?}"));
            }
            if read && chat.conversation() != Some(SESSION) {
                return Err("the conversation that read the request did not open".into());
            }
        }
        Ok(())
    }
    .await;
    saved.decisions.set(before);
    result
}

/// The smoke check's requests: one a session read, one none did.
pub(crate) const ASKS: Uuid = Uuid::from_u128(0xc0f1);
pub(crate) const NOTES: Uuid = Uuid::from_u128(0xc0f2);
pub(crate) const SESSION: Uuid = Uuid::from_u128(0xc0f3);

/// The id, in whichever slot, of the element named `name` once it is on screen.
async fn until(ui: &WeakUi, view: &ViewHandle, name: &str) -> Result<String, String> {
    for _ in 0..50 {
        {
            let ui = ui.upgrade().ok_or("the window closed")?;
            ui.prepare_frame();
            let found = (0..200).map(|slot| Slot(slot).id(name)).find(|id| {
                view.find(id).is_some_and(|node| ui.scene.borrow().visible_bounds(node).is_some_and(|bounds| bounds.height > 0.))
            });
            if let Some(found) = found {
                return Ok(found);
            }
        }
        zgx::timer::sleep(Duration::from_millis(60)).await;
    }
    Err(format!("{name} is not on screen"))
}

fn bounds(ui: &mut zgx::widgets::Ui, view: &ViewHandle, id: &str) -> Result<zgx::scene::Rect, String> {
    ui.prepare_frame();
    let node = view.find(id).ok_or_else(|| format!("{id} is gone"))?;
    ui.scene.borrow().visible_bounds(node).ok_or_else(|| format!("{id} is hidden"))
}

fn click(ui: &WeakUi, view: &ViewHandle, id: &str) -> Result<(), String> {
    let mut ui = ui.upgrade().ok_or("the window closed")?;
    let at = bounds(&mut ui, view, id)?;
    let (x, y) = (at.x + at.width / 2., at.y + at.height / 2.);
    ui.dispatch(InputEvent::PointerDown { x, y, button: PointerButton::Primary });
    ui.dispatch(InputEvent::PointerUp { x, y, button: PointerButton::Primary });
    Ok(())
}

/// Highlight the first words of `id`.
fn drag(ui: &WeakUi, view: &ViewHandle, id: &str) -> Result<(), String> {
    let mut ui = ui.upgrade().ok_or("the window closed")?;
    let at = bounds(&mut ui, view, id)?;
    let y = at.y + at.height.min(16.) / 2.;
    let to = at.x + at.width.min(100.);
    ui.dispatch(InputEvent::PointerDown { x: at.x + 1., y, button: PointerButton::Primary });
    for step in 1..=4 {
        ui.dispatch(InputEvent::PointerMove { x: at.x + (to - at.x) * step as f32 / 4., y });
    }
    ui.dispatch(InputEvent::PointerUp { x: to, y, button: PointerButton::Primary });
    ui.prepare_frame();
    Ok(())
}
