//! What tod tells you about, and how (REQ-NOTIFY-01, `doc/redesign/settings.md`).
//!
//! These are the choices only. tod has no desktop or in-window notification
//! delivery yet (the one thing it hears is the orchestrator's `cloud_notify`
//! ping, which is not a notification), so nothing reads them until delivery is
//! built; turning a kind off never hides the work in any case. Kept as one JSON
//! file in the data root, next to the app's other files.

use super::model::{Doc, Item, Kind, Section, on_off, parse_int};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::Path};

pub const FILE: &str = "zgx-notifications.json";

/// Where one kind of event is shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Off,
    InTod,
    Desktop,
}

impl Delivery {
    fn key(self) -> &'static str {
        match self {
            Delivery::Off => "off",
            Delivery::InTod => "app",
            Delivery::Desktop => "desktop",
        }
    }
}

const DELIVERY: &[(&str, &str)] = &[("off", "Off"), ("app", "In tod"), ("desktop", "Desktop")];

/// One kind of event: its key, and where it goes until the user says otherwise.
pub struct EventKind {
    pub key: &'static str,
    pub default: Delivery,
}

pub const KINDS: [EventKind; 8] = [
    EventKind { key: "decision", default: Delivery::Desktop },
    EventKind { key: "stopped", default: Delivery::Desktop },
    EventKind { key: "incident", default: Delivery::Desktop },
    EventKind { key: "reply", default: Delivery::Desktop },
    EventKind { key: "review", default: Delivery::InTod },
    EventKind { key: "done", default: Delivery::InTod },
    EventKind { key: "metric", default: Delivery::InTod },
    EventKind { key: "suggest", default: Delivery::Off },
];

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Only what differs from a kind's default is stored.
    pub kinds: BTreeMap<String, Delivery>,
    pub only_when_away: bool,
    pub sound: bool,
    pub badge: bool,
    pub group_secs: u32,
    pub quiet: bool,
    pub quiet_from: u32,
    pub quiet_to: u32,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { kinds: BTreeMap::new(), only_when_away: true, sound: false, badge: true, group_secs: 10, quiet: false, quiet_from: 22, quiet_to: 8 }
    }
}

impl Prefs {
    pub fn delivery(&self, key: &str) -> Delivery {
        self.kinds
            .get(key)
            .copied()
            .or_else(|| KINDS.iter().find(|kind| kind.key == key).map(|kind| kind.default))
            .unwrap_or(Delivery::Off)
    }

    fn set_delivery(&mut self, key: &str, value: &str) -> Result<(), String> {
        let chosen = match value {
            "off" => Delivery::Off,
            "app" => Delivery::InTod,
            "desktop" => Delivery::Desktop,
            other => return Err(format!("{other} is not a way to be told.")),
        };
        self.kinds.insert(key.to_string(), chosen);
        Ok(())
    }
}

impl Doc for Prefs {
    fn load(root: &Path) -> Result<Self, String> {
        let path = root.join(FILE);
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map_err(|error| format!("Could not read {}. {error}", path.display())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Prefs::default()),
            Err(error) => Err(format!("Could not read {}. {error}", path.display())),
        }
    }

    fn save(&self, root: &Path) -> Result<(), String> {
        let path = root.join(FILE);
        let write = || -> io::Result<()> {
            fs::create_dir_all(root)?;
            let temporary = path.with_extension("json.tmp");
            fs::write(&temporary, serde_json::to_string_pretty(self).map_err(io::Error::other)?)?;
            fs::rename(&temporary, &path)
        };
        write().map_err(|error| format!("Could not write {}. {error}", path.display()))
    }
}

type P = Prefs;

macro_rules! kind_item {
    ($key:literal, $name:literal, $hint:literal) => {
        Item {
            id: concat!("notify_", $key),
            name: $name,
            hint: $hint,
            kind: Kind::Segmented(DELIVERY),
            needs: None,
            read: |p| p.delivery($key).key().to_string(),
            write: |p, v| p.set_delivery($key, v),
        }
    };
}

const HOURS: &[(&str, &str)] = &[
    ("0", "00:00"), ("1", "01:00"), ("2", "02:00"), ("3", "03:00"), ("4", "04:00"), ("5", "05:00"),
    ("6", "06:00"), ("7", "07:00"), ("8", "08:00"), ("9", "09:00"), ("10", "10:00"), ("11", "11:00"),
    ("12", "12:00"), ("13", "13:00"), ("14", "14:00"), ("15", "15:00"), ("16", "16:00"), ("17", "17:00"),
    ("18", "18:00"), ("19", "19:00"), ("20", "20:00"), ("21", "21:00"), ("22", "22:00"), ("23", "23:00"),
];

pub static SECTIONS: &[Section<P>] = &[
    Section {
        title: "Tell me when",
        note: "In tod shows a short message in the window. Desktop also reaches you in other apps.",
        advanced: false,
        items: &[
            kind_item!("decision", "A decision needs me", "A task can’t go on without your answer."),
            kind_item!("stopped", "Work failed or stopped", "tod has run out of things to try."),
            kind_item!("incident", "A service or sign-in is down", "Once for the problem, not once for each task it holds up."),
            kind_item!("reply", "A chat reply is ready", "Only for a conversation you are not looking at."),
            kind_item!("review", "A pull request is ready for a person", "Everything tod can do on it is done."),
            kind_item!("done", "A task is done", "It finished its workflow."),
            kind_item!("metric", "A metric passes its alert", "The limit is set on the metric’s view."),
            kind_item!("suggest", "tod suggests something", "Follow-up work, or a change to its own guidance."),
        ],
    },
    Section {
        title: "Desktop notifications",
        note: "",
        advanced: false,
        items: &[
            Item {
                id: "notify_away", name: "Only when tod isn’t in front", hint: "In front, they show in tod instead.", kind: Kind::Switch, needs: None,
                read: |p| on_off(p.only_when_away),
                write: |p, v| { p.only_when_away = v == "on"; Ok(()) },
            },
            Item {
                id: "notify_sound", name: "Play a sound", hint: "The system’s notification sound.", kind: Kind::Switch, needs: None,
                read: |p| on_off(p.sound),
                write: |p, v| { p.sound = v == "on"; Ok(()) },
            },
            Item {
                id: "notify_badge", name: "Count on the app icon", hint: "How many decisions are waiting.", kind: Kind::Switch, needs: None,
                read: |p| on_off(p.badge),
                write: |p, v| { p.badge = v == "on"; Ok(()) },
            },
            Item {
                id: "notify_group", name: "Wait to group", hint: "Several within this time arrive as one. 0 sends each at once.",
                kind: Kind::Integer { unit: "s" }, needs: None,
                read: |p| p.group_secs.to_string(),
                write: |p, v| { p.group_secs = parse_int(v, 0, 600, "s")? as u32; Ok(()) },
            },
        ],
    },
    Section {
        title: "Quiet hours",
        note: "",
        advanced: false,
        items: &[
            Item {
                id: "notify_quiet", name: "Use quiet hours", hint: "Desktop notifications wait, then arrive as one summary.", kind: Kind::Switch, needs: None,
                read: |p| on_off(p.quiet),
                write: |p, v| { p.quiet = v == "on"; Ok(()) },
            },
            Item {
                id: "notify_from", name: "From", hint: "When they start.", kind: Kind::Menu(HOURS),
                needs: Some((|p| p.quiet, "Turn on quiet hours first")),
                read: |p| p.quiet_from.to_string(),
                write: |p, v| { p.quiet_from = parse_int(v, 0, 23, "")? as u32; Ok(()) },
            },
            Item {
                id: "notify_until", name: "Until", hint: "When they end.", kind: Kind::Menu(HOURS),
                needs: Some((|p| p.quiet, "Turn on quiet hours first")),
                read: |p| p.quiet_to.to_string(),
                write: |p, v| { p.quiet_to = parse_int(v, 0, 23, "")? as u32; Ok(()) },
            },
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_starts_where_the_doc_says_and_a_choice_is_kept() {
        let mut p = Prefs::default();
        assert_eq!(p.delivery("decision"), Delivery::Desktop);
        assert_eq!(p.delivery("done"), Delivery::InTod);
        assert_eq!(p.delivery("suggest"), Delivery::Off);
        p.set_delivery("suggest", "desktop").unwrap();
        assert_eq!(p.delivery("suggest"), Delivery::Desktop);
        assert!(p.set_delivery("done", "phone").is_err());
    }

    #[test]
    fn items_cover_every_kind_and_round_trip() {
        let items = &SECTIONS[0].items;
        assert_eq!(items.len(), KINDS.len());
        for item in SECTIONS.iter().flat_map(|s| s.items.iter()) {
            let mut p = Prefs::default();
            let shown = (item.read)(&p);
            (item.write)(&mut p, &shown).unwrap();
            assert_eq!((item.read)(&p), shown, "{}", item.id);
        }
    }

    #[test]
    fn saves_and_reloads_and_defaults_when_absent_and_refuses_a_broken_file() {
        let dir = tod_test_scratch();
        assert_eq!(Prefs::load(&dir).unwrap(), Prefs::default());
        let mut p = Prefs::default();
        p.sound = true;
        p.set_delivery("review", "desktop").unwrap();
        p.save(&dir).unwrap();
        assert_eq!(Prefs::load(&dir).unwrap(), p);
        fs::write(dir.join(FILE), "nope").unwrap();
        assert!(Prefs::load(&dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    fn tod_test_scratch() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tod-zgx-notify-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }
}
