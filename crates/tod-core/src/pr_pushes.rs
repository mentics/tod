//! Nothing reaches the pull request unreviewed (`doc/lifecycle/find-it-first.md`,
//! section 8): the heads a node's pull request moves to, checked against what
//! tod's own review cleared and what tod itself pushed.
//!
//! With the review steps on in `pr_draft` and `pr_review` (`crate::pr_draft_review`),
//! every change is reviewed on the local head before the pull request agent is told
//! to push it. A head that reaches the pull request any other way (an agent
//! that pushed when told only to commit, the user's conversation told to "push
//! now", a push from another checkout) is a defect in the process. So around
//! every agent turn the autopilot runs on a node in `pr_draft` or `pr_review`,
//! and when a conversation the user directs on such a node ends, [`check`]
//! reads each linked pull request's head (one uncached look,
//! `PrFeed::pushed_head`) and records each new one (`tod_store::pr_pushes`):
//! the first seen in a `pr_draft` stay as its baseline, one tod expected
//! (`expected`: the push turn's local head, GitHub's Update branch) or one its
//! review cleared as accounted for, tod's own merge of origin's branch into the
//! checkout ([`is_bring_in_merge`]), and anything else as **unreviewed**, with
//! the turn it appeared around, a failed note in the node's Activity, and the
//! journey's `DataChanged` row. In `pr_draft` the autopilot then reviews that
//! head at once ([`review_owed_now`]); there is no `pre-push` hook.
//!
//! A conversation the user directs commits on the node's branch rather than
//! pushing (`workspace/codebase.md`, "Pushing"). [`after_conversation`] finds
//! those commits ([`held_commits`]), tells the user they are reviewed before
//! they are pushed, and wakes the node's run, whose `pr_draft` or `pr_review`
//! loop adopts them as a change awaiting review (`Autopilot::babysit`), so tod's Review →
//! Fix loop and the checks run on them before the pull request agent pushes.

use crate::conversation::protocol::RunNotice;
use crate::pr_readiness::{LivePr, PrFeed, pr_label};
use anyhow::{Context, Result};
use rusqlite::Connection;
use std::path::Path;
use tod_store::conversation::ProtocolKind;
use tod_store::fleet::{FleetMutation, FleetStore, Workdir};
use tod_store::github::NodePr;
use tod_store::node_timeline::{KIND_NOTE, TimelineEntry};
use tod_store::outline::uuid_blob::now_ms;
use tod_store::phase::PhaseRepo;
use tod_store::pr_pushes::{
    PrPush, PrPushRepo, VERDICT_BASELINE, VERDICT_MECHANICAL, VERDICT_REVIEWED, VERDICT_TOD, VERDICT_UNREVIEWED,
};
use uuid::Uuid;

/// The states whose pull request is watched.
pub const STATES: [&str; 2] = ["pr_draft", "pr_review"];

/// A commit id, shortened for a message.
pub fn short(sha: &str) -> &str {
    &sha[..sha.len().min(12)]
}

/// The node's state when its pull request's heads are watched: in
/// [`STATES`], with the review steps on (with them off nothing is reviewed
/// before it is pushed, so nothing could be told apart) and a linked pull
/// request. `None` otherwise.
pub fn watched(conn: &Connection, node: Uuid) -> Result<Option<(String, Vec<NodePr>)>> {
    let Some(state) = tod_store::outline::repos::NodeRepo::new(conn).get_lifecycle(node)? else {
        return Ok(None);
    };
    if !STATES.contains(&state.as_str()) || !crate::pr_draft_review::enabled(conn, node)? {
        return Ok(None);
    }
    let prs = tod_store::github::NodePrRepo::new(conn).read(node)?.prs;
    Ok((!prs.is_empty()).then_some((state, prs)))
}

/// Reads each linked pull request's head now and records each one not seen
/// before (see the module docs). `around` is the conversation whose turn just
/// ran (`None`: before a turn, or outside any); `expected` the heads tod
/// itself had pushed. Returns the unreviewed ones it recorded. Nothing when
/// the node is not [`watched`]. The inner `Err` is a failed look at GitHub,
/// naming the pull request whose head could not be read (the caller's to
/// retry); the outer one a failure of the store.
pub fn check(
    fleet: &FleetStore,
    feed: &dyn PrFeed,
    node: Uuid,
    around: Option<(Uuid, ProtocolKind)>,
    expected: &[String],
) -> Result<std::result::Result<Vec<PrPush>, String>> {
    let Some((state, prs)) = fleet.read(|conn| watched(conn, node))? else {
        return Ok(Ok(Vec::new()));
    };
    let mut unreviewed = Vec::new();
    let mut wrote = false;
    for pr in &prs {
        let label = pr_label(pr);
        let head = match feed.pushed_head(pr) {
            Ok(head) => head,
            Err(err) => {
                if wrote {
                    fleet.writer().flush()?;
                }
                return Ok(Err(format!("reading the head of {}: {err}", pr.url)));
            }
        };
        let Some(head) = head else { continue };
        let (latest, stay, cleared) = fleet.read(|conn| {
            Ok((
                PrPushRepo::new(conn).latest(node, &label)?,
                PhaseRepo::new(conn).stay_started_at(node)?,
                crate::pr_draft_review::cleared_shas(conn, node, state == "pr_review")?,
            ))
        })?;
        let new_stay = state == crate::pr_draft_review::STATE
            && latest.as_ref().is_some_and(|l| stay.is_some_and(|stay| l.seen_at < stay));
        if latest.as_ref().is_some_and(|l| l.head == head) && !new_stay {
            continue;
        }
        let verdict = if latest.is_none() || new_stay {
            VERDICT_BASELINE
        } else if expected.contains(&head) {
            VERDICT_TOD
        } else if cleared.contains(&head) {
            VERDICT_REVIEWED
        } else if is_bring_in_merge(fleet, node, pr, &head, latest.as_ref().map(|l| l.head.as_str()), expected, &cleared)? {
            // tod's own merge of origin's branch into the checkout before a
            // push (`provision::bring_in_origin`, in the app's push and the
            // supervisor's): nothing but the reviewed head and what origin
            // already had, so no review is owed and it is tod's own push.
            VERDICT_TOD
        } else {
            VERDICT_UNREVIEWED
        };
        let push = PrPush {
            id: Uuid::new_v4(),
            node_id: node,
            pr: label.clone(),
            head: head.clone(),
            previous: latest.map(|l| l.head),
            verdict: verdict.to_string(),
            lifecycle: state.clone(),
            conversation_id: around.map(|(id, _)| id),
            protocol: around.map(|(_, kind)| kind.as_str().to_string()),
            seen_at: now_ms(),
        };
        let note = push.is_unreviewed().then(|| Box::new(note_for(&push, &pr.url)));
        if push.is_unreviewed() {
            tracing::warn!(node = %node, pr = %label, head = %head, around = %push.around(), "unreviewed push to the pull request");
            unreviewed.push(push.clone());
        }
        fleet.enqueue(FleetMutation::RecordPrPush { push: Box::new(push), note })?;
        wrote = true;
    }
    if wrote {
        fleet.writer().flush()?;
    }
    Ok(Ok(unreviewed))
}

/// Whether `head` is the merge tod made when it brought origin's branch into
/// the node's checkout before a push (`tod_store::fleet::provision::bring_in_origin`,
/// which both the app's push and the supervisor's `push_repo` use), and so holds
/// nothing a review owes a look. All of these must hold, each read from git:
///
/// 1. two parents, the first one already `covered` (pushed by tod, or cleared
///    by its review);
/// 2. the second parent was on origin before the push: it is (an ancestor of)
///    a head tod recorded for the pull request that was not flagged, or one
///    tod pushed or had GitHub make. A local-only commit is never that, and
///    nothing the checkout can write counts; and it launders no flagged head:
///    no recorded unreviewed head that no review cleared comes in through it;
/// 3. the head's tree is exactly what a clean merge of the two parents gives
///    (`git merge-tree --write-tree`): a conflict resolution, an extra change
///    and a dropped side all differ.
///
/// The merge's message is no proof and is not read. A head the checkout does
/// not have, or a git too old for `merge-tree --write-tree` (git 2.38), is not
/// covered, so the head stays unreviewed, as before. Only asked of a head that
/// would otherwise be unreviewed.
fn is_bring_in_merge(
    fleet: &FleetStore,
    node: Uuid,
    pr: &NodePr,
    head: &str,
    previous: Option<&str>,
    expected: &[String],
    cleared: &[String],
) -> Result<bool> {
    let Some(cwd) = tod_store::fleet::provision::launch_cwd_if_made_checked(fleet, &node.to_string())? else {
        return Ok(false);
    };
    let dir = crate::pr_draft_review::repo_dir(&cwd, &pr.owner, &pr.repo)?;
    let object = format!("{head}^{{commit}}");
    if !dir.git_output(&["cat-file", "-e", &object])?.status.success() {
        return Ok(false);
    }
    let parents = dir.git(&["rev-list", "--parents", "-n1", head])?;
    let ids: Vec<&str> = parents.split_whitespace().collect();
    let [_, first, second] = ids.as_slice() else {
        return Ok(false);
    };
    if !expected.iter().chain(cleared.iter()).any(|c| c == first) {
        return Ok(false);
    }
    // The second parent was on origin before this push, by what tod itself
    // recorded: every head it recorded for the pull request that was not
    // flagged, the previous head, and the heads tod pushed or made GitHub make
    // (its Update branch), which the run holds. Nothing the checkout can write
    // (a remote-tracking ref or its reflog) counts: an agent can put a local
    // commit there. Residual limit: a base merge a person made on GitHub that
    // tod never recorded is not recognised, and stays unreviewed.
    let (recorded, reviewed) = fleet.read(|conn| {
        let reviewed = match crate::pr_draft_review::latest_review(conn, node)? {
            Some(review) => crate::pr_draft_review::reviewed_heads(conn, review.id)?.unwrap_or_default(),
            None => Default::default(),
        };
        Ok((PrPushRepo::new(conn).list_for_node(node)?, reviewed))
    })?;
    let label = pr_label(pr);
    let recorded: Vec<PrPush> = recorded.into_iter().filter(|p| p.pr == label).collect();
    let is_ancestor = |a: &str, b: &str| -> Result<bool> { Ok(dir.git_output(&["merge-base", "--is-ancestor", a, b])?.status.success()) };
    let mut tips: Vec<&str> = previous.into_iter().collect();
    tips.extend(expected.iter().map(String::as_str));
    tips.extend(recorded.iter().filter(|p| !p.is_unreviewed()).map(|p| p.head.as_str()));
    let mut on_origin = false;
    for tip in tips {
        if is_ancestor(second, tip)? {
            on_origin = true;
            break;
        }
    }
    if !on_origin {
        return Ok(false);
    }
    // The merge must not launder a head flagged unreviewed: one that no review
    // has cleared since (a cleared or reviewed head that has it in its history
    // covers it) and that the second parent brings in over the first.
    let excusers: Vec<&str> = cleared.iter().map(String::as_str).chain(reviewed.values().map(String::as_str)).collect();
    for u in recorded.iter().filter(|p| p.is_unreviewed()) {
        let mut excused = false;
        for r in &excusers {
            if is_ancestor(&u.head, r)? {
                excused = true;
                break;
            }
        }
        if !excused && is_ancestor(&u.head, second)? && !is_ancestor(&u.head, first)? {
            return Ok(false);
        }
    }
    // The head is exactly the clean merge of its parents.
    let merged = dir.git_output(&["merge-tree", "--write-tree", first, second])?;
    match merged.status.code() {
        Some(0) => {}
        Some(1) => return Ok(false),
        _ => {
            tracing::warn!(
                %head,
                "git merge-tree --write-tree is not available or failed, so a bring-in merge cannot be told from other heads: {}",
                String::from_utf8_lossy(&merged.stderr).trim()
            );
            return Ok(false);
        }
    }
    let tree = String::from_utf8_lossy(&merged.stdout).lines().next().unwrap_or("").trim().to_string();
    let head_tree = dir.git(&["rev-parse", &format!("{head}^{{tree}}")])?;
    Ok(!tree.is_empty() && tree == head_tree)
}

/// The local head of a linked pull request's repository when the checkout holds
/// commits that tod's records do not cover (shepherd gap 163, ENG-3559): the
/// work a push would send to the pull request unreviewed. `None` when the node
/// is not [`watched`], its checkout is not made (`cwd` `None` asks the store),
/// or every commit is covered.
///
/// **Covered** is what tod itself recorded or holds, never what the checkout
/// can write (a remote-tracking ref says nothing, as in [`is_bring_in_merge`]):
/// the heads recorded for the pull request that were not flagged (baseline,
/// reviewed, tod's own, mechanical), the heads the latest own review cleared
/// (and the heads of its report), and `tod_pushed`, the heads tod pushed and
/// has not yet seen recorded. A commit reachable from one of those that this
/// checkout has is covered. A commit in `except` (a quick fix's own, which its
/// small review read) is not counted, and nor is a merge commit both of whose
/// parents are covered when its tree is exactly what a clean merge of them
/// gives (tod's own bring-in merge before it is seen on GitHub, a conflict-free
/// merge of covered work). A conflict resolution or a change inside a merge is
/// never covered. With none of the recorded heads in the checkout nothing can
/// be told, so nothing is held (the push then ends in the flag and the
/// at-once review, as before). A local merge of the base is not exempt: it is
/// held and reviewed like any other commit. That costs a review round, never a
/// missed change, and `pr_change`'s "a merge of the base alone does not count"
/// rule belongs to the agent's own round, which compares the branch's change
/// before and after (here there is no "before").
///
/// Every push of a node's branch that tod makes asks this first, through
/// `autopilot::holds_change` (the runners' boundary and run-end pushes, the
/// supervisor's boundary push) or directly (the quick fix's push), and the
/// babysitter adopts what it finds as a held change (`PrChange::held`).
pub fn unrecorded_local(
    fleet: &FleetStore,
    node: Uuid,
    cwd: Option<&Workdir>,
    tod_pushed: &[String],
    except: &[String],
) -> Result<Option<String>> {
    let Some((state, prs)) = fleet.read(|conn| watched(conn, node))? else {
        return Ok(None);
    };
    let owned;
    let cwd = match cwd {
        Some(cwd) => cwd,
        None => {
            let Some(made) = tod_store::fleet::provision::launch_cwd_if_made_checked(fleet, &node.to_string())? else {
                return Ok(None);
            };
            owned = made;
            &owned
        }
    };
    let (recorded, cleared, reviewed) = fleet.read(|conn| {
        let reviewed = match crate::pr_draft_review::latest_review(conn, node)? {
            Some(review) => crate::pr_draft_review::reviewed_heads(conn, review.id)?.unwrap_or_default(),
            None => Default::default(),
        };
        Ok((
            PrPushRepo::new(conn).list_for_node(node)?,
            crate::pr_draft_review::cleared_shas(conn, node, state == "pr_review")?,
            reviewed,
        ))
    })?;
    for pr in &prs {
        let label = pr_label(pr);
        let dir = crate::pr_draft_review::repo_dir(cwd, &pr.owner, &pr.repo)?;
        let local = dir.git(&["rev-parse", "HEAD"])?;
        let mut tips: Vec<&str> = recorded.iter().filter(|p| p.pr == label && !p.is_unreviewed()).map(|p| p.head.as_str()).collect();
        tips.extend(cleared.iter().map(String::as_str));
        tips.extend(reviewed.values().map(String::as_str));
        tips.extend(tod_pushed.iter().map(String::as_str));
        let mut present: Vec<&str> = Vec::new();
        for tip in tips {
            if present.contains(&tip) {
                continue;
            }
            if dir.git_output(&["cat-file", "-e", &format!("{tip}^{{commit}}")])?.status.success() {
                present.push(tip);
            }
        }
        if present.is_empty() || present.contains(&local.as_str()) {
            continue;
        }
        let mut args = vec!["rev-list", "--parents", local.as_str(), "--not"];
        args.extend(present.iter().copied());
        let listed = dir.git(&args)?;
        let uncovered: Vec<Vec<&str>> = listed.lines().map(|l| l.split_whitespace().collect()).collect();
        let is_uncovered = |sha: &str| uncovered.iter().any(|c| c.first() == Some(&sha));
        let mut left = false;
        for commit in &uncovered {
            let Some(&sha) = commit.first() else { continue };
            if except.iter().any(|e| e == sha) {
                continue;
            }
            if let [_, first, second] = commit.as_slice()
                && !is_uncovered(first)
                && !is_uncovered(second)
                && is_clean_merge(&dir, sha, first, second)?
            {
                continue;
            }
            left = true;
            break;
        }
        if left {
            return Ok(Some(local));
        }
    }
    Ok(None)
}

/// Whether `merge`'s tree is exactly what a clean merge of `first` and
/// `second` gives. A git without `merge-tree --write-tree` (2.38) answers no.
fn is_clean_merge(dir: &Workdir, merge: &str, first: &str, second: &str) -> Result<bool> {
    let merged = dir.git_output(&["merge-tree", "--write-tree", first, second])?;
    if merged.status.code() != Some(0) {
        return Ok(false);
    }
    let tree = String::from_utf8_lossy(&merged.stdout).lines().next().unwrap_or("").trim().to_string();
    let head_tree = dir.git(&["rev-parse", &format!("{merge}^{{tree}}")])?;
    Ok(!tree.is_empty() && tree == head_tree)
}

/// Records that tod's own fixer commit `head` (the pull request's `pr`, which
/// stood at `previous`) reached the pull request: a **mechanical** change, for
/// which no review is owed (`doc/requests/design.md` 4.2.3). Called once the
/// push has succeeded, so a head that never arrived is never recorded.
pub fn record_mechanical(fleet: &FleetStore, node: Uuid, pr: &NodePr, previous: Option<String>, head: &str, lifecycle: &str) -> Result<()> {
    let push = PrPush {
        id: Uuid::new_v4(),
        node_id: node,
        pr: pr_label(pr),
        head: head.to_string(),
        previous,
        verdict: VERDICT_MECHANICAL.to_string(),
        lifecycle: lifecycle.to_string(),
        conversation_id: None,
        protocol: None,
        seen_at: now_ms(),
    };
    fleet.enqueue(FleetMutation::RecordPrPush { push: Box::new(push), note: None })?;
    fleet.writer().flush()?;
    Ok(())
}

/// Records that the commit `head` of a quick fix (`doc/requests/design.md`
/// section 5) reached the pull request `pr` after the small-change review
/// (`crate::conversation::small_review`, conversation `review`) found nothing
/// wrong with it. It is recorded as a [`VERDICT_MECHANICAL`] head, so no
/// further review is owed (`pr_draft_review::owed` exempts a head that moved
/// only by such pushes); the protocol and conversation say what reviewed it.
pub fn record_small_reviewed(fleet: &FleetStore, node: Uuid, pr: &NodePr, previous: Option<String>, head: &str, lifecycle: &str, review: Uuid) -> Result<()> {
    let push = PrPush {
        id: Uuid::new_v4(),
        node_id: node,
        pr: pr_label(pr),
        head: head.to_string(),
        previous,
        verdict: VERDICT_MECHANICAL.to_string(),
        lifecycle: lifecycle.to_string(),
        conversation_id: Some(review),
        protocol: Some(ProtocolKind::SmallReview.as_str().to_string()),
        seen_at: now_ms(),
    };
    fleet.enqueue(FleetMutation::RecordPrPush { push: Box::new(push), note: None })?;
    fleet.writer().flush()?;
    Ok(())
}

/// The failed note an unreviewed push leaves in the node's Activity.
fn note_for(push: &PrPush, url: &str) -> TimelineEntry {
    let from = push.previous.as_deref().map(short).unwrap_or("unknown");
    let then = if push.lifecycle == crate::pr_draft_review::STATE {
        "tod reviews that head now."
    } else {
        "In pr_review tod reviews a change before the pull request agent pushes it, but does not review a head that \
         reached the pull request another way: move the node back to pr_draft to have tod review it."
    };
    TimelineEntry::new(
        push.node_id,
        KIND_NOTE,
        &push.lifecycle,
        format!("Unreviewed push to {}", push.pr),
        true,
        format!(
            "{url} moved from {from} to {} {}, and tod's review had not cleared {}: a push outside the reviewed flow, \
             where a change is committed, reviewed and checked, and only then pushed by the pull request agent. \
             It is a process failure, counted when the node learns. {then}",
            short(&push.head),
            push.around(),
            short(&push.head),
        ),
    )
}

/// The unreviewed pushes still at their pull request's head (`live`) that no
/// own review in this `pr_draft` stay has reviewed yet: what the autopilot
/// reviews at once. Empty outside `pr_draft` or with the review steps off.
pub fn review_owed_now(conn: &Connection, node: Uuid, live: &[LivePr]) -> Result<Vec<PrPush>> {
    if !crate::pr_draft_review::enabled(conn, node)? {
        return Ok(Vec::new());
    }
    let stay = PhaseRepo::new(conn).stay_started_at(node)?;
    let reviewed = match crate::pr_draft_review::latest_review(conn, node)? {
        Some(review) => crate::pr_draft_review::reviewed_heads(conn, review.id)?.unwrap_or_default(),
        None => Default::default(),
    };
    let current = crate::pr_draft_review::current_heads(live);
    Ok(PrPushRepo::new(conn)
        .unreviewed(node)?
        .into_iter()
        .filter(|p| p.lifecycle == crate::pr_draft_review::STATE && stay.is_none_or(|stay| p.seen_at >= stay))
        .filter(|p| current.get(&p.pr) == Some(&p.head) && reviewed.get(&p.pr) != Some(&p.head))
        .collect())
}

/// Whether the checkout `cwd` holds commits on top of the pull request's
/// head `head` (its repository's own checkout, [`crate::pr_draft_review::repo_dir`]):
/// `head` is there and an ancestor of a different `HEAD`. A checkout that does
/// not have `head` (someone pushed from elsewhere) holds nothing to push.
/// Returns the local head when it does.
pub fn held_commits(cwd: &Workdir, pr: &NodePr, head: &str) -> Result<Option<String>> {
    let dir = crate::pr_draft_review::repo_dir(cwd, &pr.owner, &pr.repo)?;
    let local = dir.git(&["rev-parse", "HEAD"]).with_context(|| format!("reading the head commit in {dir}"))?;
    if local == head {
        return Ok(None);
    }
    let object = format!("{head}^{{commit}}");
    let has = dir.git_output(&["cat-file", "-e", &object])?;
    if !has.status.success() {
        return Ok(None);
    }
    let ancestor = dir.git_output(&["merge-base", "--is-ancestor", head, "HEAD"])?;
    match ancestor.status.code() {
        Some(0) => Ok(Some(local)),
        Some(1) => Ok(None),
        _ => anyhow::bail!(
            "git merge-base --is-ancestor {head} HEAD failed in {dir}: {}",
            String::from_utf8_lossy(&ancestor.stderr).trim()
        ),
    }
}

/// Commits in the checkout `cwd` that a linked pull request does not have, as
/// far as the checkout knows: for each of `prs`, its repository's checkout
/// ([`crate::pr_draft_review::repo_dir`]) on a branch that `origin` has
/// (`refs/remotes/origin/<branch>`), with local commits on top of that ref.
/// No GitHub read and no fetch: a branch `origin` lacks, a detached head, or
/// a checkout that does not have origin's head says nothing. Each is
/// `(pull request label, branch, commits)`.
pub fn not_on_pull_request(cwd: &Workdir, prs: &[NodePr]) -> Result<Vec<(String, String, usize)>> {
    let mut out = Vec::new();
    for pr in prs {
        let dir = crate::pr_draft_review::repo_dir(cwd, &pr.owner, &pr.repo)?;
        let branch = dir.git(&["rev-parse", "--abbrev-ref", "HEAD"]).with_context(|| format!("reading the branch in {dir}"))?;
        if branch.is_empty() || branch == "HEAD" {
            continue;
        }
        let remote = format!("refs/remotes/origin/{branch}");
        let found = dir.git_output(&["rev-parse", "--verify", "--quiet", &remote])?;
        if !found.status.success() {
            continue;
        }
        let head = String::from_utf8_lossy(&found.stdout).trim().to_string();
        if held_commits(cwd, pr, &head)?.is_none() {
            continue;
        }
        let count = dir.git(&["rev-list", "--count", &format!("{head}..HEAD")])?;
        let count: usize = count.trim().parse().with_context(|| format!("git rev-list --count gave `{count}` in {dir}"))?;
        if count > 0 {
            out.push((crate::pr_readiness::pr_label(pr), branch, count));
        }
    }
    Ok(out)
}

/// The local head when the node's checkout holds commits on top of every
/// linked pull request's head (`live`) that it has; `None` when it holds
/// none, or the checkout is not made (nothing makes it here).
pub fn held_for(fleet: &FleetStore, node: Uuid, live: &[LivePr]) -> Result<Option<String>> {
    let Some(cwd) = tod_store::fleet::provision::launch_cwd_if_made_checked(fleet, &node.to_string())? else {
        return Ok(None);
    };
    let mut held = None;
    for p in live.iter().filter(|p| !p.assessment.merged) {
        let Some(head) = p.head_sha.as_deref() else { continue };
        if let Some(local) = held_commits(&cwd, &p.pr, head)? {
            held = Some(local);
        }
    }
    Ok(held)
}

/// Brings the node's pending waits forward to now, so its run looks again at
/// once (a wait in `pr_draft` or for a person's review).
pub fn wake_run(fleet: &FleetStore, node: Uuid) -> Result<()> {
    let waits = fleet.read(|conn| Ok(tod_store::waits::WaitRepo::new(conn).list_pending_for_node(node)?))?;
    let now = now_ms();
    for wait in waits {
        fleet.interview(
            "autopilot",
            tod_store::interview::InterviewCommand::RescheduleWait { wait_id: wait.id, due_at: now },
        )?;
    }
    Ok(())
}

/// When a conversation the user directs (`kind`) ends on a node whose pull
/// request is [`watched`]: records a head it pushed ([`check`], around this
/// conversation), and finds the commits it made and did not push
/// ([`held_commits`]). Both are told to the user, and wake the node's run,
/// which reviews either before anything more reaches the pull request.
pub fn after_conversation(
    fleet: &FleetStore,
    data_root: &Path,
    conversation_id: Uuid,
    kind: ProtocolKind,
    node: Uuid,
) -> Result<Vec<RunNotice>> {
    let Some((state, prs)) = fleet.read(|conn| watched(conn, node))? else {
        return Ok(Vec::new());
    };
    let feed = crate::pr_readiness::feed_for(data_root).ok_or_else(|| {
        anyhow::anyhow!("GitHub credentials are not set up, so whether this conversation pushed the pull request cannot be told")
    })?;
    let mut notices = Vec::new();
    let pushed = check(fleet, feed.as_ref(), node, Some((conversation_id, kind)), &[])?.map_err(anyhow::Error::msg)?;
    for push in &pushed {
        notices.push(RunNotice::Warning(format!(
            "This conversation pushed {} to {} before tod reviewed it. It is recorded as an unreviewed push{}",
            short(&push.head),
            push.pr,
            if state == crate::pr_draft_review::STATE { ", and tod reviews it now." } else { "." }
        )));
    }
    let mut held = Vec::new();
    if let Some(cwd) = tod_store::fleet::provision::launch_cwd_if_made_checked(fleet, &node.to_string())? {
        for pr in &prs {
            let Some(head) = feed
                .pushed_head(pr)
                .map_err(|err| anyhow::anyhow!("reading the head of {}: {err}", pr.url))?
            else {
                continue;
            };
            if let Some(local) = held_commits(&cwd, pr, &head)? {
                held.push((pr_label(pr), head, local));
            }
        }
    }
    if !held.is_empty() {
        let prs: Vec<&str> = held.iter().map(|(label, _, _)| label.as_str()).collect();
        // In `pr_draft` and `pr_review` alike ([`watched`] needs the review
        // steps on): the run adopts them as a change awaiting review.
        let (title, said) = (
            "Conversation commits held for review",
            format!(
                "This conversation's commits are not on {} yet: tod reviews them first{}, and the pull request agent pushes them once that is clean.",
                prs.join(", "),
                if state == crate::pr_draft_review::STATE { " and runs the checks" } else { "" }
            ),
        );
        let detail = held
            .iter()
            .map(|(label, head, local)| format!("{label}: {} on top of the pushed {}", short(local), short(head)))
            .collect::<Vec<_>>()
            .join("; ");
        let entry = TimelineEntry::new(node, KIND_NOTE, &state, title, false, format!("{said} ({detail})"));
        fleet.enqueue(FleetMutation::RecordTimeline(Box::new(entry)))?;
        fleet.writer().flush()?;
        notices.push(RunNotice::Warning(said));
    }
    if !pushed.is_empty() || !held.is_empty() {
        wake_run(fleet, node)?;
    }
    Ok(notices)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &std::path::Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    /// Commits on top of what `origin` has of the branch are named; once
    /// pushed, nothing is.
    #[test]
    fn local_commits_the_pull_request_lacks_are_counted() {
        let root = tempfile::tempdir().unwrap();
        let origin = root.path().join("origin.git");
        let work = root.path().join("work");
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "--bare", "-q"]);
        std::fs::create_dir_all(&work).unwrap();
        git(&work, &["init", "-q", "-b", "task/x"]);
        git(&work, &["remote", "add", "origin", origin.to_str().unwrap()]);
        git(&work, &["commit", "-q", "--allow-empty", "-m", "one"]);
        git(&work, &["push", "-q", "origin", "task/x"]);
        let cwd = Workdir::Host(work.clone());
        let pr = NodePr::new("o", "r", 1);
        assert!(not_on_pull_request(&cwd, std::slice::from_ref(&pr)).unwrap().is_empty());
        git(&work, &["commit", "-q", "--allow-empty", "-m", "two"]);
        git(&work, &["commit", "-q", "--allow-empty", "-m", "three"]);
        assert_eq!(
            not_on_pull_request(&cwd, std::slice::from_ref(&pr)).unwrap(),
            [("o/r#1".to_string(), "task/x".to_string(), 2)]
        );
        git(&work, &["push", "-q", "origin", "task/x"]);
        assert!(not_on_pull_request(&cwd, &[pr]).unwrap().is_empty());
    }
}
