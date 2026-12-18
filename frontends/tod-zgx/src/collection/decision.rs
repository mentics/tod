//! Decisions an agent asks of the user (`REQ-CHAT-01`). One list is shared by
//! every place that shows a decision, so answering it in one answers it in all.

use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub id: Arc<str>,
    /// The item the decision is about.
    pub item: Arc<str>,
    pub question: Arc<str>,
    pub options: Vec<Arc<str>>,
    /// Index into `options` once answered.
    pub answer: Option<usize>,
    /// The user's own words, when they answered in them.
    pub text: Option<Arc<str>>,
    /// Triage is still handling it: an agent tries first, and it reaches the
    /// user only if that fails (`doc/lifecycle/triage.md`).
    pub trying: bool,
    /// What the brief adds to the question (`tod_core::blocker_brief`).
    pub brief: Brief,
    /// What the user added after answering, oldest first.
    pub corrections: Vec<Arc<str>>,
}

/// What Resolve blockers shows beside the question and its options.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Brief {
    /// What each option changes, by option.
    pub effects: Vec<Option<Arc<str>>>,
    /// The option recommended (0-based).
    pub recommended: Option<usize>,
    /// Who asked, in words.
    pub asked_by: Option<Arc<str>>,
    /// Triage read it before it came to the user.
    pub triaged: bool,
    /// What the asker cited.
    pub found: Vec<Arc<str>>,
    /// The task's requirements.
    pub requirements: Vec<Arc<str>>,
    /// What is behind the question, when triage drew it.
    pub diagram: Option<Diagram>,
}

/// A brief's diagram (`tod_store::brief_diagram`): parts and the links
/// between them, each part's state marked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diagram {
    pub parts: Vec<Part>,
    /// From and to, as indexes into `parts`, with what the link means.
    pub links: Vec<(usize, usize, Option<Arc<str>>)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Part {
    pub label: Arc<str>,
    pub value: Option<Arc<str>>,
    /// ok, failing, changed, affected or unchanged.
    pub state: Arc<str>,
    pub why: Option<Arc<str>>,
    pub code: Option<Arc<str>>,
}

impl From<&tod_core::draft_handoff::BriefDiagram> for Diagram {
    fn from(diagram: &tod_core::draft_handoff::BriefDiagram) -> Self {
        let at = |id: &str| diagram.parts.iter().position(|p| p.id == id);
        Diagram {
            links: diagram
                .links
                .iter()
                .filter_map(|l| Some((at(&l.from)?, at(&l.to)?, l.label.as_deref().map(Into::into))))
                .collect(),
            parts: diagram
                .parts
                .iter()
                .map(|p| Part {
                    label: p.label.as_str().into(),
                    value: p.value.as_deref().map(Into::into),
                    state: p.state.as_str().into(),
                    why: p.why.as_deref().map(Into::into),
                    code: p.code.as_deref().map(Into::into),
                })
                .collect(),
        }
    }
}

impl Part {
    /// The state's mark: a shape of its own, so colour is never the only signal.
    pub fn mark(&self) -> &'static str {
        match self.state.as_ref() {
            "failing" => "⊗",
            "changed" => "✎",
            "affected" => "◐",
            "unchanged" => "○",
            _ => "✓",
        }
    }
}

/// What the user gave as an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Given {
    /// An option, 0-based.
    Option(usize),
    /// Their own words.
    Text(String),
    /// After the answer: what the agent should know now. An answer has
    /// reached the agent and cannot be taken back, so this follows it.
    Correction(String),
}

impl Decision {
    pub fn answered_option(&self) -> Option<&str> {
        self.text
            .as_deref()
            .or_else(|| self.answer.and_then(|index| self.options.get(index)).map(|option| option.as_ref()))
    }

    /// Waiting for the user: not answered, and no agent trying first.
    pub fn is_open(&self) -> bool {
        self.answer.is_none() && self.text.is_none() && !self.trying
    }
}

pub fn fixtures() -> Vec<Decision> {
    vec![Decision {
        id: "esc-closes-strip".into(),
        item: "check-focus".into(),
        question: "Escape in a chip edit: cancel the edit, or close the whole strip?".into(),
        options: vec![
            "Cancel the edit and keep the strip open".into(),
            "Cancel the edit and close the strip".into(),
        ],
        answer: None,
        text: None,
        trying: false,
        corrections: Vec::new(),
        brief: Brief {
            effects: vec![None, Some("Closes every chip editor, not only this one".into())],
            recommended: Some(0),
            asked_by: Some("implementation".into()),
            triaged: true,
            found: vec!["Requirement: Escape always backs out one level".into()],
            requirements: vec!["Escape always backs out one level".into()],
            diagram: Some(Diagram {
                parts: vec![
                    Part {
                        label: "Chip editor".into(),
                        value: Some("Escape closes it".into()),
                        state: "ok".into(),
                        why: None,
                        code: Some("src/collection/mod.rs:1192".into()),
                    },
                    Part {
                        label: "Chip strip".into(),
                        value: Some("focus lost after cancel".into()),
                        state: "failing".into(),
                        why: Some("Focus should come back here after Escape".into()),
                        code: None,
                    },
                ],
                links: vec![(0, 1, Some("returns focus to".into()))],
            }),
        },
    }]
}

/// Decisions about one item, unanswered first.
pub fn for_item<'a>(decisions: &'a [Decision], item: &str) -> Vec<&'a Decision> {
    let mut found: Vec<&Decision> = decisions.iter().filter(|d| d.item.as_ref() == item).collect();
    found.sort_by_key(|decision| (!decision.is_open(), decision.answer.is_some() || decision.text.is_some()));
    found
}

/// Number of decisions still waiting for an answer.
pub fn pending(decisions: &[Decision]) -> usize {
    decisions.iter().filter(|d| d.is_open()).count()
}

/// Record an answer the user gave in their own words (or reopen with `None`).
/// Add a correction to an answered decision.
pub fn add_correction(decisions: &mut [Decision], id: &str, text: &str) -> Result<(), String> {
    let decision = decisions
        .iter_mut()
        .find(|decision| decision.id.as_ref() == id)
        .ok_or_else(|| format!("no decision {id}"))?;
    if decision.answered_option().is_none() {
        return Err("Answer it first; a correction follows an answer.".into());
    }
    decision.corrections.push(text.trim().into());
    Ok(())
}

pub fn set_text(decisions: &mut [Decision], id: &str, text: Option<&str>) -> Result<(), String> {
    let decision = decisions
        .iter_mut()
        .find(|decision| decision.id.as_ref() == id)
        .ok_or_else(|| format!("no decision {id}"))?;
    let text = text.map(str::trim).filter(|t| !t.is_empty());
    decision.text = text.map(Into::into);
    decision.answer = None;
    Ok(())
}

/// Record an answer (or reopen with `None`). An option that does not exist is
/// refused, never clamped.
pub fn set_answer(decisions: &mut [Decision], id: &str, answer: Option<usize>) -> Result<(), String> {
    let decision = decisions
        .iter_mut()
        .find(|decision| decision.id.as_ref() == id)
        .ok_or_else(|| format!("no decision {id}"))?;
    if let Some(index) = answer
        && index >= decision.options.len()
    {
        return Err(format!("decision {id} has no option {}", index + 1));
    }
    decision.answer = answer;
    decision.text = None;
    Ok(())
}

/// The option a number key picks: `1`–`9`.
pub fn option_for_key(key: &str, options: usize) -> Option<usize> {
    let number: usize = key.parse().ok()?;
    (1..=options.min(9)).contains(&number).then(|| number - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_and_reopen() {
        let mut list = fixtures();
        assert_eq!(pending(&list), 1);
        set_answer(&mut list, "esc-closes-strip", Some(1)).unwrap();
        assert_eq!(pending(&list), 0);
        assert_eq!(list[0].answered_option(), Some("Cancel the edit and close the strip"));
        set_answer(&mut list, "esc-closes-strip", None).unwrap();
        assert_eq!(pending(&list), 1);
    }

    #[test]
    fn bad_option_or_id_is_an_error() {
        let mut list = fixtures();
        assert!(set_answer(&mut list, "esc-closes-strip", Some(2)).is_err());
        assert!(set_answer(&mut list, "nope", Some(0)).is_err());
        assert_eq!(list[0].answer, None);
    }

    #[test]
    fn number_keys_pick_options() {
        assert_eq!(option_for_key("1", 2), Some(0));
        assert_eq!(option_for_key("2", 2), Some(1));
        assert_eq!(option_for_key("3", 2), None);
        assert_eq!(option_for_key("0", 2), None);
        assert_eq!(option_for_key("a", 2), None);
    }

    #[test]
    fn unanswered_come_first_per_item() {
        let mut list = fixtures();
        let first = list[0].id.clone();
        assert!(add_correction(&mut list, &first, "x").is_err(), "a correction follows an answer");
        list.push(Decision { id: "b".into(), answer: Some(0), ..list[0].clone() });
        add_correction(&mut list, "b", "  use the other path  ").unwrap();
        assert_eq!(list[1].corrections, vec![Arc::<str>::from("use the other path")]);
        list.push(Decision { id: "c".into(), ..list[0].clone() });
        let ids: Vec<_> = for_item(&list, "check-focus").iter().map(|d| d.id.to_string()).collect();
        assert_eq!(ids, ["esc-closes-strip", "c", "b"]);
        assert!(for_item(&list, "other").is_empty());
    }
}
