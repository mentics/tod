//! What `tod --smoke-test` does in a conversation, by pointer and keyboard as
//! a user would.

use super::{Ask, Panel};
use crate::smoke_support;
use std::time::Duration;
use tod_core::chat::changes::Change;
use uuid::Uuid;
use zgx::{
    compose::ViewHandle,
    image::ImageData,
    input::{InputEvent, PointerButton},
    platform::{FilePicker, Pending, Platform, PlatformService},
    widgets::{Ui, WeakUi},
};

/// A clipboard with one image on it.
struct Pasted;

impl Platform for Pasted {
    fn clipboard_text(&self) -> Option<String> {
        None
    }
    fn set_clipboard_text(&self, _: String) -> bool {
        false
    }
    fn clipboard_image(&self) -> Pending<Option<ImageData>> {
        Box::pin(std::future::ready(ImageData::new(2, 1, vec![255u8; 8]).ok()))
    }
    fn open_files(&self, _: FilePicker) -> Pending<Result<Vec<std::path::PathBuf>, String>> {
        Box::pin(std::future::ready(Err("not used".into())))
    }
    fn save_file(&self, _: FilePicker) -> Pending<Result<Option<std::path::PathBuf>, String>> {
        Box::pin(std::future::ready(Err("not used".into())))
    }
}

struct Smoke<'a> {
    ui: &'a WeakUi,
    panel: &'a Panel,
    view: &'a ViewHandle,
}

type Check = Result<(), String>;

/// Whether every check passed; what failed is printed.
pub(crate) async fn run(ui: &WeakUi, panel: &Panel, view: &ViewHandle) -> bool {
    let smoke = Smoke { ui, panel, view };
    let result = match smoke.changes().await {
        Ok(()) => smoke.images().await,
        failed => failed,
    };
    if let Err(why) = &result {
        eprintln!("The conversation's checks failed: {why}");
    }
    result.is_ok()
}

impl Smoke<'_> {
    fn on_screen(&self, ui: &mut Ui, id: &str) -> bool {
        ui.prepare_frame();
        self.view.find(id).is_some_and(|node| ui.scene.borrow().visible_bounds(node).is_some_and(|bounds| bounds.height > 0.))
    }

    async fn until(&self, what: &str, id: &str, there: bool) -> Check {
        for _ in 0..50 {
            let mut ui = self.ui.upgrade().ok_or("the window closed")?;
            if self.on_screen(&mut ui, id) == there {
                return Ok(());
            }
            drop(ui);
            zgx::timer::sleep(Duration::from_millis(60)).await;
        }
        Err(format!("{what}: {id} is {}on screen", if there { "not " } else { "" }))
    }

    async fn click(&self, id: &str) -> Check {
        self.until("nothing to click", id, true).await?;
        let mut ui = self.ui.upgrade().ok_or("the window closed")?;
        let node = self.view.find(id).ok_or_else(|| format!("{id} is gone"))?;
        let bounds = ui.scene.borrow().visible_bounds(node).ok_or_else(|| format!("{id} is hidden"))?;
        let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
        ui.dispatch(InputEvent::PointerDown { x, y, button: PointerButton::Primary });
        ui.dispatch(InputEvent::PointerUp { x, y, button: PointerButton::Primary });
        ui.prepare_frame();
        Ok(())
    }

    /// A chat's changes are listed; one is reversed at once, all of them only
    /// after what would be lost was shown and confirmed.
    async fn changes(&self) -> Check {
        let mut page = smoke_support::conversation(2);
        let node = page.chat.as_ref().and_then(|chat| chat.focus.node_id()).ok_or("the page is about an item")?;
        let change = |n: i64| Change {
            entity: tod_store::conversation::Entity::Obligation,
            item: Uuid::from_u128(n as u128),
            what: "Changed requirement".into(),
            on: Some("A task".into()),
            was: Some(format!("Before {n}.")),
            text: format!("After {n}."),
            notes: Vec::new(),
            unsure: None,
            actions: vec![n],
            reversed: false,
        };
        let one = format!("chat-reverse-obligation-{}", Uuid::from_u128(1));
        if let Some(chat) = &mut page.chat {
            chat.changes = (1..=3).map(change).collect();
        }
        self.panel.show_page(Ask { conversation: page.id, ..Ask::about(node) }, page);
        let id = |name: &str| self.panel.id(name);
        self.click(&id("chat-changes-open")).await?;
        self.click(&one).await?;
        self.left(2).await?;
        self.until("one change needs no confirmation", &id("chat-reverse-confirm"), false).await?;

        self.click(&id("chat-reverse-all")).await?;
        self.click(&id("chat-reverse-no")).await?;
        self.left(2).await?;
        self.click(&id("chat-reverse-all")).await?;
        self.click(&id("chat-reverse-yes")).await?;
        self.left(0).await?;
        self.until("nothing is left to reverse", &id("chat-reverse-all"), false).await
    }

    /// An image dropped or pasted is shown on the message being written and
    /// can be taken off; what is no image is refused.
    async fn images(&self) -> Check {
        let root = self.panel.chats.0.source.root();
        let result = self.images_in(&root).await;
        std::fs::remove_dir_all(&root).map_err(|error| format!("remove {}: {error}", root.display()))?;
        result
    }

    async fn images_in(&self, root: &std::path::Path) -> Check {
        let page = smoke_support::conversation(2);
        let node = page.chat.as_ref().and_then(|chat| chat.focus.node_id()).ok_or("the page is about an item")?;
        self.panel.show_page(Ask { conversation: page.id, ..Ask::about(node) }, page);

        // The clipboard's, from a stand-in: the user's own is left alone.
        let own = self.panel.chats.0.platform.replace(Some(std::rc::Rc::new(PlatformService(std::rc::Rc::new(Pasted)))));
        let pasted = self.panel.paste_image().await;
        self.panel.chats.0.platform.replace(own);
        let file = pasted?[0]["path"].as_str().map(std::path::PathBuf::from).ok_or("the pasted image has no file")?;

        self.until("the chat has no message box", "composer-toolbar", true).await?;
        self.drop_file(&file)?;
        self.until("the dropped image is not shown", "composer-attached-1", true).await?;
        let notes = root.join("notes.txt");
        std::fs::write(&notes, "not an image").map_err(|error| error.to_string())?;
        self.drop_file(&notes)?;
        self.drop_file(&file)?;
        self.until("the second image is not shown", "composer-attached-2", true).await?;
        self.until("a text file was attached", "composer-attached-3", false).await?;
        self.click("composer-attached-2-remove").await?;
        self.until("the image was not taken off", "composer-attached-2", false).await?;
        self.click("composer-attached-1-remove").await?;
        self.until("the image was not taken off", "composer-attached-1", false).await
    }

    fn drop_file(&self, path: &std::path::Path) -> Check {
        let mut ui = self.ui.upgrade().ok_or("the window closed")?;
        ui.prepare_frame();
        let node = self.view.find("composer-toolbar").ok_or("no message box")?;
        let bounds = ui.scene.borrow().visible_bounds(node).ok_or("the message box is hidden")?;
        let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
        ui.dispatch(InputEvent::FileDrop { x, y, path: path.into() });
        ui.prepare_frame();
        Ok(())
    }

    /// Wait until `n` changes are still in effect.
    async fn left(&self, n: usize) -> Check {
        let mut now = 0;
        for _ in 0..50 {
            now = self.panel.shown.with_untracked(|shown| {
                shown.as_ref().and_then(|shown| shown.chat()).map_or(0, |chat| chat.changes.iter().filter(|change| !change.reversed).count())
            });
            if now == n {
                return Ok(());
            }
            zgx::timer::sleep(Duration::from_millis(60)).await;
        }
        Err(format!("{now} changes are in effect, not {n}"))
    }
}
