//! A GitHub token for each repository or owner, on top of the one token for all
//! repositories (`doc/redesign/settings.md`, Accounts). The list is the
//! existing app's (`tod_store::orchestrator_github`: `orchestrator-github.json`
//! for the names and patterns, each token in the credential store, never in
//! the file); the most specific pattern wins and the one token for all
//! repositories is the rest. Which token a repository uses is core's choice
//! (`tod_core::orchestrator_github::token_for`); this page only asks it, to
//! show the answer, and never holds a token. **Send to the orchestrator**
//! puts them in its proxy (`tod_core::orchestrator_github::apply`).

use super::dyn_secrets::{Entry, Vault, action};
use super::jobs;
use super::model::{Doc, Field, Item, Kind, ListSpec, Section, Store, decode_rows, encode_rows};
use crate::{
    live::refuse_write,
    shell::settings::setting_row,
    theme,
};
use std::path::{Path, PathBuf};
use tod_store::orchestrator_github::{self as og, Config};
use zgx::{
    compose::{View, column, prelude::*, row, switch, text, text_input},
    reactive::Signal,
    theme::tok,
};
use zgx_desktop::{TaskSpawner, WindowContext};

#[derive(Clone, PartialEq, Default, Debug)]
pub struct Tokens {
    pub config: Config,
}

impl Doc for Tokens {
    fn load(root: &Path, _store: &Store) -> Result<Self, String> {
        Ok(Self { config: Config::load(root).map_err(|error| format!("Could not read the GitHub tokens. {error:#}"))? })
    }

    fn save(&self, root: &Path, store: &Store) -> Result<(), String> {
        let old = Config::load(root).map_err(|error| format!("{error:#}"))?;
        self.config.save(root).map_err(|error| format!("{error:#}"))?;
        // A token whose entry is gone goes with it; the removal is recorded.
        for gone in old.tokens.iter().filter(|e| !self.config.tokens.iter().any(|n| n.id == e.id)) {
            if og::has_token(root, &gone.id) {
                og::delete_token(root, &gone.id);
                if og::has_token(root, &gone.id) {
                    return Err(format!("The list was saved, but the credential store still holds the token of {}.", gone.label));
                }
                super::secrets::record_change(store, &Names.field(&gone.label), "removed")
                    .map_err(|error| format!("The list was saved and the token removed, but it could not be recorded in Activity: {error}"))?;
            }
        }
        Ok(())
    }
}

static FIELDS: &[Field] = &[
    Field { id: "name", label: "Name", placeholder: "acme (letters, digits, -)", choices: &[] },
    Field { id: "repos", label: "Repositories", placeholder: "acme/*, joel/app  (owner/repo, owner/*, or *)", choices: &[] },
];

static LIST: ListSpec = ListSpec {
    noun: "GitHub token",
    fields: FIELDS,
    ordered: false,
    summary: |v| if v[0].is_empty() { "New token".to_string() } else { format!("{} · {}", v[0], v[1]) },
    blank: || vec!["".into(), "".into()],
};

fn split(text: &str) -> Vec<String> {
    text.split([',', ' ', '\n']).map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

fn write(doc: &mut Tokens, value: &str) -> Result<(), String> {
    let mut tokens = Vec::new();
    for (index, v) in decode_rows(value)?.into_iter().enumerate() {
        let name = v[0].trim().to_string();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(format!("Token {}: a name is letters, digits and “-”.", index + 1));
        }
        tokens.push(og::Entry { id: name.clone(), label: name, repos: split(&v[1]) });
    }
    let trial = Config { tokens };
    trial.check().map_err(|error| format!("{error:#}."))?;
    doc.config = trial;
    Ok(())
}

pub static SECTIONS: &[Section<Tokens>] = &[Section {
    title: "A token for each repository or owner",
    note: "The most specific match is used: owner/repo, then owner/*, then *. A repository none of these names is read with the GitHub token above. Add the token itself under each entry once it is saved; renaming an entry starts a new one, and removing one removes its token.",
    advanced: false,
    items: &[Item {
        id: "github_tokens",
        name: "GitHub tokens",
        hint: "A name and the repositories each reads.",
        kind: Kind::List(&LIST),
        needs: None,
        read: |d| encode_rows(&d.config.tokens.iter().map(|e| vec![e.id.clone(), e.repos.join(", ")]).collect::<Vec<_>>()),
        write,
    }],
}];

/// The tokens, kept in the credential store under each entry's id.
pub struct Names;

impl Vault for Names {
    fn field(&self, label: &str) -> String {
        format!("GitHub token {label}")
    }

    fn entries(&self, root: &Path) -> Result<Vec<Entry>, String> {
        let config = Config::load(root).map_err(|error| format!("{error:#}"))?;
        Ok(config
            .tokens
            .iter()
            .map(|e| Entry { key: e.id.clone(), label: e.label.clone(), hint: format!("Reads {}", e.repos.join(", ")), set: og::has_token(root, &e.id) })
            .collect())
    }

    fn set(&self, root: &Path, key: &str, value: &str) -> Result<(), String> {
        og::set_token(root, key, value).map_err(|error| error.to_string())
    }

    fn delete(&self, root: &Path, key: &str) -> Result<(), String> {
        og::delete_token(root, key);
        Ok(())
    }
}

/// "Which token reads this repository" and "Send to the orchestrator".
#[derive(Clone)]
pub struct Tools {
    root: PathBuf,
    tasks: TaskSpawner,
    asked: Signal<String>,
    answer: Signal<Option<Result<String, String>>>,
    sending: Signal<bool>,
    sent: Signal<Option<Result<String, String>>>,
    /// Set once the orchestrator refused to drop tokens this root lacks.
    can_force: Signal<bool>,
}

impl Tools {
    pub fn new(cx: &WindowContext, root: PathBuf) -> Self {
        Self {
            root,
            tasks: cx.tasks.clone(),
            asked: cx.ui.signal(String::new()),
            answer: cx.ui.signal(None),
            sending: cx.ui.signal(false),
            sent: cx.ui.signal(None),
            can_force: cx.ui.signal(false),
        }
    }

    fn ask(&self) {
        let text = self.asked.with_untracked(Clone::clone);
        let Some((owner, repo)) = text.trim().split_once('/').filter(|(o, r)| !o.is_empty() && !r.is_empty() && !r.contains('/')) else {
            self.answer.set(Some(Err("Enter a repository as owner/repo.".into())));
            return;
        };
        let (owner, repo, root, me) = (owner.to_string(), repo.to_string(), self.root.clone(), self.clone());
        self.answer.set(None);
        jobs::run(
            &self.tasks,
            move || {
                // The token itself is dropped here: only where it comes from is shown.
                let found = tod_core::orchestrator_github::token_for(&root, &owner, &repo).map_err(|error| format!("{error:#}"))?;
                Ok(match found {
                    Some((tod_core::orchestrator_github::TokenSource::Route { label, .. }, _)) => format!("{owner}/{repo} is read with the token {label:?}."),
                    Some((tod_core::orchestrator_github::TokenSource::All, _)) => format!("{owner}/{repo} is read with the one token for all repositories."),
                    None => format!("No token is set for {owner}/{repo}: not one of its own, and not one for all repositories."),
                })
            },
            move |result| {
                me.answer.set(Some(result));
            },
        );
    }

    fn send(&self, remove_others: bool) {
        if self.sending.get() {
            return;
        }
        if let Err(refused) = refuse_write("Sending the GitHub tokens to the orchestrator") {
            self.sent.set(Some(Err(refused)));
            return;
        }
        self.sending.set(true);
        self.sent.set(None);
        self.can_force.set(false);
        let (root, me) = (self.root.clone(), self.clone());
        jobs::run(
            &self.tasks,
            move || match tod_core::orchestrator_github::apply(&root, remove_others) {
                Ok(done) => Ok((format!("Sent {} token(s) and {} route(s) to the orchestrator.", done.tokens, done.routes), false)),
                Err(error) => {
                    let removable = matches!(error.downcast_ref::<tod_core::orchestrator_github::Refused>(), Some(tod_core::orchestrator_github::Refused::WouldRemove(_)));
                    Err(format!("{error:#}{}", if removable { "|force" } else { "" }))
                }
            },
            move |result| {
                me.sending.set(false);
                match result {
                    Ok((say, _)) => { me.sent.set(Some(Ok(say))); }
                    Err(error) => {
                        let (error, force) = match error.strip_suffix("|force") {
                            Some(e) => (e.to_string(), true),
                            None => (error, false),
                        };
                        me.can_force.set(force);
                        me.sent.set(Some(Err(error)));
                    }
                }
            },
        );
    }

    pub fn view(&self) -> View {
        let (ask, send, force) = (self.clone(), self.clone(), self.clone());
        let (answer, sent, sending, can_force) = (self.answer.clone(), self.sent.clone(), self.sending.clone(), self.can_force.clone());
        let result = |id: &'static str, value: Option<Result<String, String>>| -> View {
            match value {
                None => column().into(),
                Some(Ok(say)) => text(say).id(id).w_full().text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY).into(),
                Some(Err(error)) => text(error).id(id).w_full().text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::DANGER).into(),
            }
        };
        let which = column()
            .gap(6.)
            .items_end()
            .child(
                row()
                    .gap(8.)
                    .items_center()
                    .child(
                        text_input("Repository", self.asked.clone())
                            .id("github-which-input")
                            .placeholder("acme/app")
                            .w(200.)
                            .h(theme::CONTROL_HEIGHT_SM + 6.)
                            .px(8.)
                            .rounded(theme::RADIUS_MD)
                            .border(1.)
                            .border_color(tok::BORDER)
                            .bg(tok::SURFACE_SUNKEN)
                            .text_size(theme::TEXT_SM),
                    )
                    .child(action("github-which-ask".into(), "Which token?", move || ask.ask())),
            )
            .child(switch(move || answer.get(), move |value, _| result("github-which-answer", value)));
        let sender = column()
            .gap(6.)
            .items_end()
            .child(switch(
                move || (sending.get(), can_force.get()),
                move |(sending, can_force), _| {
                    let (send, force) = (send.clone(), force.clone());
                    let mut buttons = row().gap(8.);
                    if sending {
                        buttons = buttons.child(text("Sending…").id("github-send-busy").text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY));
                    } else {
                        buttons = buttons.child(action("github-send".into(), "Send", move || send.send(false)));
                        if can_force {
                            buttons = buttons.child(action("github-send-force".into(), "Send and remove the others", move || force.send(true)));
                        }
                    }
                    buttons.into()
                },
            ))
            .child(switch(move || sent.get(), move |value, _| result("github-send-result", value)));
        column()
            .w_full()
            .gap(8.)
            .child(crate::shell::settings::card(vec![
                setting_row("Which token reads a repository", "Asks tod’s own rule, and shows where the token comes from, never the token.", which.into()),
                setting_row("Give them to the orchestrator", "Its proxy holds each token under a name; cloud tasks read GitHub through it. Nothing reaches it until you send.", sender.into()),
            ]))
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(rows: &[(&str, &str)]) -> String {
        encode_rows(&rows.iter().map(|(a, b)| vec![a.to_string(), b.to_string()]).collect::<Vec<_>>())
    }

    #[test]
    fn entries_are_kept_as_the_store_checks_them() {
        let mut doc = Tokens::default();
        let item = &SECTIONS[0].items[0];
        (item.write)(&mut doc, &rows(&[("acme", "acme/*, joel/app"), ("all", "*")])).unwrap();
        assert_eq!(doc.config.tokens[0].repos, ["acme/*", "joel/app"]);
        assert_eq!((item.read)(&doc), rows(&[("acme", "acme/*, joel/app"), ("all", "*")]));
        assert!((item.write)(&mut doc, &rows(&[("a b", "*")])).unwrap_err().contains("letters, digits"));
        assert!((item.write)(&mut doc, &rows(&[("a", "")])).unwrap_err().contains("names no repositories"));
        assert!((item.write)(&mut doc, &rows(&[("a", "nonsense")])).unwrap_err().contains("not owner/repo"));
        assert!((item.write)(&mut doc, &rows(&[("a", "*"), ("a", "x/y")])).unwrap_err().contains("two tokens"));
        assert_eq!(doc.config.tokens.len(), 2, "a refused list leaves the saved one");
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_token_is_set_replaced_and_goes_when_its_entry_does_without_the_file_holding_it() {
        let dir = std::env::temp_dir().join(format!("tod-zgx-gh-tokens-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut doc = Tokens::load(&dir, &None).unwrap();
        (SECTIONS[0].items[0].write)(&mut doc, &rows(&[("acme", "acme/*")])).unwrap();
        doc.save(&dir, &None).unwrap();
        let entries = Names.entries(&dir).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(!entries[0].set);
        Names.set(&dir, "acme", "ghp_secret_value").unwrap();
        assert!(Names.entries(&dir).unwrap()[0].set);
        assert!(!std::fs::read_to_string(dir.join(og::FILE_NAME)).unwrap().contains("ghp_secret_value"));
        // Dropping the entry removes its token; there is no store here to record it in, which is said.
        (SECTIONS[0].items[0].write)(&mut doc, &rows(&[])).unwrap();
        let error = doc.save(&dir, &None).unwrap_err();
        assert!(error.contains("could not be recorded in Activity"), "{error}");
        assert!(!og::has_token(&dir, "acme"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
