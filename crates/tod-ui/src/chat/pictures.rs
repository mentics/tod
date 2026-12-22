//! The images of messages, given to the page: its scripts read only their own
//! bundle, so the panel decodes each kept image and hands it over as
//! `host:<path>` (the attachments' `src`, [`super::page::attachments`]).

use crate::settings::jobs;
use serde_json::Value as Json;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::Arc,
};
use zgx::image::ImageData;
use zgx_desktop::TaskSpawner;
use zgx_script::ScriptHost;

pub(super) const PREFIX: &str = "host:";

/// Every image the page shows, by path: `None` while it is read, then whether
/// the page has it, or why not.
#[derive(Clone, Default)]
pub(super) struct Pictures(Rc<RefCell<BTreeMap<String, Option<Result<(), String>>>>>);

/// The images in the page's rows (`messages`) and message being written.
pub(super) fn wanted(rows: &Json, out: &mut BTreeSet<String>) {
    match rows {
        Json::Array(rows) => rows.iter().for_each(|row| wanted(row, out)),
        Json::Object(row) => {
            if let Some(path) = row.get("src").and_then(Json::as_str).and_then(|src| src.strip_prefix(PREFIX)) {
                out.insert(path.into());
            }
            row.get("attachments").into_iter().for_each(|kept| wanted(kept, out));
        }
        _ => {}
    }
}

impl Pictures {
    /// Give the page `wanted`, and take back what it no longer shows. `failed`
    /// is told when one could not be read.
    pub fn show(&self, host: &Rc<ScriptHost>, tasks: &TaskSpawner, wanted: &BTreeSet<String>, failed: impl Fn() + Clone + 'static) {
        self.0.borrow_mut().retain(|path, _| {
            let kept = wanted.contains(path);
            if !kept {
                host.image(path, None);
            }
            kept
        });
        for path in wanted {
            if self.0.borrow().contains_key(path) {
                continue;
            }
            self.0.borrow_mut().insert(path.clone(), None);
            let (file, pictures, failed) = (path.clone(), self.clone(), failed.clone());
            let (path, host) = (path.clone(), Rc::downgrade(host));
            jobs::run(
                tasks,
                move || {
                    let (width, height, rgba) = tod_core::chat::images::pixels(file.as_ref()).map_err(|error| format!("{error:#}."))?;
                    ImageData::new(width, height, rgba).map(Arc::new).map_err(|error| format!("{file} cannot be shown: {error}."))
                },
                move |read| {
                    // The panel closed, or the image left it, while it was read.
                    let Some(host) = host.upgrade() else { return };
                    if !pictures.0.borrow().contains_key(&path) {
                        return;
                    }
                    match read {
                        Ok(image) => {
                            host.image(&path, Some(image));
                            pictures.0.borrow_mut().insert(path, Some(Ok(())));
                        }
                        Err(why) => {
                            pictures.0.borrow_mut().insert(path, Some(Err(why)));
                            failed();
                        }
                    }
                },
            );
        }
    }

    /// Why an image on the page cannot be shown.
    pub fn failure(&self) -> Option<String> {
        self.0.borrow().values().flatten().find_map(|read| read.clone().err())
    }

    /// Whether the page has the image at `path`.
    pub fn has(&self, path: &str) -> bool {
        matches!(self.0.borrow().get(path), Some(Some(Ok(()))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_images_of_messages_and_of_a_draft_are_wanted_and_nothing_else() {
        let mut out = BTreeSet::new();
        wanted(&json!([{ "id": "1", "text": "host:not one", "attachments": [{ "src": "host:/a.png" }] }, { "id": "2" }]), &mut out);
        wanted(&json!([{ "kind": "image", "src": "host:/b.png" }, { "kind": "file", "src": "assets/x.svg" }]), &mut out);
        assert_eq!(out.into_iter().collect::<Vec<_>>(), ["/a.png", "/b.png"]);
    }
}
