//! What tod tells you about, and how (REQ-NOTIFY-01, `doc/redesign/settings.md`).
//!
//! These are the choices only. The model and its storage are
//! `tod_store::machine_settings` (machine-local tables in `tod.db`), where
//! `tod-agentd` reads them and delivers the desktop ones as system
//! notifications (`tod_core::notifications`, macOS only; elsewhere the daemon
//! logs an error saying so). "In tod" and "Desktop" both list the notice in
//! the app (the status bar's Notifications); "Only when tod isn’t in front"
//! holds the desktop one while a tod window is the front application.
//! Turning a kind off never hides the work in any case. A data root that kept
//! them in `zgx-notifications.json` has that file taken in once, on first open;
//! the file is left in place and not read again.

use super::model::{Doc, Item, Kind, Section, Store, on_off, parse_int};
use std::{fs, io, path::Path};
use tod_store::{
    interview::{ACTOR_USER, InterviewCommand},
    machine_settings::{self, Delivery, Op},
};

pub use tod_store::machine_settings::Notifications as Prefs;

/// The legacy file in the data root, from before the choices were in `tod.db`.
pub const FILE: &str = "zgx-notifications.json";

fn key_of(delivery: Delivery) -> &'static str {
    match delivery {
        Delivery::Off => "off",
        Delivery::InTod => "app",
        Delivery::Desktop => "desktop",
    }
}

const DELIVERY: &[(&str, &str)] = &[("off", "Off"), ("app", "In tod"), ("desktop", "Desktop")];

fn set_delivery(prefs: &mut Prefs, key: &str, value: &str) -> Result<(), String> {
    let chosen = match value {
        "off" => Delivery::Off,
        "app" => Delivery::InTod,
        "desktop" => Delivery::Desktop,
        other => return Err(format!("{other} is not a way to be told.")),
    };
    prefs.kinds.insert(key.to_string(), chosen);
    Ok(())
}

/// The legacy file, if the data root has one; a file that cannot be read is an error.
fn legacy(root: &Path) -> Result<Option<Prefs>, String> {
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
    store.as_ref().ok_or_else(|| "tod has no store to keep the notification choices in.".to_string())
}

impl Doc for Prefs {
    fn load(root: &Path, store: &Store) -> Result<Self, String> {
        need_store(store)?.run(|fleet, _| {
            let done = fleet.read(|conn| machine_settings::imported(conn, machine_settings::IMPORT_NOTIFICATIONS)).map_err(|e| format!("{e:#}"))?;
            // Taking the legacy file in is a write: a read-only window just reads.
            if !done && !crate::live::read_only() {
                let prefs = legacy(root)?;
                fleet
                    .interview(
                        ACTOR_USER,
                        InterviewCommand::MachineSettings(Op::ImportNotifications { prefs, at: tod_store::outline::now_ms() }),
                    )
                    .map_err(|e| format!("Could not take in {FILE}. {e:#}"))?;
            }
            fleet.read(machine_settings::notifications).map_err(|e| format!("Could not read the notification choices. {e:#}"))
        })
    }

    fn save(&self, _root: &Path, store: &Store) -> Result<(), String> {
        need_store(store)?.run(|fleet, _| {
            fleet
                .interview(ACTOR_USER, InterviewCommand::MachineSettings(Op::PutNotifications { prefs: self.clone(), at: tod_store::outline::now_ms() }))
                .map(|_| ())
                .map_err(|e| format!("{e:#}"))
        })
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
            read: |p| key_of(p.delivery($key)).to_string(),
            write: |p, v| set_delivery(p, $key, v),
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
        note: "In tod lists it under Notifications in the status bar. Desktop also sends a system notification from tod’s background service (macOS).",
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
                id: "notify_away", name: "Only when tod isn’t in front", hint: "In front, they wait, and show in tod meanwhile.", kind: Kind::Switch, needs: None,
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
    use tod_store::machine_settings::KINDS;

    #[test]
    fn each_kind_starts_where_the_doc_says_and_a_choice_is_kept() {
        let mut p = Prefs::default();
        assert_eq!(p.delivery("decision"), Delivery::Desktop);
        assert_eq!(p.delivery("done"), Delivery::InTod);
        assert_eq!(p.delivery("suggest"), Delivery::Off);
        set_delivery(&mut p, "suggest", "desktop").unwrap();
        assert_eq!(p.delivery("suggest"), Delivery::Desktop);
        assert!(set_delivery(&mut p, "done", "phone").is_err());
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
    fn a_legacy_file_reads_as_the_old_build_wrote_it_and_a_broken_one_is_refused() {
        let dir = std::env::temp_dir().join(format!("tod-zgx-notify-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(legacy(&dir).unwrap(), None);
        fs::write(
            dir.join(FILE),
            r#"{"kinds":{"review":"desktop","done":"off"},"only_when_away":false,"sound":true,"badge":true,"group_secs":5,"quiet":true,"quiet_from":21,"quiet_to":7}"#,
        )
        .unwrap();
        let p = legacy(&dir).unwrap().unwrap();
        assert_eq!(p.delivery("review"), Delivery::Desktop);
        assert_eq!(p.delivery("done"), Delivery::Off);
        assert!(p.sound && p.quiet && !p.only_when_away);
        fs::write(dir.join(FILE), "nope").unwrap();
        assert!(legacy(&dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
