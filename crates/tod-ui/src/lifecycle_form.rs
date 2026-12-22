//! Editing one phase of a task's lifecycle config on the Lifecycle page: its
//! skills, its agent and its checks. What is typed is kept here until Save.

use crate::{
    form::{action, hint, input, link, named, picker, platform_choices},
    shell::settings::toggle,
    theme,
};
use std::{cell::Cell, rc::Rc};
use tod_core::task_setup::phases::{Check, PhaseAgent, PhaseEdit};
use zgx::{
    compose::{View, column, prelude::*, row, text},
    reactive::{Runtime, Signal},
    theme::tok,
};

/// A change to the lifecycle config of the task the page shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Phase(&'static str, PhaseEdit),
    /// None leaves it to an ancestor.
    DeleteSandbox(Option<bool>),
    ReviewPrChanges(Option<bool>),
    /// Every check of the task's own, as YAML.
    Checks(String),
}

/// What a check's fields are, in [`CheckRow::texts`]'s order.
const FIELDS: [(&str, &str, &str); 7] = [
    ("label", "Label", "Optional"),
    ("command", "Command", "Exit 0 passes"),
    ("dir", "Run in", "Such as flagship"),
    ("changed", "Only if changed", "Default: run in"),
    ("pattern", "Files", "Such as *.py"),
    ("setup", "Setup, once per worktree", "Such as install dependencies"),
    ("fix", "Fix, run when it fails; tod commits the result", "Such as cargo fmt"),
];

#[derive(Clone)]
struct CheckRow {
    key: u64,
    texts: [Signal<String>; 7],
    skip_quick_fix: Signal<bool>,
}

/// The same row; what is typed in it is its signals' own.
impl PartialEq for CheckRow {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

#[derive(Clone)]
pub struct Form {
    runtime: Runtime,
    /// The phase set its own skills before, if only to none.
    had_skills: Rc<Cell<bool>>,
    skills: Signal<String>,
    platform: Signal<String>,
    model: Signal<String>,
    effort: Signal<String>,
    checks: Signal<Vec<CheckRow>>,
    next: Rc<Cell<u64>>,
}

impl Form {
    pub fn new(runtime: &Runtime) -> Self {
        let text = || runtime.signal(String::new());
        Self {
            runtime: runtime.clone(),
            had_skills: Default::default(),
            skills: text(),
            platform: text(),
            model: text(),
            effort: text(),
            checks: runtime.signal(Vec::new()),
            next: Default::default(),
        }
    }

    pub fn fill(&self, own: &PhaseEdit) {
        self.had_skills.set(own.skills.is_some());
        self.skills.set(own.skills.clone().unwrap_or_default());
        self.platform.set(own.agent.platform.map(|p| tod_agent::agent_launch::platform_storage(p).to_string()).unwrap_or_default());
        self.model.set(own.agent.model.clone().unwrap_or_default());
        self.effort.set(own.agent.effort.clone().unwrap_or_default());
        self.checks.set(own.checks.iter().map(|check| self.row(check)).collect());
    }

    fn row(&self, check: &Check) -> CheckRow {
        let key = self.next.get();
        self.next.set(key + 1);
        let Check { label, command, dir, changed, pattern, setup, fix, skip_quick_fix } = check.clone();
        CheckRow {
            key,
            texts: [label, command, dir, changed, pattern, setup, fix].map(|value| self.runtime.signal(value)),
            skip_quick_fix: self.runtime.signal(skip_quick_fix),
        }
    }

    /// What is typed. Skills left empty where none were set stay inherited;
    /// emptied, they are turned off.
    pub fn edit(&self) -> PhaseEdit {
        let get = |signal: &Signal<String>| signal.with_untracked(|text| text.trim().to_string());
        let set = |signal: &Signal<String>| Some(get(signal)).filter(|text| !text.is_empty());
        let skills = get(&self.skills);
        PhaseEdit {
            skills: (self.had_skills.get() || !skills.is_empty()).then_some(skills),
            agent: PhaseAgent {
                platform: tod_agent::agent_launch::parse_platform(&get(&self.platform)),
                model: set(&self.model),
                effort: set(&self.effort),
            },
            checks: self.checks.with_untracked(|rows| {
                rows.iter()
                    .map(|row| {
                        let [label, command, dir, changed, pattern, setup, fix] = row.texts.each_ref().map(get);
                        Check { label, command, dir, changed, pattern, setup, fix, skip_quick_fix: row.skip_quick_fix.with_untracked(|on| *on) }
                    })
                    .collect()
            }),
        }
    }

    /// The fields of `key`'s phase, and what ends the editing.
    pub fn view(&self, key: &'static str, takes_skills: bool, takes_checks: bool, save: impl Fn(PhaseEdit) + 'static, cancel: impl Fn() + 'static) -> View {
        let id = |name: &str| format!("lifecycle-{key}-{name}");
        let (platform, chosen, set) = (self.platform.clone(), self.platform.clone(), self.platform.clone());
        let mut out = column().w_full().gap(8.);
        if takes_skills {
            out = out
                .child(named("Skills", input(id("skills"), "Skills", "None set: an ancestor’s apply", &self.skills)))
                .child(hint("Names in order, separated by commas. A ; starts a group worked in a fresh session."));
        }
        out = out
            .child(named(
                "Provider",
                picker(
                    id("platform"),
                    "Provider",
                    move || platform.get(),
                    move || platform_choices(&chosen.get(), "Inherited"),
                    move |key| {
                        set.set(key);
                    },
                ),
            ))
            .child(named("Model", input(id("model"), "Model", "Empty: inherited", &self.model)))
            .child(named("Effort", input(id("effort"), "Effort", "Empty: inherited", &self.effort)));
        if takes_checks {
            out = out.child(self.checks_view(key));
        }
        let (form, save) = (self.clone(), Rc::new(save));
        let inherit = save.clone();
        out.child(
            row()
                .gap(8.)
                .flex_wrap()
                .child(action("lifecycle-save".into(), "Save", move || save(form.edit())))
                .child(action("lifecycle-cancel".into(), "Cancel", cancel))
                .child(action("lifecycle-inherit".into(), "Use inherited", move || inherit(PhaseEdit::default()))),
        )
    }

    fn checks_view(&self, key: &'static str) -> View {
        let (rows, me, add) = (self.checks.clone(), self.clone(), self.clone());
        column()
            .w_full()
            .gap(6.)
            .child(text("Checks").text_size(theme::TEXT_SM).font_weight(500))
            .child(hint("Commands tod runs in the task’s files; the phase ends only when they pass. With none here, the inherited checks apply."))
            .child(
                crate::list::rows(
                    &self.runtime,
                    move || rows.with(|rows| rows.iter().enumerate().map(|(at, row)| (row.key, at)).collect()),
                    move |row: u64, at: usize| me.check(key, row, at),
                )
                .flex_col()
                .w_full()
                .gap(8.),
            )
            .child(link(format!("lifecycle-{key}-add-check"), "Add a check", "Add a check".into(), move || {
                let row = add.row(&Check::default());
                add.checks.update(|rows| rows.push(row));
            }))
    }

    fn check(&self, key: &'static str, row_key: u64, at: usize) -> View {
        let found = self.checks.with_untracked(|rows| rows.iter().find(|row| row.key == row_key).cloned());
        let mut out = column().w_full().gap(6.).p(8.).rounded(theme::RADIUS_MD).border(1.).border_color(tok::BORDER);
        let Some(found) = found else { return out };
        let id = |name: &str| format!("lifecycle-{key}-check-{at}-{name}");
        for ((name, label, placeholder), value) in FIELDS.iter().zip(&found.texts) {
            out = out.child(named(label, input(id(name), label, placeholder, value)));
        }
        let (shown, set, rows) = (found.skip_quick_fix.clone(), found.skip_quick_fix.clone(), self.checks.clone());
        out.child(
            row()
                .w_full()
                .gap(10.)
                .items_center()
                .child(text("Skip the quick fix: a failure goes straight to Fix").grow().min_w(0.).text_wrap(true).text_size(theme::TEXT_SM))
                .child(toggle(&id("skip"), move || shown.get(), move |on| {
                    set.set(on);
                })),
        )
        .child(link(id("remove"), "Remove", format!("Remove check {}", at + 1), move || {
            rows.update(|rows| rows.retain(|row| row.key != row_key));
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_phase_sets_round_trips_and_unset_skills_stay_inherited() {
        let runtime = Runtime::default();
        let form = Form::new(&runtime);
        let own = PhaseEdit {
            skills: Some("a, b; c".into()),
            agent: PhaseAgent { platform: Some(tod_agent::AgentPlatform::Cursor), model: Some("auto".into()), effort: None },
            checks: vec![Check { label: "Tests".into(), command: "cargo test".into(), fix: "cargo fmt".into(), skip_quick_fix: true, ..Default::default() }],
        };
        form.fill(&own);
        assert_eq!(form.edit(), own);
        // Emptied: the phase has no skills. Never set: an ancestor's apply.
        form.skills.set(String::new());
        assert_eq!(form.edit().skills, Some(String::new()));
        form.fill(&PhaseEdit::default());
        assert_eq!(form.edit(), PhaseEdit::default());
    }
}
