use super::*;
use tod_store::github::PullSummary;

fn standing(labels: &[&str]) -> Standing {
    Standing {
        facts: PrFacts {
            pr: NodePr::new("acme", "app", 1),
            draft: true,
            merged: false,
            review_clean: true,
            not_clean_because: String::new(),
            waiting_on: String::new(),
            labels: labels.iter().map(|l| l.to_string()).collect(),
            only_behind: false,
            requested_reviewers: Vec::new(),
            outstanding: Vec::new(),
            dependency_hold: None,
            head: None,
        },
        lines: Vec::new(),
        choice: Choice::default(),
        labels: Vec::new(),
        reviewers: Vec::new(),
    }
}

fn board(standing: Standing) -> Board {
    let summary = |number, state| PullSummary {
        number,
        title: "Change".into(),
        url: String::new(),
        state,
        author: None,
        head: "task/x".into(),
        base: "main".into(),
        updated_at: String::new(),
    };
    let pull = |number, state, standing| pr_panel::Pull { pr: NodePr::new("acme", "app", number), summary: summary(number, state), standing };
    let pulls = vec![pull(1, PullState::Draft, Some(Ok(standing))), pull(2, PullState::Merged, None)];
    Board { repos: vec![pr_panel::Repo { heading: "acme/app".into(), pulls, note: None, failed: None }], ..Default::default() }
}

const KEY: &str = "acme-app-1";

#[test]
fn a_choice_made_while_github_is_read_is_kept() {
    let mut known = Known { board: Some(board(standing(&[]))), ..Default::default() };
    known.standing_mut(KEY).unwrap().choice.open = Some(true);
    let mut untouched = known.clone();
    known.take(board(standing(&[])), &BTreeSet::from([KEY.to_string()]));
    assert_eq!(known.standing(KEY).unwrap().choice.open, Some(true));
    // Otherwise what is stored wins.
    untouched.take(board(standing(&[])), &BTreeSet::new());
    assert!(untouched.standing(KEY).unwrap().choice.is_empty());
}

#[test]
fn a_question_goes_when_what_it_says_no_longer_holds() {
    let mut chosen = standing(&[]);
    chosen.choice.open = Some(true);
    let asked = (chosen.facts.clone(), chosen.choice.clone());
    let mut known = Known { board: Some(board(chosen.clone())), asking: BTreeMap::from([(KEY.into(), asked)]), ..Default::default() };
    known.take(board(chosen.clone()), &BTreeSet::new());
    assert_eq!(known.asking.len(), 1, "the same reading keeps it");
    chosen.facts.outstanding = vec!["lint fails".into()];
    known.take(board(chosen), &BTreeSet::new());
    assert!(known.asking.is_empty());
}

#[test]
fn the_state_filter_hides_the_rest_and_says_when_nothing_is_left() {
    let mut known = Known { board: Some(board(standing(&[]))), ..Default::default() };
    let keys = |known: &Known| shown_rows(known).into_iter().map(|(key, _)| key).collect::<Vec<_>>();
    assert_eq!(keys(&known), ["repo-0", KEY, "acme-app-2"]);
    known.only = Some(PullState::Merged);
    assert_eq!(keys(&known), ["repo-0", "acme-app-2"]);
    known.only = Some(PullState::Closed);
    assert_eq!(shown_rows(&known), [("none".to_string(), Row::Note("None is closed".into()))]);
}

#[test]
fn a_label_the_list_lacks_can_still_be_taken_off() {
    let mut one = standing(&["old"]);
    one.labels = vec![RepoLabel { name: "bug".into(), color: String::new() }];
    assert_eq!(label_options(&one).into_iter().map(|o| o.key).collect::<Vec<_>>(), ["bug", "old"]);
}
