//! A shortcut for a command that has none (REQ-KEYS-01, Settings side only).
//!
//! The assignments are kept in one JSON file in the data root. A combination
//! already used by another command, or the window's own, is refused and names its
//! owner. Dispatching the key is the palette's part and is not built here
//! (`settings.md` marks "from the palette" **Open**).

use crate::appearance::Shortcut;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::Path};

pub const FILE: &str = "zgx-command-keys.json";

/// A command that can be given a key, in the order Settings lists them.
pub struct Command {
    pub id: &'static str,
    pub name: &'static str,
    pub hint: &'static str,
    pub group: &'static str,
}

pub const COMMANDS: &[Command] = &[
    Command { id: "split-right", name: "Split right", hint: "Adds a slot beside this one.", group: "Views and slots" },
    Command { id: "split-below", name: "Split below", hint: "Adds a slot under this one.", group: "Views and slots" },
    Command { id: "remove-slot", name: "Remove the slot", hint: "Its space goes to the slots around it.", group: "Views and slots" },
    Command { id: "new-view", name: "New view", hint: "Starts from the current one, or empty.", group: "Views and slots" },
    Command { id: "activity", name: "Show Activity", hint: "What you did, to undo or redo.", group: "Panels" },
    Command { id: "new-collection", name: "New collection", hint: "In a collection panel.", group: "Panels" },
    Command { id: "pin", name: "Pin task", hint: "A palette command for the selected tasks.", group: "Palette commands" },
    Command { id: "pause", name: "Pause runner", hint: "A palette command for the selected task.", group: "Palette commands" },
    Command { id: "resume", name: "Resume runner", hint: "A palette command for the selected task.", group: "Palette commands" },
    Command { id: "conversation", name: "Chat with an agent about this", hint: "A palette command for the selected task.", group: "Palette commands" },
    Command { id: "edit-collection", name: "Edit collection", hint: "A palette command for the open collection.", group: "Palette commands" },
    Command { id: "shortcuts", name: "Keyboard shortcuts", hint: "A palette command.", group: "Palette commands" },
];

/// What the window itself uses, which no command may take.
const WINDOW: &[(&str, Shortcut)] = &[
    ("Search tod", Shortcut { key: 'k', primary: true, alt: false, shift: false }),
    ("Choose this slot’s panel", Shortcut { key: 'p', primary: true, alt: false, shift: false }),
    ("Undo", Shortcut { key: 'z', primary: true, alt: false, shift: false }),
    ("Redo", Shortcut { key: 'z', primary: true, alt: false, shift: true }),
    ("Layout menu", Shortcut { key: 'l', primary: true, alt: true, shift: false }),
    ("Switch view", Shortcut { key: 'v', primary: true, alt: true, shift: false }),
];

#[derive(Clone, PartialEq, Default, Debug, Serialize, Deserialize)]
pub struct CommandKeys {
    pub keys: BTreeMap<String, Shortcut>,
}

impl CommandKeys {
    pub fn load(root: &Path) -> Result<Self, String> {
        let path = root.join(FILE);
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map_err(|error| format!("Could not read {}. {error}", path.display())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(format!("Could not read {}. {error}", path.display())),
        }
    }

    pub fn save(&self, root: &Path) -> Result<(), String> {
        let path = root.join(FILE);
        let write = || -> io::Result<()> {
            fs::create_dir_all(root)?;
            let temporary = path.with_extension("json.tmp");
            fs::write(&temporary, serde_json::to_string_pretty(self).map_err(io::Error::other)?)?;
            fs::rename(&temporary, &path)
        };
        write().map_err(|error| format!("Could not write {}. {error}", path.display()))
    }

    /// What already uses `shortcut`, other than command `except`.
    pub fn owner(&self, shortcut: Shortcut, follow: Shortcut, except: &str) -> Option<String> {
        if let Some((name, _)) = WINDOW.iter().find(|(_, key)| *key == shortcut) {
            return Some((*name).to_string());
        }
        if shortcut == follow {
            return Some("What a panel follows".to_string());
        }
        self.keys.iter().find(|(id, key)| **key == shortcut && id.as_str() != except).map(|(id, _)| {
            COMMANDS.iter().find(|command| command.id == id).map_or(id.clone(), |command| command.name.to_string())
        })
    }

    /// Give `id` the key, or say what already has it.
    pub fn assign(&mut self, id: &str, shortcut: Shortcut, follow: Shortcut) -> Result<(), String> {
        if let Some(owner) = self.owner(shortcut, follow, id) {
            return Err(format!("{} is already {owner}.", shortcut.label()));
        }
        self.keys.insert(id.to_string(), shortcut);
        Ok(())
    }

    pub fn remove(&mut self, id: &str) {
        self.keys.remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: char, primary: bool, alt: bool, shift: bool) -> Shortcut {
        Shortcut { key: c, primary, alt, shift }
    }

    #[test]
    fn a_combination_in_use_names_its_owner() {
        let follow = Shortcut::follow();
        let mut keys = CommandKeys::default();
        let split = key('j', true, true, false);
        keys.assign("split-right", split, follow).unwrap();
        assert!(keys.assign("split-below", split, follow).unwrap_err().contains("Split right"));
        assert!(keys.assign("pin", key('k', true, false, false), follow).unwrap_err().contains("Search tod"));
        assert!(keys.assign("pin", follow, follow).unwrap_err().contains("What a panel follows"));
        // A command may be given the key it already has.
        keys.assign("split-right", split, follow).unwrap();
        keys.remove("split-right");
        keys.assign("split-below", split, follow).unwrap();
    }

    #[test]
    fn command_ids_are_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for command in COMMANDS {
            assert!(seen.insert(command.id), "{}", command.id);
        }
    }

    #[test]
    fn saves_reloads_and_refuses_a_broken_file() {
        let dir = std::env::temp_dir().join(format!("tod-zgx-keys-{}", uuid::Uuid::new_v4()));
        assert_eq!(CommandKeys::load(&dir).unwrap(), CommandKeys::default());
        let mut keys = CommandKeys::default();
        keys.assign("pin", key('j', true, true, false), Shortcut::follow()).unwrap();
        keys.save(&dir).unwrap();
        assert_eq!(CommandKeys::load(&dir).unwrap(), keys);
        fs::write(dir.join(FILE), "nope").unwrap();
        assert!(CommandKeys::load(&dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
