//! A shortcut for a command that has none (REQ-KEYS-01, Settings side only).
//!
//! The assignments are kept in `tod.db` (`tod_store::machine_settings`), taken
//! in once from `zgx-command-keys.json` where a data root has that. A combination
//! already used by another command, or the window's own, is refused and names its
//! owner. Any palette command can be given a key from the palette itself
//! (Shift+Enter on it), and the window runs a command by its recorded key
//! through the palette's own path (`App::run_command_key`). A command here
//! is kept under its own id; one of the palette's with no entry in
//! [`COMMANDS`] is kept under its palette id (`shell:layout:layout-span-left`).

use crate::appearance::Shortcut;
use super::model::Store;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::Path};
use tod_store::{
    interview::{ACTOR_USER, InterviewCommand},
    machine_settings::{self, Key, Op},
};

/// The legacy file in the data root, from before the keys were in `tod.db`.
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
    Command { id: "open-collection", name: "Open collection", hint: "Shows a saved collection in the slot.", group: "Panels" },
    Command { id: "create-collection-from-selection", name: "Create collection from selection", hint: "A manual list of the marked items.", group: "Panels" },
    Command { id: "runner-menu", name: "Runner actions", hint: "What the selected task's run can do now.", group: "Palette commands" },
    Command { id: "runner-stop", name: "Stop runner now", hint: "A palette command for the selected task.", group: "Palette commands" },
    Command { id: "defer", name: "Defer task", hint: "Off your list for a time you choose.", group: "Palette commands" },
    Command { id: "resume", name: "Resume runner", hint: "A palette command for the selected task.", group: "Palette commands" },
    Command { id: "conversation", name: "Chat with an agent about this", hint: "A palette command for the selected task.", group: "Palette commands" },
    Command { id: "edit-collection", name: "Edit collection", hint: "A palette command for the open collection.", group: "Palette commands" },
];

/// Settings' ids that the palette knows by another id: the layout and view
/// commands are the shell's (`shell:<menu>:<entry>`).
const PALETTE_IDS: &[(&str, &str)] = &[
    ("split-right", "shell:layout:layout-split-right"),
    ("split-below", "shell:layout:layout-split-below"),
    ("remove-slot", "shell:layout:layout-remove"),
    ("new-view", "shell:views:new-view"),
];

/// The id a palette command's key is kept under.
pub fn storage_id(palette_id: &str) -> String {
    PALETTE_IDS.iter().find(|(_, p)| *p == palette_id).map_or(palette_id, |(s, _)| s).to_string()
}

/// The palette's id of the command a key is kept under.
pub fn palette_id(storage_id: &str) -> String {
    PALETTE_IDS.iter().find(|(s, _)| *s == storage_id).map_or(storage_id, |(_, p)| p).to_string()
}

/// A readable name for a stored id that Settings does not list.
pub fn readable(id: &str) -> String {
    let last = id.rsplit(':').next().unwrap_or(id).replace('-', " ");
    let mut chars = last.chars();
    chars.next().map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
}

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
    /// The legacy file, if the data root has one; a file that cannot be read is an error.
    fn legacy(root: &Path) -> Result<Option<Self>, String> {
        let path = root.join(FILE);
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .map(Some)
                .map_err(|error| format!("Could not read {}. {error}", path.display())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("Could not read {}. {error}", path.display())),
        }
    }

    fn need_store(store: &Store) -> Result<&crate::live::FleetAccess, String> {
        store.as_ref().ok_or_else(|| "tod has no store to keep the shortcuts in.".to_string())
    }

    fn to_stored(&self) -> machine_settings::CommandKeys {
        machine_settings::CommandKeys {
            keys: self
                .keys
                .iter()
                .map(|(id, s)| (id.clone(), Key { key: s.key, primary: s.primary, alt: s.alt, shift: s.shift }))
                .collect(),
        }
    }

    /// Off the UI thread: the stored shortcuts, taking in the legacy file first when it was not yet.
    pub fn load(root: &Path, store: &Store) -> Result<Self, String> {
        Self::need_store(store)?.run(|fleet, _| {
            let done = fleet.read(|conn| machine_settings::imported(conn, machine_settings::IMPORT_COMMAND_KEYS)).map_err(|e| format!("{e:#}"))?;
            // Taking the legacy file in is a write: a read-only window just reads.
            if !done && !crate::live::read_only() {
                let keys = Self::legacy(root)?.map(|k| k.to_stored());
                fleet
                    .interview(
                        ACTOR_USER,
                        InterviewCommand::MachineSettings(Op::ImportCommandKeys { keys, at: tod_store::outline::now_ms() }),
                    )
                    .map_err(|e| format!("Could not take in {FILE}. {e:#}"))?;
            }
            let stored = fleet.read(machine_settings::command_keys).map_err(|e| format!("Could not read the shortcuts. {e:#}"))?;
            Ok(CommandKeys {
                keys: stored
                    .keys
                    .into_iter()
                    .map(|(id, k)| (id, Shortcut { key: k.key, primary: k.primary, alt: k.alt, shift: k.shift }))
                    .collect(),
            })
        })
    }

    /// Off the UI thread.
    pub fn save(&self, store: &Store) -> Result<(), String> {
        Self::need_store(store)?.run(|fleet, _| {
            fleet
                .interview(ACTOR_USER, InterviewCommand::MachineSettings(Op::PutCommandKeys { keys: self.to_stored() }))
                .map(|_| ())
                .map_err(|e| format!("{e:#}"))
        })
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
            COMMANDS.iter().find(|command| command.id == id).map_or_else(|| readable(id), |command| command.name.to_string())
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
        assert!(keys.assign("defer", key('k', true, false, false), follow).unwrap_err().contains("Search tod"));
        assert!(keys.assign("defer", follow, follow).unwrap_err().contains("What a panel follows"));
        // A command may be given the key it already has.
        keys.assign("split-right", split, follow).unwrap();
        keys.remove("split-right");
        keys.assign("split-below", split, follow).unwrap();
    }

    #[test]
    fn a_palette_command_is_kept_under_settings_id_when_it_has_one() {
        assert_eq!(storage_id("shell:layout:layout-split-right"), "split-right");
        assert_eq!(palette_id("split-right"), "shell:layout:layout-split-right");
        assert_eq!(storage_id("defer"), "defer");
        assert_eq!(storage_id("shell:layout:layout-span-left"), "shell:layout:layout-span-left");
        // A key on a command Settings does not list names it readably when it clashes.
        let follow = Shortcut::follow();
        let mut keys = CommandKeys::default();
        let span = key('u', true, true, false);
        keys.assign("shell:layout:layout-span-left", span, follow).unwrap();
        assert!(keys.assign("defer", span, follow).unwrap_err().contains("Layout span left"));
    }

    #[test]
    fn command_ids_are_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for command in COMMANDS {
            assert!(seen.insert(command.id), "{}", command.id);
        }
    }

    #[test]
    fn a_legacy_file_reads_and_a_broken_one_is_refused() {
        let dir = std::env::temp_dir().join(format!("tod-zgx-keys-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(CommandKeys::legacy(&dir).unwrap(), None);
        let mut keys = CommandKeys::default();
        keys.assign("defer", key('j', true, true, false), Shortcut::follow()).unwrap();
        fs::write(dir.join(FILE), serde_json::to_string(&keys).unwrap()).unwrap();
        assert_eq!(CommandKeys::legacy(&dir).unwrap(), Some(keys.clone()));
        assert_eq!(keys.to_stored().keys["defer"].key, 'j');
        fs::write(dir.join(FILE), "nope").unwrap();
        assert!(CommandKeys::legacy(&dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
