//! A generated list as the inspector shows it: where its items come from, how
//! many it has, and how its last refresh went. The refresh itself is
//! `tod-agentd`'s ([`crate::generator_refresh`]).

use crate::generator::{REFRESH_ERROR, REFRESH_IN_PROGRESS, available_data_sources};
use tod_store::fleet::FleetStore;
use tod_store::outline::{Capability, repos::{GeneratorRepo, NodeRepo}};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refresh {
    Never,
    /// Running, and whether this computer runs it: the status syncs.
    Running { here: bool },
    Done,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedList {
    /// The source's name; none until one is chosen.
    pub source: Option<String>,
    pub items: usize,
    pub refresh: Refresh,
    /// When `refresh` became what it is, in milliseconds.
    pub at: Option<i64>,
}

/// What the inspector says about an item's part in a generated list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    List(GeneratedList),
    /// A ticket its list can hand over: accepting it copies it into `into`.
    Ticket { into: String },
}

/// None when `node` is neither a generated list nor a ticket to accept.
pub fn shown(fleet: &FleetStore, node: Uuid) -> Result<Option<Shown>, String> {
    if let Some(list) = load(fleet, node)? {
        return Ok(Some(Shown::List(list)));
    }
    fleet
        .read(|conn| crate::outline_edit::accepts_into(conn, node))
        .map(|into| into.map(|into| Shown::Ticket { into }))
        .map_err(|error| format!("Could not read whether this ticket can be accepted: {error:#}"))
}

/// None when `node` is not a generated list.
pub fn load(fleet: &FleetStore, node: Uuid) -> Result<Option<GeneratedList>, String> {
    fleet
        .read(|conn| {
            if !NodeRepo::new(conn).list_capabilities(node)?.contains(&Capability::Generator) {
                return Ok(None);
            }
            let repo = GeneratorRepo::new(conn);
            let Some(config) = repo.get_config(node)? else {
                return Ok(Some(GeneratedList { source: None, items: 0, refresh: Refresh::Never, at: None }));
            };
            let refresh = match config.last_refresh_status.as_deref() {
                None => Refresh::Never,
                Some(REFRESH_IN_PROGRESS) => {
                    Refresh::Running { here: tod_store::generator_refreshes::unfinished(conn)?.contains(&node) }
                }
                Some(REFRESH_ERROR) => Refresh::Failed(config.last_refresh_error.unwrap_or_else(|| "no reason was recorded".into())),
                Some(_) => Refresh::Done,
            };
            let key = config.data_source_type;
            let source = available_data_sources().into_iter().find(|(own, ..)| *own == key).map_or(key.clone(), |(_, label, _)| label.to_string());
            Ok(Some(GeneratedList {
                source: Some(source),
                items: repo.managed_descendants(node)?.len(),
                refresh,
                at: config.last_refresh_at,
            }))
        })
        .map_err(|error| format!("Could not read the generated list: {error:#}"))
}

/// The list a refresh asked for at `node` is for: `node` or the nearest one it is in.
pub fn of(fleet: &FleetStore, node: Uuid) -> Result<Uuid, String> {
    fleet
        .read(|conn| GeneratorRepo::new(conn).nearest_generator(node))
        .map_err(|error| format!("Could not find the generated list: {error:#}"))?
        .ok_or_else(|| "This item is not a generated list, and is not in one.".into())
}

impl GeneratedList {
    /// How it stands, with `when` saying when `at` was ("Nov 2, 14:05").
    pub fn words(&self, when: Option<&str>) -> String {
        let Some(source) = &self.source else {
            return "No source yet. Choose where its items come from in Setup.".into();
        };
        let when = when.map(|when| format!(" {when}")).unwrap_or_default();
        let items = format!("{} item{} from {source}", self.items, if self.items == 1 { "" } else { "s" });
        match &self.refresh {
            Refresh::Never => format!("{items} · not refreshed yet"),
            Refresh::Running { here: true } => format!("{items} · refreshing, started{when}"),
            Refresh::Running { here: false } => format!("{items} · another computer started refreshing it{when}"),
            Refresh::Done => format!("{items} · refreshed{when}"),
            Refresh::Failed(_) => items,
        }
    }

    pub fn failure(&self, when: Option<&str>) -> Option<String> {
        let Refresh::Failed(why) = &self.refresh else { return None };
        Some(format!("The refresh{} failed: {why}", when.map(|when| format!(" on {when}")).unwrap_or_default()))
    }

    /// Whether this computer is refreshing it now.
    pub fn running(&self) -> bool {
        self.refresh == Refresh::Running { here: true }
    }
}
