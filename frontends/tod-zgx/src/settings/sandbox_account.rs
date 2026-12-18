//! The cloud sandbox account: the Blaxel workspace and the default image, kept in
//! the data root's `sandboxes.toml` (`tod_store::fleet::sandbox`), not `tod.yml`.

use super::model::{Doc, Item, Kind, Section};
use std::path::Path;
use tod_store::fleet::sandbox::{account_settings, set_account_settings};

#[derive(Clone, PartialEq, Default, Debug)]
pub struct Account {
    pub workspace: String,
    pub image: String,
}

impl Doc for Account {
    fn load(root: &Path, _store: &super::model::Store) -> Result<Self, String> {
        let (workspace, image) = account_settings(root);
        Ok(Account { workspace, image })
    }

    fn save(&self, root: &Path, _store: &super::model::Store) -> Result<(), String> {
        set_account_settings(root, &self.workspace, &self.image).map_err(|error| format!("{error:#}"))
    }
}

pub static SECTIONS: &[Section<Account>] = &[
    Section {
        title: "Workspace",
        note: "",
        advanced: false,
        items: &[Item {
            id: "blaxel_workspace",
            name: "Blaxel workspace",
            hint: "Your team shares one. Empty turns cloud sandboxes off.",
            kind: Kind::Text { placeholder: "Off" },
            needs: None,
            read: |a| a.workspace.clone(),
            write: |a, v| {
                a.workspace = v.trim().to_string();
                Ok(())
            },
        }],
    },
    Section {
        title: "New sandboxes",
        note: "",
        advanced: false,
        items: &[Item {
            id: "sandbox_image",
            name: "Default image",
            hint: "Used when a location names none. Empty means Blaxel’s base image.",
            kind: Kind::Text { placeholder: "tod’s image" },
            needs: Some((|a| !a.workspace.is_empty(), "Set a workspace first")),
            read: |a| a.image.clone(),
            write: |a, v| {
                a.image = v.trim().to_string();
                Ok(())
            },
        }],
    },
];
