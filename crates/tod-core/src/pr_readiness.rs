//! What makes a pull request ready, decided from what GitHub says about it,
//! and what the babysitter has to do — or wait for — to get it there.
//! Spec: `doc/lifecycle/pr-readiness.md`.
//!
//! Everything here is pure: it takes a [`PrSnapshot`] (read by
//! `tod_store::github::Github::get_pr_snapshot`) and the settings, and says
//! which criteria hold ([`Assessment`]) and what comes next ([`Next`]). The
//! gate's criteria (`crate::gate::derived`) and the autopilot's `pr` loop
//! both read it, so they cannot disagree.

use chrono::{DateTime, Utc};
use tod_store::github::{PrSnapshot, PrStatus, ReviewThread};
use tod_store::settings::{PrReadinessSettings, PrReviewBotSettings, UnrelatedCheck, UnrelatedStanding};

/// A review bot whose comment carries a score. Built in; the project's
/// settings only choose and tune them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewBot {
    /// The name settings use.
    pub name: &'static str,
    /// The GitHub login its comments come from.
    pub author: &'static str,
    /// What the summary comment's score line starts with; `<n>/5` follows.
    score_label: &'static str,
    /// What the bot's comment of findings it could not post inline (their
    /// lines are outside the diff) carries, when it leaves one.
    outside_diff_marker: Option<&'static str>,
    /// The comment that asks this bot for a review, when the project's
    /// settings give no `ask` of their own: without one tod could never ask,
    /// and a bot would be called silent having never been asked.
    default_ask: &'static str,
}

pub const GREPTILE: ReviewBot = ReviewBot {
    name: "greptile",
    author: "greptile-apps",
    score_label: "Confidence Score:",
    outside_diff_marker: Some("<!-- greptile_outside_diff -->"),
    default_ask: "@greptileai please review",
};

/// The comment tod posts to ask `configured` for a review: the settings'
/// `ask` when set, else the built-in bot's own. `None` for a bot tod does
/// not know and has no `ask` for. Every reader of "what counts as an ask"
/// goes through this, so the agent's own pings are counted the same way.
pub fn ask_text(configured: &PrReviewBotSettings) -> Option<String> {
    configured
        .ask
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .or_else(|| builtin_bot(&configured.name).map(|b| b.default_ask))
        .map(str::to_string)
}

/// What marks a comment as a request to the bot, lower case: the `@handle`
/// words of its ask text (so "@somebot please review" and "@somebot take
/// another look" are both asks), else the whole ask text.
pub fn ask_markers(configured: &PrReviewBotSettings) -> Vec<String> {
    let Some(ask) = ask_text(configured) else { return Vec::new() };
    let handles: Vec<String> = ask
        .split_whitespace()
        .filter(|w| w.starts_with('@') && w.len() > 1)
        .map(|w| w.trim_end_matches(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '[' | ']'))).to_ascii_lowercase())
        .filter(|w| w.len() > 1)
        .collect();
    if handles.is_empty() { vec![ask.to_ascii_lowercase()] } else { handles }
}

/// Whether `body` asks the bot, by any of `markers` ([`ask_markers`]); a
/// handle counts only as a whole word, so `@somebot` is not `@somebotics`.
fn is_ask(body: &str, markers: &[String]) -> bool {
    let body = body.to_ascii_lowercase();
    markers.iter().any(|m| {
        let mut from = 0;
        while let Some(at) = body[from..].find(m.as_str()) {
            let start = from + at;
            let end = start + m.len();
            let boundary = !m.starts_with('@')
                || !body[end..].chars().next().is_some_and(|c| c.is_alphanumeric() || matches!(c, '-' | '_'));
            if boundary {
                return true;
            }
            from = start + 1;
        }
        false
    })
}

/// The built-in bot `name` selects.
pub fn builtin_bot(name: &str) -> Option<&'static ReviewBot> {
    builtin_bots().into_iter().find(|bot| bot.name.eq_ignore_ascii_case(name.trim()))
}

/// Every built-in bot: the one list [`builtin_bot`] and the refusal of a
/// request about a bot ([`crate::babysitter_request`]) read.
pub fn builtin_bots() -> [&'static ReviewBot; 1] {
    [&GREPTILE]
}

impl ReviewBot {
    /// The score in a comment, from a `Confidence Score: N/5` line near the
    /// top (markdown emphasis and HTML around it are ignored). `None` when
    /// the comment has no such line: it is not a review.
    /// Whether `login` is this bot. GitHub names an app's account with a `[bot]`
    /// suffix (`greptile-apps[bot]`).
    pub fn is_author(&self, login: &str) -> bool {
        login.trim_end_matches("[bot]").eq_ignore_ascii_case(self.author)
    }

    pub fn parse_score(&self, body: &str) -> Option<u8> {
        for line in body.lines().map(str::trim).filter(|l| !l.is_empty()).take(12) {
            let plain: String = strip_markup(line);
            let Some(at) = plain.to_ascii_lowercase().find(&self.score_label.to_ascii_lowercase()) else {
                continue;
            };
            let rest = plain[at + self.score_label.len()..].trim_start();
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            let after = rest[digits.len()..].trim_start();
            let out_of = after.strip_prefix('/')?.trim_start();
            if !out_of.starts_with('5') {
                return None;
            }
            return digits.parse::<u8>().ok().filter(|n| (1..=5).contains(n));
        }
        None
    }
}

/// `line` without `*`, `_`, backticks and `<tag>`s.
fn strip_markup(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_tag = false;
    for c in line.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if in_tag => {}
            '*' | '_' | '`' => {}
            _ => out.push(c),
        }
    }
    out
}

/// Where a bot's review stands for the pull request's current head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotStanding {
    /// It reviewed the current head, with this score.
    Current { score: u8 },
    /// It reviewed an earlier head (`last_score`), or none it says a score
    /// for; the current one has not been reviewed.
    Stale { last_score: Option<u8> },
    /// It has never left a review.
    Missing,
}

/// One bot's standing on the snapshot, against the settings that name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotReport {
    pub settings: PrReviewBotSettings,
    pub bot: &'static ReviewBot,
    pub standing: BotStanding,
    /// When it last reviewed or scored the pull request: its latest review,
    /// or the latest edit of a comment of its that says a score.
    pub reviewed_at: Option<DateTime<Utc>>,
    /// The head has waited `rerun_after_minutes` for its review.
    pub overdue: bool,
    /// Comments asking it for a review (the settings' `ask` text) on the
    /// pull request since the head commit, whoever posted them: tod, or the
    /// agent by the project's skill.
    pub asks: u32,
    /// When the latest of them was posted.
    pub last_ask_at: Option<DateTime<Utc>>,
    /// Tod should ask it again now: `ask` is set, the review is overdue,
    /// fewer than `max_asks` asks were made for this head, and the last was
    /// at least `ask_every_minutes` ago.
    pub ask_due: bool,
    /// When the head commit was made.
    pub head_at: Option<DateTime<Utc>>,
    /// When the earliest of those asks was posted.
    pub first_ask_at: Option<DateTime<Utc>>,
    /// The bot's latest comment or review since the head commit says it will
    /// not review (`exhausted_pattern`): out of credits, say.
    pub exhausted: bool,
    /// The bot has a `fallback` that can stand in for it on this head (see
    /// `tod_store::OwnReviewState::fallback_usable`). Such a bot never raises
    /// the user's question: it is waited for, then given up on.
    pub fallback_usable: bool,
    /// tod's own review of the head is owed before the bot is asked or its
    /// fallback applies: the review steps are on in `pr_draft` and the head
    /// is not yet cleared.
    pub own_review_held: bool,
}

/// A bot left out of a draft pull request's assessment because it does not
/// review drafts (`PrReviewBotSettings::reviews_drafts`, else
/// [`reviews_drafts`]). Its review is required once the pull request is
/// ready, which only a person does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftSkipped {
    pub bot: String,
    /// Found from the repository's history, not set in the settings.
    pub detected: bool,
}

impl DraftSkipped {
    /// The line the task panel shows.
    pub fn note(&self) -> String {
        format!(
            "{} reviews only ready pull requests{}; its review is required after you mark the pull request ready",
            self.bot,
            if self.detected { " (seen in this repository's recent history)" } else { "" }
        )
    }
}

/// A bot given up on for a head, by its `fallback`: the gate relies on tod's
/// own review of that head instead. Never silent: the task panel says so and
/// the node's timeline records it ([`Self::note`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackApplied {
    pub bot: String,
    pub head_sha: Option<String>,
    pub asks: u32,
    /// Minutes from the first ask to the read.
    pub minutes: i64,
    /// The bot said it will not review (`exhausted_pattern`), rather than
    /// the time passing.
    pub exhausted: bool,
}

impl FallbackApplied {
    /// The line the task panel and the timeline show.
    pub fn note(&self) -> String {
        let head = self.head_sha.as_deref().map_or("the head".to_string(), |s| s.chars().take(7).collect());
        let asks = format!("{} ask{}", self.asks, if self.asks == 1 { "" } else { "s" });
        if self.exhausted {
            format!(
                "{} said it will not review (out of credits or at its limit) after {asks}; relying on tod's own review of {head}",
                self.bot
            )
        } else {
            format!(
                "{} did not review after {asks} over {} minutes; relying on tod's own review of {head}",
                self.bot, self.minutes
            )
        }
    }
}

/// A review thread that still wants an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenThread {
    pub id: String,
    pub path: Option<String>,
    pub line: Option<i64>,
    /// Replies of ours already in it: rounds spent on it.
    pub rounds: u32,
    pub reviewer: Option<String>,
}

/// Where the people's review of the pull request stands: the latest decisive
/// review (approval, requested changes, or a dismissal) of each reviewer who
/// is not a bot. Comments decide nothing here: a review with text and no verdict is [`ReviewComment`] feedback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HumanReview {
    /// No person has approved or asked for changes (or every such review
    /// was dismissed).
    Pending,
    /// At least one person approved and none asks for changes.
    Approved,
    /// At least one person asks for changes. `unaddressed` is when the
    /// request is newer than the head commit: nothing has been pushed since.
    ChangesRequested { unaddressed: bool },
}

/// A review a person left with text and no verdict (GitHub's `COMMENTED`)
/// since the head commit: feedback that wants an answer even though it
/// neither approves nor blocks. A bot's review (a score) is not one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewComment {
    /// `review` or `comment` (a top-level comment on the pull request).
    pub kind: &'static str,
    pub author: String,
    pub at: DateTime<Utc>,
    pub body: String,
}

/// What a pull request stands at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assessment {
    pub merged: bool,
    pub draft: bool,
    pub mergeable_state: Option<String>,
    /// GitHub's raw `mergeable` (`false` is a conflict; `None` while it is
    /// computed).
    pub mergeable: Option<bool>,
    /// Commits of its base the branch lacks (`PrStatus::behind_by`).
    pub behind_by: Option<u32>,
    pub checks: Option<String>,
    /// The checks behind a failing `checks` ([`PrStatus::failing_checks`]).
    pub failing_checks: Vec<String>,
    /// How each of them fails, where known ([`PrStatus::failing_signatures`]):
    /// what lets an answer about a check hold for the next head.
    pub failing_signatures: Vec<(String, String)>,
    /// Why an answer about a failing check cannot carry across heads
    /// ([`PrStatus::signature_notes`]), named for the agent and the user.
    pub signature_notes: Vec<(String, String)>,
    /// The failing checks whose failure is also on the base branch
    /// ([`PrStatus::base_failures`]): the change did not cause them, so they
    /// are never agent work and never a turn to lose; the user is asked once
    /// ([`crate::check_unrelated`]) what to do about them.
    pub base_failures: Vec<tod_store::github::BaseFailure>,
    /// A failing check that could not be compared with the base branch, and why
    /// ([`PrStatus::base_notes`]): no proof either way, shown rather than hidden.
    pub base_notes: Vec<(String, String)>,
    /// The failing checks whose jobs failed for the infrastructure's reasons
    /// ([`PrStatus::infra_failures`]): tod reruns them, no agent turn
    /// (`Autopilot::rerun_infra_failures`).
    pub infra_failures: Vec<tod_store::github::InfraFailure>,
    /// The failing checks' Actions jobs ([`PrStatus::failed_jobs`]): what the
    /// flake probe reruns before the user is asked about a failing check.
    pub failed_jobs: Vec<tod_store::github::FailedJob>,
    /// A check is still running, whatever else failed.
    pub checks_running: bool,
    /// Every check on the head with its result ([`PrStatus::check_results`]).
    pub check_results: Vec<(String, String)>,
    /// The head commit this was read at; a standing for a failing check
    /// holds for one head only.
    pub head_sha: Option<String>,
    /// Where the user's decision stands for the failing checks the agent said
    /// are not the change's ([`crate::check_unrelated`]), set by
    /// [`Self::with_unrelated`]: a pending or waived one is not work, a
    /// `FixHere` one is work the agent was told to do.
    pub check_standings: Vec<(String, UnrelatedStanding)>,
    pub open_threads: Vec<OpenThread>,
    pub bots: Vec<BotReport>,
    /// Bots given up on for this head ([`FallbackApplied`]): not in `bots`,
    /// so nothing waits for, asks, or requires them.
    pub fallbacks: Vec<FallbackApplied>,
    /// Bots that do not review drafts, while this pull request is one
    /// ([`DraftSkipped`]): not in `bots`, so nothing waits for, asks, or
    /// requires them until it is ready.
    pub draft_skipped: Vec<DraftSkipped>,
    pub human_review: HumanReview,
    /// Who GitHub still waits on for a review (logins, teams as `org/team`);
    /// empty when nobody was asked.
    pub requested_reviewers: Vec<String>,
    /// People's reviews with text and no verdict, newer than the head commit.
    pub review_comments: Vec<ReviewComment>,
    /// When the pull request was read.
    pub read_at: DateTime<Utc>,
    /// When the pull request's agent last took a turn: reviews before it
    /// have been seen and answered. `None` until set
    /// ([`Self::answered_through`]).
    pub answered_at: Option<DateTime<Utc>>,
    /// Branches the node pushed to this repository that have no pull request
    /// of any state ([`attach_unlinked_branches`]): changes the node made
    /// that nothing reviews, merges, or waits on. Set on one pull request per
    /// repository, so each is named once.
    pub unlinked_branches: Vec<String>,
}

/// Something the babysitter has to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Work {
    /// Review threads (human or bot) still open.
    Threads(usize),
    /// A required or reported check failed: the failing checks the user has
    /// not said to carry on without, by name (empty when GitHub named none).
    FailingChecks(Vec<String>),
    /// The branch is behind its base: merge the base in.
    Behind,
    /// The branch conflicts with its base.
    Conflict,
    /// A bot reviewed the current head and scored it under the threshold,
    /// and the agent has not had a turn since.
    LowScore { bot: String, score: u8, min: u8 },
    /// A bot has not reviewed the current head in `minutes`
    /// (`rerun_after_minutes`) and its latest score, on an earlier commit,
    /// is under the threshold (`low_last_score`): its findings are for the
    /// agent to fix, once (until the bot reviews again). A bot that is only
    /// slow is not work: it is a [`Wait::BotReview`], and tod asks it
    /// ([`Assessment::asks_due`]) and, when it stays silent, the user
    /// ([`Assessment::silent_bots`]).
    BotReviewMissing { bot: String, minutes: u64, low_last_score: Option<(u8, u8)> },
    /// A person asked for changes, nothing has been pushed since, and no
    /// review thread carries the request (those are [`Work::Threads`]).
    ChangesRequested,
    /// People left reviews with text but no verdict since the last push and
    /// the agent has not yet had a turn on them.
    ReviewComments(usize),
    /// Branches the node pushed that have no pull request: open and link one
    /// for each (a prerequisite change the pull request depends on, for one).
    BranchesWithoutPr(Vec<String>),
}

impl Work {
    /// Whether this is feedback on the change itself, which makes a round
    /// toward `max_rounds`. Merging the base in and asking a bot to review a
    /// new head are housekeeping (a bot asked again after a low score is
    /// feedback).
    pub fn is_feedback(&self) -> bool {
        match self {
            Work::Threads(_)
            | Work::FailingChecks(_)
            | Work::LowScore { .. }
            | Work::ChangesRequested
            | Work::ReviewComments(_) => true,
            Work::BranchesWithoutPr(_) => false,
            Work::BotReviewMissing { low_last_score, .. } => low_last_score.is_some(),
            Work::Behind | Work::Conflict => false,
        }
    }

    /// Whether a turn of the agent can change what this asks for. A bot
    /// that has not reviewed, with no findings of its own to fix, can only
    /// be waited for (or pinged, which tod does): a turn on it changes
    /// nothing, so it is never counted toward "two turns changed nothing".
    pub fn agent_can_fix(&self) -> bool {
        !matches!(self, Work::BotReviewMissing { low_last_score: None, .. })
    }
}

/// A review tod is to ask a bot for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAsk {
    pub bot: String,
    /// The comment to post (the settings' `ask`).
    pub text: String,
    /// Asks already made for this head.
    pub asks: u32,
}

/// Something the babysitter can only wait for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wait {
    /// A bot has not reviewed the current head.
    BotReview { bot: String },
    /// tod's own review of the head comes first: a bot is asked only for a
    /// head that review has cleared, and its fallback relies on that review.
    OwnReview { bot: String },
    ChecksRunning,
    /// GitHub has not computed mergeability yet.
    GitHub,
    /// Everything the babysitter can do is done and GitHub still holds the
    /// merge (`mergeable_state` `blocked`) with no approval from a person.
    /// Hours or days; see `crate::wait_cadence`.
    HumanReview,
}

/// What comes next for the pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// Merged already: nothing to do.
    Merged,
    /// Something to fix, answer or merge in.
    Work(Vec<Work>),
    /// Nothing to do until the outside moves.
    Wait(Vec<Wait>),
    /// Everything the babysitter can do is done, and nothing is left to wait
    /// for. Anything still missing is for a person.
    Clear,
}

/// [`Next`], and what the babysitter is stuck on: rounds spent.
impl Assessment {
    /// `snapshot`, read at `now`, against `settings`.
    ///
    /// Without a comparison and with every time readable: a fixture's, which
    /// is why it is for tests; the readers of a real pull request go through
    /// [`assess`].
    #[cfg(test)]
    pub fn of(snapshot: &PrSnapshot, settings: &PrReadinessSettings, now: DateTime<Utc>) -> Self {
        Self::of_with(snapshot, settings, now, &mut |_, _| Ok::<_, String>(false)).expect("a readable fixture")
    }

    /// [`Self::of`], where `same_change(reviewed, head)` says whether the pull
    /// request's own change is the same at the commit a bot last reviewed as at
    /// the head (the head only merges the base in): the bot's review then
    /// counts as current. It is asked only for a review that names a commit
    /// other than the head; its error is the assessment's.
    pub fn of_with<E: From<String>>(
        snapshot: &PrSnapshot,
        settings: &PrReadinessSettings,
        now: DateTime<Utc>,
        same_change: &mut dyn FnMut(&str, &str) -> Result<bool, E>,
    ) -> Result<Self, E> {
        let head_at = snapshot.status.head_committed_at.as_deref().and_then(parse_time);
        let sha = snapshot.status.head_sha.as_deref();
        let mut bots = Vec::new();
        let mut fallbacks = Vec::new();
        let mut draft_skipped = Vec::new();
        let own = &settings.own_review;
        for configured in &settings.bots {
            let Some(bot) = builtin_bot(&configured.name) else { continue };
            // A bot that does not review drafts is no part of a draft's
            // readiness: nothing can make it review before a person marks the
            // pull request ready.
            if snapshot.status.draft && !snapshot.status.merged {
                let detected = configured.reviews_drafts.is_none()
                    && settings.draft_blind.iter().any(|b| b.eq_ignore_ascii_case(&configured.name));
                if configured.reviews_drafts == Some(false) || detected {
                    draft_skipped.push(DraftSkipped { bot: configured.name.clone(), detected });
                    continue;
                }
            }
            {
                let standing = bot_standing(bot, snapshot, sha, head_at, same_change)?;
                let overdue = head_at.is_none_or(|h| {
                    now.signed_duration_since(h)
                        >= chrono::Duration::minutes(configured.rerun_after_minutes as i64)
                });
                let (asks, last_ask_at, first_ask_at) = asks_made(snapshot, bot, configured, head_at).map_err(E::from)?;
                let exhausted = !matches!(standing, BotStanding::Current { .. })
                    && exhausted_since(snapshot, bot, configured, head_at);
                let reviewed_at = snapshot
                    .reviews
                    .iter()
                    .filter(|r| r.author.as_deref().is_some_and(|a| bot.is_author(a)))
                    .map(|r| r.submitted_at.as_str())
                    .chain(
                        snapshot
                            .comments
                            .iter()
                            .filter(|c| c.author.as_deref().is_some_and(|a| bot.is_author(a)))
                            .filter(|c| bot.parse_score(&c.body).is_some())
                            .map(|c| c.updated_at.as_str()),
                    )
                    .filter_map(parse_time)
                    .max();
                let current = matches!(standing, BotStanding::Current { .. });
                let waiting = !current && overdue && !snapshot.status.merged;
                let every = chrono::Duration::minutes(configured.ask_every_minutes as i64);
                let ask_gap_over = last_ask_at.is_none_or(|at| now - at >= every);
                let fallback_usable = configured.fallback.is_some() && own.fallback_usable(sha);
                let own_review_held = own.enabled && own.in_draft && !own.cleared(sha);
                // A bot is given up on by its fallback when it said it will
                // not review, or stayed silent past its patience.
                let fallback_due = fallback_usable
                    && !current
                    && !snapshot.status.merged
                    && (exhausted
                        || fallback_patience_over(configured, asks, last_ask_at, first_ask_at, now));
                if fallback_due && own.cleared(sha) {
                    fallbacks.push(FallbackApplied {
                        bot: configured.name.clone(),
                        head_sha: sha.map(str::to_string),
                        asks,
                        minutes: first_ask_at.or(head_at).map_or(0, |at| (now - at).num_minutes().max(0)),
                        exhausted,
                    });
                    continue;
                }
                let ask_due = waiting
                    && ask_text(configured).is_some()
                    && asks < configured.max_asks
                    && ask_gap_over
                    && own.ask_allowed(sha)
                    && !exhausted
                    && !fallback_due;
                bots.push(BotReport {
                    settings: configured.clone(),
                    bot,
                    standing,
                    reviewed_at,
                    overdue,
                    asks,
                    last_ask_at,
                    ask_due,
                    head_at,
                    first_ask_at,
                    exhausted,
                    fallback_usable,
                    own_review_held,
                });
            }
        }
        Ok(Self {
            merged: snapshot.status.merged,
            draft: snapshot.status.draft,
            mergeable_state: snapshot.status.mergeable_state.clone(),
            mergeable: snapshot.status.mergeable,
            behind_by: snapshot.status.behind_by,
            checks: snapshot.status.checks.clone(),
            failing_checks: snapshot.status.failing_checks.clone(),
            failing_signatures: snapshot.status.failing_signatures.clone(),
            signature_notes: snapshot.status.signature_notes.clone(),
            base_failures: snapshot.status.base_failures.clone(),
            base_notes: snapshot.status.base_notes.clone(),
            infra_failures: snapshot.status.infra_failures.clone(),
            failed_jobs: snapshot.status.failed_jobs.clone(),
            checks_running: snapshot.status.checks_running,
            check_results: snapshot.status.check_results.clone(),
            head_sha: snapshot.status.head_sha.clone(),
            check_standings: Vec::new(),
            open_threads: snapshot.threads.iter().filter(|t| wants_answer(t)).map(open_thread).collect(),
            bots,
            fallbacks,
            draft_skipped,
            human_review: human_review(snapshot, head_at),
            requested_reviewers: snapshot.status.reviewers.clone(),
            review_comments: review_comments(
                snapshot,
                head_at,
                &settings.bots.iter().filter_map(|b| builtin_bot(&b.name)).collect::<Vec<_>>(),
                &settings
                    .bots
                    .iter()
                    .filter_map(ask_text)
                    .map(|a| a.to_ascii_lowercase())
                    .filter(|a| !a.is_empty())
                    .chain(settings.waived_asks.iter().cloned())
                    .collect::<Vec<_>>(),
            ),
            read_at: now,
            answered_at: None,
            unlinked_branches: Vec::new(),
        })
    }

    /// Reviews up to `at` (the pull request's agent last took a turn then)
    /// have been answered.
    pub fn answered_through(mut self, at: Option<DateTime<Utc>>) -> Self {
        self.answered_at = at;
        self
    }

    /// This assessment with the node's standings for `pr`'s failing checks
    /// ([`crate::check_unrelated`]): the ones in `list` for that pull request
    /// and still failing: one given for this head, or a carry-on or pending
    /// question about the same failure (same signature) on an earlier head.
    /// A new head that fails the check differently is work again.
    pub fn with_unrelated(mut self, pr: &str, list: &[UnrelatedCheck]) -> Self {
        let head = self.head_sha.clone().unwrap_or_default();
        self.check_standings = self
            .failing_checks
            .iter()
            .filter_map(|c| {
                let sig = self
                    .failing_signatures
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case(c))
                    .map(|(_, s)| s.as_str())
                    .unwrap_or_default();
                tod_store::settings::unrelated_standing(list, pr, c, &head, sig).map(|s| (c.clone(), s))
            })
            .collect();
        self
    }

    /// What the user decided for failing check `check`, when the agent said
    /// it is not the change's and it still fails.
    pub fn check_standing(&self, check: &str) -> Option<UnrelatedStanding> {
        self.check_standings.iter().find(|(c, _)| c.eq_ignore_ascii_case(check)).map(|(_, s)| *s)
    }

    /// The failing checks that are agent work: those the agent has not said
    /// are not the change's (pending the user's answer, or carried on
    /// without).
    ///
    /// A check whose failure is also on the base branch is excused from the
    /// start (the user's answer decides the rest): sending the agent to fix
    /// what main already fails is the loop that ended in `pr_stuck`. Only the
    /// user's "fix it in this pull request" makes it work again.
    pub fn checks_to_fix(&self) -> Vec<String> {
        self.failing_checks
            .iter()
            .filter(|c| match self.check_standing(c) {
                Some(UnrelatedStanding::Pending | UnrelatedStanding::Waived) => false,
                Some(UnrelatedStanding::FixHere) => true,
                None => self.base_failure(c).is_none(),
            })
            .cloned()
            .collect()
    }

    /// The proof that failing check `check` is also failing on the base
    /// branch, when there is one.
    pub fn base_failure(&self, check: &str) -> Option<&tod_store::github::BaseFailure> {
        self.base_failures.iter().find(|b| b.check.eq_ignore_ascii_case(check))
    }

    /// The checks the user said to fix in this pull request.
    pub fn checks_to_fix_here(&self) -> Vec<String> {
        self.failing_checks
            .iter()
            .filter(|c| self.check_standing(c) == Some(UnrelatedStanding::FixHere))
            .cloned()
            .collect()
    }

    /// Checks fail, and every one of them is excused: the agent has no
    /// check work, whatever is still running or left to the user.
    fn only_excused_checks_fail(&self) -> bool {
        self.checks.as_deref() == Some("failure") && !self.failing_checks.is_empty() && self.checks_to_fix().is_empty()
    }

    /// Reviews with text the agent has not yet had a turn on.
    pub fn unanswered_review_comments(&self) -> Vec<&ReviewComment> {
        self.review_comments.iter().filter(|r| self.answered_at.is_none_or(|a| r.at > a)).collect()
    }

    /// The branch is behind its base.
    pub fn behind(&self) -> bool {
        self.behind_by.is_some_and(|n| n > 0)
    }

    /// The branch conflicts with its base.
    ///
    /// `mergeable_state` says `dirty`, except on a draft, where GitHub
    /// reports `draft` whatever the branch's state is; `mergeable == false`
    /// (which only ever means a conflict) is read too. `mergeable` null
    /// (still being computed) is neither: it is not a conflict, and
    /// `waits` holds the run on it.
    pub fn conflicted(&self) -> bool {
        self.mergeable_state.as_deref() == Some("dirty") || self.mergeable == Some(false)
    }

    /// Everything to do now, in the order to do it: bring the branch up to
    /// date first (a merge changes what review comments point at), then
    /// answer feedback and fix checks.
    pub fn work(&self) -> Vec<Work> {
        if self.merged {
            return Vec::new();
        }
        let mut work = Vec::new();
        if !self.unlinked_branches.is_empty() {
            work.push(Work::BranchesWithoutPr(self.unlinked_branches.clone()));
        }
        if self.conflicted() {
            work.push(Work::Conflict);
        }
        if self.behind() {
            work.push(Work::Behind);
        }
        if !self.open_threads.is_empty() {
            work.push(Work::Threads(self.open_threads.len()));
        }
        if self.checks.as_deref() == Some("failure") && !self.only_excused_checks_fail() {
            work.push(Work::FailingChecks(self.checks_to_fix()));
        }
        if self.human_review == (HumanReview::ChangesRequested { unaddressed: true }) && self.open_threads.is_empty() {
            work.push(Work::ChangesRequested);
        }
        let unanswered = self.unanswered_review_comments().len();
        if unanswered > 0 {
            work.push(Work::ReviewComments(unanswered));
        }
        // A bot's review is work once: a turn that answered it without a
        // push leaves its score where it was, and the gate says so.
        for report in &self.bots {
            match report.standing {
                BotStanding::Current { score } if score < report.settings.min_score => {
                    if self.answered_at.is_none_or(|a| report.reviewed_at.is_none_or(|r| r > a)) {
                        work.push(Work::LowScore {
                            bot: report.settings.name.clone(),
                            score,
                            min: report.settings.min_score,
                        });
                    }
                }
                BotStanding::Current { .. } => {}
                BotStanding::Stale { last_score } => {
                    // Its last score, on an earlier commit, is under the
                    // threshold: those findings are the agent's to fix, once
                    // (a turn since the review has seen them). A bot that is
                    // only slow is a wait, never work.
                    let minutes = report.settings.rerun_after_minutes;
                    if let Some(score) = last_score.filter(|s| *s < report.settings.min_score)
                        && report.overdue
                        && self.answered_at.is_none_or(|a| report.reviewed_at.is_none_or(|r| r > a))
                    {
                        work.push(Work::BotReviewMissing {
                            bot: report.settings.name.clone(),
                            minutes,
                            low_last_score: Some((score, report.settings.min_score)),
                        });
                    }
                }
                BotStanding::Missing => {}
            }
        }
        work
    }

    /// The reviews tod should ask for now: for each bot with an `ask` text
    /// that is overdue and under its limits (one ask per head, none sooner
    /// than `ask_every_minutes` after the last, at most `max_asks`).
    pub fn asks_due(&self) -> Vec<BotAsk> {
        if self.merged {
            return Vec::new();
        }
        self.bots
            .iter()
            .filter(|r| r.ask_due)
            .filter_map(|r| Some(BotAsk { bot: r.settings.name.clone(), text: ask_text(&r.settings)?, asks: r.asks }))
            .collect()
    }

    /// The bots that stayed silent past the limits: asked as often as
    /// allowed (`max_asks`, the last at least `ask_every_minutes` ago) and
    /// still no review of the head. With no `ask` text tod cannot ask, so the
    /// same patience is measured from the later of the head commit and the
    /// agent's last turn (which pushed it): `rerun_after_minutes` plus
    /// `max_asks` intervals. The user decides whether to go on without it.
    pub fn silent_bots(&self) -> Vec<&BotReport> {
        if self.merged {
            return Vec::new();
        }
        self.bots.iter().filter(|r| self.is_silent(r)).collect()
    }

    fn is_silent(&self, r: &BotReport) -> bool {
        if matches!(r.standing, BotStanding::Current { .. }) {
            return false;
        }
        // A bot with a usable fallback never asks the user: it is waited for
        // and then given up on, or its wait goes on for tod's own review.
        if r.fallback_usable {
            return false;
        }
        // It said it will not come: nothing is gained by waiting.
        if r.exhausted {
            return true;
        }
        if !r.overdue {
            return false;
        }
        let every = chrono::Duration::minutes(r.settings.ask_every_minutes as i64);
        // Every bot here is a built-in (`of_with` skips the rest), so it
        // always has an ask text.
        r.asks >= r.settings.max_asks && r.last_ask_at.is_none_or(|at| self.read_at - at >= every)
    }

    /// Why the bots' patience cannot be measured: GitHub gave no (readable)
    /// time for the head commit while a bot has yet to review it. Without it
    /// a silent bot could never be told from a slow one, so the caller must
    /// report this (an error, never a quiet wait).
    pub fn head_time_missing(&self) -> Option<String> {
        if self.merged {
            return None;
        }
        let waiting: Vec<&str> = self
            .bots
            .iter()
            .filter(|r| r.head_at.is_none() && !matches!(r.standing, BotStanding::Current { .. }))
            .map(|r| r.settings.name.as_str())
            .collect();
        (!waiting.is_empty()).then(|| {
            format!(
                "{}, so how long {} has had to review it cannot be measured",
                tod_store::github::HEAD_TIME_MISSING,
                waiting.join(", ")
            )
        })
    }

    /// What is being waited for.
    pub fn waits(&self) -> Vec<Wait> {
        if self.merged {
            return Vec::new();
        }
        let mut waits = Vec::new();
        for report in &self.bots {
            if !matches!(report.standing, BotStanding::Current { .. }) {
                waits.push(if report.own_review_held {
                    Wait::OwnReview { bot: report.settings.name.clone() }
                } else {
                    Wait::BotReview { bot: report.settings.name.clone() }
                });
            }
        }
        // `failure` hides a check still running: with only excused ones
        // failing, that one is still waited for.
        if self.checks.as_deref() == Some("pending") || (self.only_excused_checks_fail() && self.checks_running) {
            waits.push(Wait::ChecksRunning);
        }
        if self.mergeable_state.is_none() {
            waits.push(Wait::GitHub);
        }
        // Only when nothing quicker is outstanding: a running check or a
        // bot's review is what the babysitter polls for first.
        if waits.is_empty()
            && self.mergeable_state.as_deref() == Some("blocked")
            && self.human_review != HumanReview::Approved
        {
            waits.push(Wait::HumanReview);
        }
        waits
    }

    /// The code review has passed clean: nothing left for the babysitter to
    /// do (threads resolved, checks green, up to date, bot scores met) and
    /// nothing to wait for but a person. This is what lets the pull request
    /// be opened and sent to a reviewer.
    pub fn review_clean(&self) -> bool {
        !self.merged && self.work().is_empty() && self.waits().iter().all(|w| matches!(w, Wait::HumanReview))
    }

    pub fn next(&self) -> Next {
        if self.merged {
            return Next::Merged;
        }
        let work = self.work();
        if !work.is_empty() {
            return Next::Work(work);
        }
        let waits = self.waits();
        if !waits.is_empty() {
            return Next::Wait(waits);
        }
        Next::Clear
    }

    /// A thread the user must take over: answered `rounds` times and still open.
    pub fn stuck_thread(&self, max_thread_rounds: u32) -> Option<&OpenThread> {
        self.open_threads.iter().find(|t| t.rounds >= max_thread_rounds)
    }
}

/// Whether `login` is a person: not a GitHub app, and not a review bot we
/// know.
fn is_person(login: &str) -> bool {
    !login.ends_with("[bot]") && !GREPTILE.is_author(login)
}

/// The people's review of the snapshot's pull request.
fn human_review(snapshot: &PrSnapshot, head_at: Option<DateTime<Utc>>) -> HumanReview {
    use std::collections::HashMap;
    // Each reviewer's latest decisive review.
    let mut latest: HashMap<&str, (DateTime<Utc>, &str)> = HashMap::new();
    for review in &snapshot.reviews {
        let Some(author) = review.author.as_deref().filter(|a| is_person(a)) else {
            continue;
        };
        let state = review.state.as_str();
        if !matches!(state, "APPROVED" | "CHANGES_REQUESTED" | "DISMISSED") {
            continue;
        }
        let Some(at) = parse_time(&review.submitted_at) else {
            continue;
        };
        if latest.get(author).is_none_or(|(prev, _)| at >= *prev) {
            latest.insert(author, (at, state));
        }
    }
    let requested = latest.values().filter(|(_, s)| *s == "CHANGES_REQUESTED").map(|(at, _)| *at).max();
    if let Some(at) = requested {
        return HumanReview::ChangesRequested { unaddressed: head_at.is_some_and(|h| at > h) };
    }
    if latest.values().any(|(_, s)| *s == "APPROVED") {
        HumanReview::Approved
    } else {
        HumanReview::Pending
    }
}

/// The reviews people left with text and no verdict since the head commit.
/// A bot's report (a score, a summary) is read through its own standing, and
/// a review that approves or asks for changes through [`human_review`].
///
/// `asks` are the settings' comments that ask a bot for a review (lowercase):
/// a comment holding one is tod's own ask, posted as the user after the
/// agent's turn, and is not feedback.
fn review_comments(
    snapshot: &PrSnapshot,
    head_at: Option<DateTime<Utc>>,
    bots: &[&ReviewBot],
    asks: &[String],
) -> Vec<ReviewComment> {
    let mut found: Vec<ReviewComment> = snapshot
        .reviews
        .iter()
        .filter(|r| r.state == "COMMENTED" && !r.body.trim().is_empty())
        .filter_map(|r| {
            let author = r.author.as_deref().filter(|a| is_person(a))?;
            let at = parse_time(&r.submitted_at)?;
            head_at.is_none_or(|h| at > h).then(|| ReviewComment {
                kind: "review",
                author: author.to_string(),
                at,
                body: r.body.trim().to_string(),
            })
        })
        .collect();
    // Top-level comments from people: the same feedback, said outside a
    // review. A bot's comment is not. The pull request's agent posts as the user too, so its
    // comments are told apart by time, not author: they come before the end
    // of its turn, which answers them ([`Assessment::answered_through`]).
    for c in &snapshot.comments {
        let body = c.body.trim();
        // A configured bot's findings it could not post inline (their lines
        // are outside the diff) are feedback whatever its score says: no
        // review thread carries them. The bot edits the comment in place, so
        // the edit time is when it last said something.
        if let Some(bot) = bots.iter().find(|b| c.author.as_deref().is_some_and(|a| b.is_author(a)))
            && bot.outside_diff_marker.is_some_and(|marker| body.contains(marker))
        {
            let at = parse_time(&c.updated_at).or_else(|| parse_time(&c.created_at));
            if let Some(at) = at
                && head_at.is_none_or(|h| at > h)
            {
                found.push(ReviewComment {
                    kind: "list of findings it could not post inline",
                    author: c.author.clone().unwrap_or_default(),
                    at,
                    body: body.to_string(),
                });
            }
            continue;
        }
        let Some(author) = c.author.as_deref().filter(|a| is_person(a)) else { continue };
        let Some(at) = parse_time(&c.created_at) else { continue };
        let lower = body.to_ascii_lowercase();
        if asks.iter().any(|ask| lower.contains(ask)) {
            continue;
        }
        if body.is_empty() || !head_at.is_none_or(|h| at > h) {
            continue;
        }
        found.push(ReviewComment { kind: "comment", author: author.to_string(), at, body: body.to_string() });
    }
    found.sort_by_key(|r| r.at);
    found
}

/// An unresolved thread whose code has not since changed.
fn wants_answer(thread: &ReviewThread) -> bool {
    !thread.resolved && !thread.outdated
}

/// About how many rounds have been spent on `thread`: one per exchange, a
/// comment and the reply to it. Only a rough count, to stop a thread that
/// never settles; our replies are not marked, so it cannot tell whose is whose.
pub fn rounds(thread: &ReviewThread) -> u32 {
    (thread.comments.len() / 2) as u32
}

fn open_thread(thread: &ReviewThread) -> OpenThread {
    OpenThread {
        id: thread.id.clone(),
        path: thread.path.clone(),
        line: thread.line,
        rounds: rounds(thread),
        reviewer: thread.comments.first().and_then(|c| c.author.clone()),
    }
}

fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text).ok().map(|t| t.with_timezone(&Utc))
}

/// [`parse_time`] where a time that cannot be read is an error naming what it
/// was, never a value quietly left out.
fn parse_time_strict(text: &str, what: &str) -> Result<DateTime<Utc>, String> {
    parse_time(text).ok_or_else(|| format!("{what} is not a time GitHub gave ({text:?})"))
}

/// A bot's standing: the newest of its comments that says a score. It is
/// for the current head when it names the head's SHA, or was written or
/// edited after the head was committed (bots edit their summary in place).
fn bot_standing<E>(
    bot: &ReviewBot,
    snapshot: &PrSnapshot,
    sha: Option<&str>,
    head_at: Option<DateTime<Utc>>,
    same_change: &mut dyn FnMut(&str, &str) -> Result<bool, E>,
) -> Result<BotStanding, E> {
    // Where a bot keeps its summary varies: a comment of its own, or its own
    // section of the pull request's description, edited in place (Greptile).
    // A description carries no edit time of its own, so it counts only when
    // it names the commit.
    let from_comments = snapshot
        .comments
        .iter()
        .filter(|c| c.author.as_deref().is_some_and(|a| bot.is_author(a)))
        .filter_map(|c| bot.parse_score(&c.body).map(|score| (c.body.as_str(), c.updated_at.as_str(), score)));
    let from_description = snapshot.status.body.as_deref().into_iter().filter_map(|body| {
        let section = body.find("<!-- greptile_comment -->").map_or(body, |at| &body[at..]);
        bot.parse_score(section).map(|score| (section, "", score))
    });
    let mut candidates: Vec<_> = from_comments.chain(from_description).collect();
    candidates.sort_by_key(|(_, updated, _)| parse_time(updated));
    let standing = |(text, updated_at, score): &(&str, &str, u8)| {
        let names_head = sha.is_some_and(|sha| sha.len() >= 7 && text.contains(&sha[..7]));
        let names_other = !names_head && mentions_commit(text);
        let after_head = match (parse_time(updated_at), head_at) {
            (Some(updated), Some(head)) => updated >= head,
            _ => false,
        };
        if names_head || (after_head && !names_other) {
            BotStanding::Current { score: *score }
        } else {
            BotStanding::Stale { last_score: Some(*score) }
        }
    };
    // A summary for the current head wins over an older one kept elsewhere.
    if let Some(current) =
        candidates.iter().rev().map(standing).find(|s| matches!(s, BotStanding::Current { .. }))
    {
        return Ok(current);
    }
    let Some(last) = candidates.last() else { return Ok(BotStanding::Missing) };
    let stale = standing(last);
    // A head that only merges the base in is the commit the bot reviewed,
    // as far as the review goes: Greptile does not review it again.
    if let (BotStanding::Stale { last_score: Some(score) }, Some(head)) = (&stale, sha) {
        if let Some(reviewed) = reviewed_commit(last.0) {
            if !head.starts_with(reviewed) && !reviewed.starts_with(head) && same_change(reviewed, head)? {
                return Ok(BotStanding::Current { score: *score });
            }
        }
    }
    Ok(stale)
}

/// The commit a summary says it last reviewed: the hex after `Last reviewed
/// commit` (a `/commit/<sha>` link, else a bare SHA), at least 7 digits.
fn reviewed_commit(text: &str) -> Option<&str> {
    let lower = text.to_ascii_lowercase();
    let at = lower.find("last reviewed commit")?;
    let rest = &text[at..];
    let rest = rest.lines().next().unwrap_or(rest);
    let hex = |s: &str| -> bool { s.len() >= 7 && s.len() <= 40 && s.bytes().all(|b| b.is_ascii_hexdigit()) };
    let token = |start: usize| -> &str {
        let tail = &rest[start..];
        let end = tail.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(tail.len());
        &tail[..end]
    };
    if let Some(link) = rest.find("/commit/") {
        let t = token(link + "/commit/".len());
        if hex(t) {
            return Some(t);
        }
    }
    let after = &rest["last reviewed commit".len()..];
    after
        .split(|c: char| !c.is_ascii_hexdigit())
        .find(|t| hex(t))
}

/// The comment says which commit it last reviewed (`Last reviewed commit:`).
fn mentions_commit(body: &str) -> bool {
    body.to_ascii_lowercase().contains("last reviewed commit")
}

/// Snapshots read in the last few seconds, by [`pr_label`]-style key.
type SnapshotCache = std::collections::HashMap<String, (std::time::Instant, PrSnapshot)>;
static SNAPSHOTS: std::sync::Mutex<Option<SnapshotCache>> = std::sync::Mutex::new(None);
/// How long a snapshot is reused.
const SNAPSHOT_TTL: std::time::Duration = std::time::Duration::from_secs(5);

fn snapshot_key(pr: &tod_store::github::NodePr) -> String {
    format!("{}/{}#{}", pr.owner, pr.repo, pr.pr_number)
}

/// [`Github::get_pr_snapshot`], reused for a few seconds: the gate answers
/// four criteria in a row from the same pull request, and each read is
/// several requests. Whoever writes to the pull request (posts a review)
/// calls [`forget_snapshot`], so the next read sees what it wrote.
pub fn cached_snapshot(
    github: &tod_store::github::Github,
    pr: &tod_store::github::NodePr,
) -> Result<PrSnapshot, tod_store::github::GithubError> {
    cached_snapshot_with(pr, || github.get_pr_snapshot(&pr.owner, &pr.repo, pr.pr_number))
}

/// [`cached_snapshot`] over any read: `fetch` runs unless a snapshot of `pr`
/// read in the last few seconds is kept.
pub fn cached_snapshot_with<E>(
    pr: &tod_store::github::NodePr,
    fetch: impl FnOnce() -> Result<PrSnapshot, E>,
) -> Result<PrSnapshot, E> {
    let key = snapshot_key(pr);
    if let Ok(cache) = SNAPSHOTS.lock()
        && let Some((at, snapshot)) = cache.as_ref().and_then(|c| c.get(&key))
        && at.elapsed() < SNAPSHOT_TTL
    {
        return Ok(snapshot.clone());
    }
    let snapshot = fetch()?;
    if let Ok(mut cache) = SNAPSHOTS.lock() {
        cache.get_or_insert_with(Default::default).insert(key, (std::time::Instant::now(), snapshot.clone()));
    }
    Ok(snapshot)
}

/// Drops the snapshot of `pr` [`cached_snapshot`] keeps: something was just
/// written to it, and the next read has to show it.
pub fn forget_snapshot(pr: &tod_store::github::NodePr) {
    if let Ok(mut cache) = SNAPSHOTS.lock()
        && let Some(cache) = cache.as_mut()
    {
        cache.remove(&snapshot_key(pr));
    }
}

/// The babysitter's opening message for a turn: what to do about this pull
/// request now. Live data the agent is told, not asked to fetch.
pub fn render_work(url: &str, assessment: &Assessment) -> String {
    let mut out = format!("{url} needs work:\n");
    for work in assessment.work() {
        out.push_str(&match work {
            Work::Conflict => "- it conflicts with its base branch: merge the base in and resolve\n".to_string(),
            // Merged in by the conflict's own resolution; a branch only
            // behind is tod's to update (`Autopilot::update_branches`).
            Work::Behind if assessment.conflicted() => String::new(),
            Work::Behind => "- it is behind its base branch: tod merges the base in on GitHub; pull the branch before you start\n".to_string(),
            Work::BranchesWithoutPr(branches) => branches_without_pr_line(&branches),
            Work::Threads(n) => format!("- {n} review thread(s) are open: `tod-cli pr threads`\n"),
            Work::FailingChecks(names) => failing_checks_line(assessment, &names),
            Work::ChangesRequested => "- a reviewer asked for changes in a review: read it with `tod-cli pr status`\n".to_string(),
            Work::ReviewComments(_) => {
                let mut text = String::new();
                for review in assessment.unanswered_review_comments() {
                    let body: String = review.body.chars().take(6000).collect();
                    text.push_str(&format!(
                        "- {} left a {} on the pull request ({}); treat what it asks as feedback: fix what this change introduced and push, and say why on the pull request for anything you reject. Earlier reviews and comments were already handled in earlier turns; only this one is new:\n\n{}\n\n",
                        review.author, review.kind, review.at.format("%Y-%m-%d %H:%M UTC"), body
                    ));
                }
                text
            }
            Work::LowScore { bot, score, min } => format!(
                "- {bot} scored it {score}/5, under the {min}/5 needed: read its summary comment and fix what it found that this change introduced\n"
            ),
            Work::BotReviewMissing { bot, minutes, low_last_score } => match low_last_score {
                Some((score, min)) => format!(
                    "- {bot} has not reviewed the current head in {minutes} minutes, and its last score, {score}/5 on an earlier commit, is under the {min}/5 needed: fix what it found that this change introduced if you have not (tod asks it for the new review, so do not)\n"
                ),
                None => format!("- {bot} has not reviewed the current head in {minutes} minutes: nothing for you to do, tod waits for it\n"),
            },
        });
    }
    out
}

/// What the agent is told about branches it pushed that have no pull request.
pub fn branches_without_pr_line(branches: &[String]) -> String {
    format!(
        "- you pushed {} with no pull request: {}. Open each as a draft pull request and link it to this node (`tod-cli pr open`); \
         a change this pull request depends on has to be reviewed and merged too, and tod waits for it only once it is a linked pull request. \
         If a branch is not meant to ship, delete it from the remote instead.\n",
        if branches.len() == 1 { "a branch" } else { "branches" },
        branches.join(", "),
    )
}

/// What the agent is told about the failing checks `names`: read the log
/// (`tod-cli pr checks` names each), fix what this change caused, and say so
/// when it did not (`tod-cli pr checks unrelated`) instead of fixing
/// unrelated breakage here. A check the user said to fix in this pull request
/// is to be fixed.
fn failing_checks_line(assessment: &Assessment, names: &[String]) -> String {
    let (here, rest): (Vec<&String>, Vec<&String>) =
        names.iter().partition(|n| assessment.check_standing(n) == Some(UnrelatedStanding::FixHere));
    let mut out = String::new();
    if names.is_empty() {
        out.push_str("- a check is failing (GitHub named none): `tod-cli pr checks`, read its log\n");
    }
    if !rest.is_empty() {
        out.push_str(&format!(
            "- {} failing: {}. `tod-cli pr checks` lists them; read each one's log. Fix what this change caused. \
             If a failure is in code or configuration this change does not touch, or the same check fails on the base branch or on other branches, it is not this change's: \
             do not fix it here (unless the fix is trivial and clearly within this change's scope), and record it with \
             `tod-cli pr checks unrelated <check> --reason <evidence>`, naming the file or log line and where else it fails. That asks the user once and takes the check off your list meanwhile.\n",
            if rest.len() == 1 { "a check is" } else { "checks are" },
            rest.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", "),
        ));
    }
    for (check, why) in &assessment.signature_notes {
        if names.iter().any(|n| n == check) {
            out.push_str(&format!(
                "- note on \"{check}\": tod could not tell how it fails, so the user's answer about it cannot carry across pushes: {why}\n"
            ));
        }
    }
    for (check, why) in &assessment.base_notes {
        if names.iter().any(|n| n == check) {
            out.push_str(&format!("- note on \"{check}\": {why}\n"));
        }
    }
    if !here.is_empty() {
        out.push_str(&format!(
            "- the user decided {} to be fixed in this pull request: fix {}, whoever caused it (do not say again that {} not this change's)\n",
            here.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", "),
            if here.len() == 1 { "it" } else { "them" },
            if here.len() == 1 { "it is" } else { "they are" },
        ));
    }
    out
}

/// What is left to do on `live`, in words, one entry per pull request with
/// work: `owner/repo#n: failing check "x"; 2 open review threads`. For the
/// stop that says the agent is not getting it through.
pub fn outstanding(live: &[LivePr]) -> String {
    let mut entries = Vec::new();
    for p in live {
        let mut parts: Vec<String> = Vec::new();
        for work in p.assessment.work() {
            parts.push(match work {
                Work::FailingChecks(names) if names.is_empty() => "a failing check (GitHub named none)".to_string(),
                Work::FailingChecks(names) => format!(
                    "failing check{} {}",
                    if names.len() == 1 { "" } else { "s" },
                    names.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ")
                ),
                Work::Threads(n) => format!("{n} open review thread{}", if n == 1 { "" } else { "s" }),
                Work::Behind => "behind its base".to_string(),
                Work::Conflict => "conflicts with its base".to_string(),
                Work::LowScore { bot, score, min } => format!("{bot} scored it {score}/5 (needs {min}/5)"),
                Work::BotReviewMissing { bot, .. } => format!("no {bot} review of the current head"),
                Work::ChangesRequested => "a reviewer asked for changes".to_string(),
                Work::ReviewComments(n) => format!("{n} review{} with comments to answer", if n == 1 { "" } else { "s" }),
                Work::BranchesWithoutPr(b) => format!("pushed without a pull request: {}", b.join(", ")),
            });
        }
        if !parts.is_empty() {
            entries.push(format!("{} ({}): {}", pr_label(&p.pr), p.pr.url, parts.join("; ")));
        }
    }
    entries.join(" | ")
}

/// The guidance that goes with [`outstanding`] when a failing check is part
/// of it: what the user can decide.
pub fn stuck_advice(live: &[LivePr]) -> &'static str {
    if live.iter().any(|p| p.assessment.work().iter().any(|w| matches!(w, Work::FailingChecks(_)))) {
        "Open the failing check's log. If this change did not cause it, tell the agent so (it records that with \
         `tod-cli pr checks unrelated`, which asks you once) or re-run the check; if it did, tell the agent what to change"
    } else {
        "Look at the pull request and say what the agent should do"
    }
}

/// The comments on the pull request since the head commit that ask `bot`
/// for a review (they mention its handle, [`ask_markers`], whatever else they
/// say), from anyone but the bot, and when the latest and the earliest were
/// posted. Asks on an earlier head do not count: a new head restarts the
/// bot's work and has its own budget of asks, so "silent" is judged on this
/// head's asks alone. A comment time that cannot be read is an error.
fn asks_made(
    snapshot: &PrSnapshot,
    bot: &ReviewBot,
    configured: &PrReviewBotSettings,
    head_at: Option<DateTime<Utc>>,
) -> Result<(u32, Option<DateTime<Utc>>, Option<DateTime<Utc>>), String> {
    // Every bot here is a built-in (`of_with` skips the rest): it has an ask.
    let markers = ask_markers(configured);
    assert!(!markers.is_empty(), "a built-in bot has an ask text");
    let mut times: Vec<DateTime<Utc>> = Vec::new();
    for c in snapshot
        .comments
        .iter()
        .filter(|c| !c.author.as_deref().is_some_and(|a| bot.is_author(a)))
        .filter(|c| is_ask(&c.body, &markers))
    {
        let at = parse_time_strict(&c.created_at, "a comment's created_at")?;
        if head_at.is_none_or(|h| at >= h) {
            times.push(at);
        }
    }
    Ok((times.len() as u32, times.iter().copied().max(), times.iter().copied().min()))
}

/// Whether the bot's latest comment or review, written since the head
/// commit, matches its `exhausted_pattern`. Its latest word counts: a review
/// that came after a credit notice means credits are back.
fn exhausted_since(
    snapshot: &PrSnapshot,
    bot: &ReviewBot,
    configured: &PrReviewBotSettings,
    head_at: Option<DateTime<Utc>>,
) -> bool {
    if configured.exhausted_pattern.is_none() {
        return false;
    }
    let comments = snapshot
        .comments
        .iter()
        .filter(|c| c.author.as_deref().is_some_and(|a| bot.is_author(a)))
        .filter_map(|c| {
            let at = parse_time(&c.updated_at).or_else(|| parse_time(&c.created_at))?;
            Some((at, c.body.as_str()))
        });
    let reviews = snapshot
        .reviews
        .iter()
        .filter(|r| r.author.as_deref().is_some_and(|a| bot.is_author(a)))
        .filter_map(|r| Some((parse_time(&r.submitted_at)?, r.body.as_str())));
    comments
        .chain(reviews)
        .filter(|(at, body)| !body.trim().is_empty() && head_at.is_none_or(|h| *at >= h))
        .max_by_key(|(at, _)| *at)
        .is_some_and(|(_, body)| configured.is_exhausted(body))
}

/// Whether a bot with a `fallback` has stayed silent long enough to be given
/// up on: `silent_after_minutes` after tod's first ask, else when the user
/// would otherwise be asked (`max_asks` asks, the last `ask_every_minutes` ago).
fn fallback_patience_over(
    configured: &PrReviewBotSettings,
    asks: u32,
    last_ask_at: Option<DateTime<Utc>>,
    first_ask_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    let every = chrono::Duration::minutes(configured.ask_every_minutes as i64);
    if let Some(minutes) = configured.silent_after_minutes {
        return first_ask_at.is_some_and(|at| now - at >= chrono::Duration::minutes(minutes as i64));
    }
    // Every bot here is a built-in (`of_with` skips the rest), so it has an ask.
    asks >= configured.max_asks && last_ask_at.is_none_or(|at| now - at >= every)
}

/// Reads a real pull request, for checking the GitHub side by hand:
/// `TOD_TEST_GITHUB_TOKEN=$(gh auth token) TOD_TEST_PR=owner/repo#N cargo test
/// -p tod-core live_pr -- --nocapture`. Skipped when either is unset.
#[cfg(test)]
mod live {
    use super::*;
    use tod_store::github::{Github, GithubAuth};

    #[test]
    fn live_pr_is_assessed() {
        let (Ok(token), Ok(pr)) = (
            std::env::var("TOD_TEST_GITHUB_TOKEN"),
            std::env::var("TOD_TEST_PR"),
        ) else {
            return;
        };
        let (repo, number) = pr.split_once('#').expect("owner/repo#N");
        let (owner, repo) = repo.split_once('/').expect("owner/repo#N");
        let gh = Github::new(GithubAuth::Token(token));
        let snap = gh.get_pr_snapshot(owner, repo, number.parse().unwrap()).unwrap();
        println!("status: {:?}", snap.status);
        for t in &snap.threads {
            println!("thread {} resolved={} {:?}:{:?}", t.id, t.resolved, t.path, t.line);
        }
        for c in &snap.comments {
            println!("comment {} by {:?}: {}", c.id, c.author, c.body.lines().next().unwrap_or(""));
        }
        // `TOD_TEST_ANSWER_THREAD=<id>` also replies to that thread and resolves it.
        if let Ok(id) = std::env::var("TOD_TEST_ANSWER_THREAD") {
            gh.reply_to_thread(&id, "live test reply").unwrap();
            gh.resolve_thread(&id).unwrap();
            let after = gh.list_review_threads(owner, repo, number.parse().unwrap()).unwrap();
            let t = after.iter().find(|t| t.id == id).unwrap();
            println!("answered: resolved={} rounds={}", t.resolved, rounds(t));
            assert!(t.resolved);
            assert_eq!(rounds(t), 1);
        }
        let settings = PrReadinessSettings {
            bots: vec![PrReviewBotSettings::new("greptile", 4, 10)],
            ..Default::default()
        };
        let mut a = Assessment::of(&snap, &settings, Utc::now());
        // `TOD_TEST_ANSWERED_AT=<RFC 3339>`: when the PR agent last took a turn.
        if let Ok(at) = std::env::var("TOD_TEST_ANSWERED_AT") {
            a = a.answered_through(parse_time(&at));
        }
        println!("review clean: {} (work {:?}, waits {:?})", a.review_clean(), a.work(), a.waits());
        println!("bots: {:#?}
open threads: {}
next: {:?}", a.bots, a.open_threads.len(), a.next());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::github::{IssueComment, PrStatus, ThreadComment};

    const NOW: &str = "2026-01-01T12:00:00Z";

    fn now() -> DateTime<Utc> {
        parse_time(NOW).unwrap()
    }

    fn status(state: &str, checks: &str) -> PrStatus {
        PrStatus {
            mergeable: Some(true),
            mergeable_state: Some(state.into()),
            behind_by: Some(if state == "behind" { 3 } else { 0 }),
            merged: false,
            checks: Some(checks.into()),
            head_sha: Some("abcdef1234567".into()),
            head_committed_at: Some("2026-01-01T10:00:00Z".into()),
            draft: false,
            open: true,
            reviewers: Vec::new(),
            base_ref: Some("main".into()),
            body: None,
            ..Default::default()
        }
    }

    /// What Greptile really writes: its summary lives in the pull request's
    /// description, as HTML, and names the commit it reviewed by link.
    const DESCRIPTION: &str = "Test PR.

<!-- greptile_comment -->

<!-- greptile_summary -->

<h2><a href=\"https://app.greptile.com/api/retrigger?id=1\"><picture><img alt=\"Retrigger\" align=\"right\"></picture></a>Confidence Score: 2/5</h2>

Not safe.

<sub>Reviews (1) · Last reviewed commit: [\"Add\"](https://github.com/o/r/commit/abcdef1234567)</sub>

<!-- /greptile_comment -->";

    fn snapshot_with_description(body: &str) -> PrSnapshot {
        let mut snap = PrSnapshot { status: status("blocked", "success"), threads: vec![], comments: vec![], reviews: vec![] };
        snap.status.body = Some(body.into());
        snap
    }

    fn greptile_settings() -> tod_store::PrReadinessSettings {
        tod_store::PrReadinessSettings {
            bots: vec![PrReviewBotSettings::new("greptile", 4, 10)],
            ..Default::default()
        }
    }

    #[test]
    fn a_summary_kept_in_the_description_is_read_when_it_names_the_head() {
        let snap = snapshot_with_description(DESCRIPTION);
        let a = Assessment::of(&snap, &greptile_settings(), now());
        assert_eq!(a.bots[0].standing, BotStanding::Current { score: 2 });
    }

    #[test]
    fn a_description_summary_for_an_earlier_commit_is_stale() {
        let snap = snapshot_with_description(&DESCRIPTION.replace("abcdef1234567", "1111111222222"));
        let a = Assessment::of(&snap, &greptile_settings(), now());
        assert_eq!(a.bots[0].standing, BotStanding::Stale { last_score: Some(2) });
    }

    fn comment(author: &str, body: &str, at: &str) -> IssueComment {
        IssueComment { id: 1, author: Some(author.into()), body: body.into(), created_at: at.into(), updated_at: at.into() }
    }

    fn thread(id: &str, resolved: bool, replies: &[&str]) -> ReviewThread {
        ReviewThread {
            id: id.into(),
            resolved,
            outdated: false,
            path: Some("src/a.rs".into()),
            line: Some(3),
            comments: replies
                .iter()
                .enumerate()
                .map(|(i, body)| ThreadComment {
                    author_kind: None,
                    id: i as i64,
                    author: Some("rev".into()),
                    body: (*body).into(),
                    created_at: NOW.into(),
                    diff_hunk: None,
                })
                .collect(),
        }
    }

    fn at(text: &str) -> DateTime<Utc> {
        parse_time(text).unwrap()
    }

    /// A pull request whose head (10:00) the bot reviewed at 11:00 with a
    /// low score.
    fn reviewed_low() -> PrSnapshot {
        let mut snap = snapshot_with_description(DESCRIPTION);
        snap.reviews = vec![tod_store::github::PrReview {
            id: None,
            author_kind: None,
            author: Some("greptile-apps[bot]".into()),
            submitted_at: "2026-01-01T11:00:00Z".into(),
            state: "COMMENTED".into(),
            body: String::new(),
        }];
        snap
    }

    #[test]
    fn a_low_score_is_work_until_the_agent_has_had_a_turn_on_it() {
        let a = Assessment::of(&reviewed_low(), &greptile_settings(), now());
        assert_eq!(a.bots[0].standing, BotStanding::Current { score: 2 });
        assert_eq!(a.work(), vec![Work::LowScore { bot: "greptile".into(), score: 2, min: 4 }]);
        // A turn after the review that pushed nothing leaves the score to the
        // gate: the bot is not asked again, and no turn is spent on it.
        let answered = a.answered_through(Some(at("2026-01-01T11:30:00Z")));
        assert!(answered.work().is_empty());
        // A turn before the review did not see it.
        let a = Assessment::of(&reviewed_low(), &greptile_settings(), now());
        let earlier = a.answered_through(Some(at("2026-01-01T10:30:00Z")));
        assert_eq!(earlier.work().len(), 1);
    }

    fn settings() -> PrReadinessSettings {
        PrReadinessSettings {
            bots: vec![PrReviewBotSettings::new("greptile", 4, 10)],
            ..Default::default()
        }
    }

    fn snap(status: PrStatus, threads: Vec<ReviewThread>, comments: Vec<IssueComment>) -> PrSnapshot {
        PrSnapshot { status, threads, comments, reviews: vec![] }
    }

    #[test]
    fn a_snapshot_is_reused_until_it_is_forgotten() {
        let pr = tod_store::github::NodePr::new("acme", "cache-test", 7);
        let read = |head: &str| {
            let status = PrStatus { head_sha: Some(head.to_string()), ..Default::default() };
            move || Ok::<_, String>(snap(status, vec![], vec![]))
        };
        assert_eq!(cached_snapshot_with(&pr, read("one")).unwrap().status.head_sha.as_deref(), Some("one"));
        // Read again at once: the snapshot kept, not the new one.
        assert_eq!(cached_snapshot_with(&pr, read("two")).unwrap().status.head_sha.as_deref(), Some("one"));
        // Something was written to the pull request: the next read is fresh.
        forget_snapshot(&pr);
        assert_eq!(cached_snapshot_with(&pr, read("two")).unwrap().status.head_sha.as_deref(), Some("two"));
    }

    #[test]
    fn a_bot_account_is_named_with_a_bot_suffix() {
        assert!(GREPTILE.is_author("greptile-apps[bot]"));
        assert!(GREPTILE.is_author("greptile-apps"));
        assert!(!GREPTILE.is_author("someone"));
    }

    #[test]
    fn greptile_score_is_read_from_the_top_of_its_comment() {
        for (body, want) in [
            ("Confidence Score: 4/5\n\nDetails", Some(4)),
            ("<h3>Greptile Summary</h3>\n\n**Confidence Score: 5/5**\n", Some(5)),
            ("### Greptile Summary\nsome text\nConfidence score: 2 / 5", Some(2)),
            ("Confidence Score: 7/5", None),
            ("Confidence Score: 0/5", None),
            ("Confidence Score: 3/10", None),
            ("no score here", None),
        ] {
            assert_eq!(GREPTILE.parse_score(body), want, "{body}");
        }
    }

    #[test]
    fn a_configured_bots_findings_outside_the_diff_are_work_whatever_its_score() {
        let mut st = status("blocked", "success");
        st.head_committed_at = Some("2026-01-01T09:00:00Z".into());
        st.head_sha = Some("abcdef1234".into());
        let summary = comment(
            "greptile-apps[bot]",
            "<!-- greptile_summary -->\nConfidence Score: 5/5\nLast reviewed commit: abcdef1",
            "2026-01-01T10:00:00Z",
        );
        let outside = comment(
            "greptile-apps[bot]",
            "<!-- greptile_outside_diff -->\n### Comments Outside Diff\n- P1 **Merged parts lose local fields** `a.py:121`",
            "2026-01-01T10:01:00Z",
        );
        let snapshot = snap(st, vec![], vec![summary, outside]);

        let a = Assessment::of(&snapshot, &greptile_settings(), now());
        assert_eq!(a.work(), vec![Work::ReviewComments(1)]);
        let render = render_work("https://github.com/o/r/pull/1", &a);
        assert!(render.contains("Merged parts lose local fields"), "{render}");
        assert!(render.contains("could not post inline"), "{render}");

        // Once the agent has had a turn on it, it is answered.
        let answered = Assessment::of(&snapshot, &greptile_settings(), now())
            .answered_through(parse_time("2026-01-01T11:00:00Z"));
        assert!(answered.work().is_empty(), "{:?}", answered.work());

        // Not a bot tod was told to watch: a bot's comment is not feedback.
        let a = Assessment::of(&snapshot, &PrReadinessSettings::default(), now());
        assert!(a.work().is_empty(), "{:?}", a.work());
    }

    #[test]
    fn a_persons_review_with_text_and_no_verdict_is_feedback_until_the_agent_has_had_a_turn() {
        let mut st = status("blocked", "success");
        st.head_committed_at = Some("2026-01-01T09:00:00Z".into());
        let mut person = review("alice", "2026-01-01T10:00:00Z", "COMMENTED");
        person.body = "two bugs to fix".into();
        let mut bot = review("greptile-apps[bot]", "2026-01-01T10:00:00Z", "COMMENTED");
        bot.body = "Confidence 4/5".into();
        let empty = review("bob", "2026-01-01T10:00:00Z", "COMMENTED");
        let mut snapshot = snap(st, vec![], vec![]);
        snapshot.reviews = vec![person, bot, empty];
        let a = Assessment::of(&snapshot, &PrReadinessSettings::default(), now());
        assert_eq!(a.work(), vec![Work::ReviewComments(1)]);
        let render = render_work("https://github.com/o/r/pull/1", &a);
        assert!(render.contains("two bugs to fix"), "{render}");
        let answered = a.answered_through(Some(DateTime::parse_from_rfc3339("2026-01-01T11:00:00Z").unwrap().with_timezone(&Utc)));
        assert!(answered.work().is_empty());
    }

    #[test]
    fn a_persons_top_level_comment_after_the_agents_turn_is_feedback() {
        let mut st = status("blocked", "success");
        st.head_committed_at = Some("2026-01-01T09:00:00Z".into());
        let cs = vec![
            comment("alice", "earlier ask", "2026-01-01T10:00:00Z"),
            comment("github-actions[bot]", "tests passed", "2026-01-01T12:30:00Z"),
            comment("alice", "also fix the hard-coded lists", "2026-01-01T13:00:00Z"),
        ];
        let a = Assessment::of(&snap(st, vec![], cs), &PrReadinessSettings::default(), now());
        assert_eq!(a.work(), vec![Work::ReviewComments(2)]);
        let at = DateTime::parse_from_rfc3339("2026-01-01T11:00:00Z").unwrap().with_timezone(&Utc);
        let after = a.answered_through(Some(at));
        assert_eq!(after.work(), vec![Work::ReviewComments(1)]);
        assert!(render_work("u", &after).contains("hard-coded"));
    }

    #[test]
    fn a_clean_pr_with_a_current_good_review_is_clear() {
        let s = snap(
            status("clean", "success"),
            vec![thread("t", true, &["x"])],
            vec![comment("greptile-apps", "Confidence Score: 5/5", "2026-01-01T11:00:00Z")],
        );
        assert_eq!(Assessment::of(&s, &settings(), now()).next(), Next::Clear);
    }

    #[test]
    fn open_threads_and_behind_are_work_in_order() {
        let s = snap(
            status("behind", "success"),
            vec![thread("t", false, &["please fix"])],
            vec![comment("greptile-apps", "Confidence Score: 5/5", "2026-01-01T11:00:00Z")],
        );
        let work = Assessment::of(&s, &settings(), now()).work();
        assert_eq!(work, vec![Work::Behind, Work::Threads(1)]);
    }

    #[test]
    fn behind_is_read_from_the_commit_count_not_the_merge_state() {
        // GitHub says `blocked` while a review is required, hiding `behind`.
        let mut st = status("blocked", "success");
        st.behind_by = Some(31);
        let a = Assessment::of(&snap(st, vec![], vec![]), &PrReadinessSettings::default(), now());
        assert_eq!(a.work(), vec![Work::Behind]);
    }

    #[test]
    fn outdated_threads_do_not_count() {
        let mut t = thread("t", false, &["x"]);
        t.outdated = true;
        let s = snap(
            status("clean", "success"),
            vec![t],
            vec![comment("greptile-apps", "Confidence Score: 5/5", "2026-01-01T11:00:00Z")],
        );
        assert_eq!(Assessment::of(&s, &settings(), now()).next(), Next::Clear);
    }

    #[test]
    fn a_review_older_than_the_head_is_stale_and_the_agent_told_once() {
        let s = snap(
            status("blocked", "success"),
            vec![],
            vec![comment("greptile-apps", "Confidence Score: 2/5", "2026-01-01T09:00:00Z")],
        );
        let a = Assessment::of(&s, &settings(), now());
        assert_eq!(a.bots[0].standing, BotStanding::Stale { last_score: Some(2) });
        // Stale, and its last score is under the threshold: those findings
        // are the agent's to fix, once.
        assert_eq!(a.work(), vec![Work::BotReviewMissing { bot: "greptile".into(), minutes: 10, low_last_score: Some((2, 4)) }]);
        // After a turn since its review, it is only waited for, however
        // long ago that turn was: a turn that did not fix it is not repeated.
        let answered = a.clone().answered_through(Some(at("2026-01-01T11:55:00Z")));
        assert_eq!(answered.next(), Next::Wait(vec![Wait::BotReview { bot: "greptile".into() }]));
        let later = a.answered_through(Some(at("2026-01-01T08:30:00Z")));
        assert_eq!(later.work().len(), 1, "a turn before the review has not seen it");
        let long_after = Assessment::of(&s, &settings(), now()).answered_through(Some(at("2026-01-01T10:00:00Z")));
        assert!(long_after.work().is_empty());
    }

    #[test]
    fn a_bot_that_skips_drafts_is_no_part_of_a_drafts_readiness() {
        let mut st = status("draft", "success");
        st.draft = true;
        let s = snap(st.clone(), vec![], vec![]);
        // Unset: reviewed as before.
        assert_eq!(Assessment::of(&s, &settings(), now()).waits(), vec![Wait::BotReview { bot: "greptile".into() }]);
        // Set false, or found blind for this pull request: left out, said so.
        let mut never = settings();
        never.bots[0].reviews_drafts = Some(false);
        let a = Assessment::of(&s, &never, now());
        assert!(a.bots.is_empty() && a.silent_bots().is_empty() && a.asks_due().is_empty());
        assert_eq!(a.next(), Next::Clear);
        assert_eq!(a.draft_skipped, vec![DraftSkipped { bot: "greptile".into(), detected: false }]);
        assert!(a.draft_skipped[0].note().contains("required after you mark the pull request ready"));
        let mut blind = settings();
        blind.draft_blind = vec!["greptile".into()];
        let a = Assessment::of(&s, &blind, now());
        assert_eq!(a.next(), Next::Clear);
        assert!(a.draft_skipped[0].detected);
        // `true` overrides the finding.
        blind.bots[0].reviews_drafts = Some(true);
        assert_eq!(Assessment::of(&s, &blind, now()).waits().len(), 1);
        // Ready: required whatever was found.
        let mut ready = st;
        ready.draft = false;
        ready.mergeable_state = Some("blocked".into());
        let mut blind = settings();
        blind.draft_blind = vec!["greptile".into()];
        blind.bots[0].reviews_drafts = Some(false);
        let a = Assessment::of(&snap(ready, vec![], vec![]), &blind, now());
        assert_eq!(a.waits(), vec![Wait::BotReview { bot: "greptile".into() }]);
        assert!(a.draft_skipped.is_empty());
    }

    fn recent(number: i64, draft: bool, hours_ago: i64, bot_hours_ago: Option<i64>) -> tod_store::github::RecentPr {
        let t = |h: i64| (now() - chrono::Duration::hours(h)).to_rfc3339();
        tod_store::github::RecentPr {
            repo: "o/r".into(),
            ready_events: Vec::new(),
            number,
            draft,
            created_at: t(hours_ago),
            activity: bot_hours_ago.map(|h| vec![("greptile-apps[bot]".to_string(), t(h))]).unwrap_or_default(),
        }
    }

    #[test]
    fn the_history_rule_needs_a_live_bot_and_three_drafts_it_passed_over() {
        let bot = &GREPTILE;
        // Seen live: it reviewed a draft until the 11th, then only ready
        // pull requests, and passed over every draft since.
        let blind = vec![
            recent(1, true, 100, Some(99)),
            recent(2, false, 30, Some(29)),
            recent(3, true, 20, None),
            recent(4, true, 10, None),
            recent(5, true, 5, None),
        ];
        assert!(!reviews_drafts(&blind, bot, now(), None).unwrap());
        // Two drafts are too few.
        assert!(reviews_drafts(&blind[..4], bot, now(), None).unwrap());
        // A bot silent everywhere is silent, not blind to drafts.
        let silent: Vec<_> = (0..6).map(|n| recent(n, n % 2 == 0, 10 + n, None)).collect();
        assert!(reviews_drafts(&silent, bot, now(), None).unwrap());
        // It reviewed a draft after the others were passed over.
        let mut back = blind.clone();
        back.push(recent(6, true, 4, Some(3)));
        assert!(reviews_drafts(&back, bot, now(), None).unwrap());
        // Drafts under two hours old may just not have been reached.
        let fresh = vec![recent(1, false, 30, Some(29)), recent(2, true, 1, None), recent(3, true, 1, None), recent(4, true, 1, None)];
        assert!(reviews_drafts(&fresh, bot, now(), None).unwrap());
        // Nothing known: as before.
        assert!(reviews_drafts(&[], bot, now(), None).unwrap());
    }

    fn in_repo(mut p: tod_store::github::RecentPr, repo: &str) -> tod_store::github::RecentPr {
        p.repo = repo.into();
        p
    }

    #[test]
    fn a_low_volume_repository_borrows_the_owners_other_repositories() {
        let bot = &GREPTILE;
        // kb-like: one draft of its own, passed over. flagship-like: the
        // bot reviews ready pull requests and passes over drafts.
        let kb = vec![in_repo(recent(1, true, 30, None), "o/kb")];
        assert!(reviews_drafts(&kb, bot, now(), None).unwrap(), "one draft is not enough alone");
        let mut pooled = kb.clone();
        pooled.extend([
            in_repo(recent(10, false, 40, Some(39)), "o/flagship"),
            in_repo(recent(11, true, 20, None), "o/flagship"),
            in_repo(recent(12, true, 10, None), "o/flagship"),
        ]);
        assert!(!reviews_drafts(&pooled, bot, now(), None).unwrap());
    }

    #[test]
    fn the_own_draft_asked_and_unanswered_counts_before_it_is_hours_old() {
        let bot = &GREPTILE;
        let history = vec![
            recent(1, false, 30, Some(29)),
            recent(2, true, 20, None),
            recent(3, true, 10, None),
            recent(4, true, 1, None),
        ];
        assert!(reviews_drafts(&history, bot, now(), None).unwrap(), "the newest is too young");
        let asked = OwnDraft { repo: "o/r".into(), number: 4, asked_at: Some(now() - chrono::Duration::hours(1)) };
        assert!(reviews_drafts(&history, bot, now(), Some(&asked)).unwrap(), "asked under 2 hours ago is still young");
        let asked = OwnDraft { asked_at: Some(now() - chrono::Duration::hours(3)), ..asked };
        // Created an hour ago but asked three hours ago cannot be; the ask
        // time is what settles it.
        assert!(!reviews_drafts(&history, bot, now(), Some(&asked)).unwrap());
        let other = OwnDraft { number: 9, ..asked };
        assert!(reviews_drafts(&history, bot, now(), Some(&other)).unwrap(), "only the pull request itself");
    }

    #[test]
    fn activity_is_judged_by_the_state_the_pull_request_was_in_then() {
        let bot = &GREPTILE;
        let t = |h: i64| (now() - chrono::Duration::hours(h)).to_rfc3339();
        // A pull request that is ready now but was a draft when the bot
        // reviewed it (marked ready 5 hours ago): the review was of a draft.
        let mut was_draft = recent(1, false, 30, Some(20));
        was_draft.ready_events = vec![(t(5), false)];
        assert!(draft_at(&was_draft, now() - chrono::Duration::hours(20)).unwrap());
        assert!(!draft_at(&was_draft, now() - chrono::Duration::hours(2)).unwrap());
        // Converted back to a draft after being ready.
        let mut back = recent(2, true, 30, None);
        back.ready_events = vec![(t(20), true)];
        assert!(!draft_at(&back, now() - chrono::Duration::hours(25)).unwrap());
        assert!(draft_at(&back, now() - chrono::Duration::hours(1)).unwrap());
        // With that review of a draft at -20h, drafts opened since do not show
        // blindness: D is -20h, and the bot has spoken on no ready PR since.
        let history = vec![
            was_draft,
            recent(3, true, 15, None),
            recent(4, true, 12, None),
            recent(5, true, 10, None),
            recent(6, false, 8, Some(7)),
        ];
        assert!(!reviews_drafts(&history, bot, now(), None).unwrap(), "the ready review after D and three drafts since");
        // Without the events the first review reads as one of a ready PR, so D
        // is not set by it, and the drafts before it count too (still blind).
        let mut plain = history.clone();
        plain[0].ready_events.clear();
        assert!(!reviews_drafts(&plain, bot, now(), None).unwrap());
        // A review of a draft *after* the others were opened clears it.
        let mut recent_draft_review = history.clone();
        recent_draft_review.push(recent(7, true, 9, Some(1)));
        assert!(reviews_drafts(&recent_draft_review, bot, now(), None).unwrap());
    }

    #[test]
    fn a_ready_review_older_than_the_window_does_not_make_the_bot_alive() {
        let bot = &GREPTILE;
        let old = 15 * 24;
        let history = vec![
            recent(1, false, old + 10, Some(old)),
            recent(2, true, 30, None),
            recent(3, true, 20, None),
            recent(4, true, 10, None),
        ];
        assert!(reviews_drafts(&history, bot, now(), None).unwrap());
    }

    #[test]
    fn a_failed_history_read_is_the_assessments_error_not_a_guess() {
        struct Failing;
        impl PrFeed for Failing {
            fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<PrSnapshot, String> {
                unreachable!()
            }
            fn recent_prs(
                &self,
                _: &tod_store::github::NodePr,
                _: &[(String, String)],
            ) -> Result<Vec<tod_store::github::RecentPr>, String> {
                Err("GitHub is down".into())
            }
        }
        let mut st = status("draft", "success");
        st.draft = true;
        let s = snap(st, vec![], vec![]);
        let pr = tod_store::github::NodePr::new("o", "r", 1);
        let err = assess(&Failing, &pr, &s, &settings(), now()).unwrap_err();
        assert!(err.contains("GitHub is down"), "{err}");
        // Settings that already say it need no history.
        let mut never = settings();
        never.bots[0].reviews_drafts = Some(false);
        assert!(assess(&Failing, &pr, &s, &never, now()).is_ok());
    }

    #[test]
    fn a_fresh_head_is_given_time_before_the_agent_is_told() {
        let mut st = status("blocked", "success");
        st.head_committed_at = Some("2026-01-01T11:55:00Z".into());
        let a = Assessment::of(&snap(st, vec![], vec![]), &settings(), now());
        assert_eq!(a.next(), Next::Wait(vec![Wait::BotReview { bot: "greptile".into() }]));
    }

    fn asking_settings(ask_every: u64, max_asks: u32) -> PrReadinessSettings {
        let mut bot = PrReviewBotSettings::new("greptile", 4, 10);
        bot.ask = Some("@greptileai please review".into());
        bot.ask_every_minutes = ask_every;
        bot.max_asks = max_asks;
        PrReadinessSettings { bots: vec![bot], ..Default::default() }
    }

    fn ask_comment(who: &str, body: &str, at: &str) -> tod_store::github::IssueComment {
        let mut c = comment(who, body, at);
        c.created_at = at.to_string();
        c
    }

    /// Seen live: a bot that never came was asked again and again by the
    /// agent, one turn each. Now it is a wait that tod asks about, bounded.
    #[test]
    fn a_slow_bot_is_waited_for_and_asked_once_per_head_and_per_interval() {
        let st = status("blocked", "success");
        // The head is two hours old and nobody has asked yet.
        let none = Assessment::of(&snap(st.clone(), vec![], vec![]), &asking_settings(30, 3), now());
        assert!(none.work().is_empty(), "never work for the agent");
        assert_eq!(none.waits(), vec![Wait::BotReview { bot: "greptile".into() }]);
        let due = none.asks_due();
        assert_eq!(due.len(), 1);
        assert_eq!((due[0].bot.as_str(), due[0].text.as_str(), due[0].asks), ("greptile", "@greptileai please review", 0));

        // Asked ten minutes ago, by the agent or tod, in other case: not again yet.
        let asked = snap(
            st.clone(),
            vec![],
            vec![ask_comment("joel", "@GreptileAI please review", "2026-01-01T11:50:00Z")],
        );
        let a = Assessment::of(&asked, &asking_settings(30, 3), now());
        assert_eq!((a.bots[0].asks, a.asks_due().len()), (1, 0));
        assert!(a.silent_bots().is_empty());

        // An ask from before the head commit belongs to an earlier head.
        let mut st_new = st.clone();
        st_new.head_committed_at = Some("2026-01-01T11:00:00Z".into());
        let old = snap(st_new, vec![], vec![ask_comment("joel", "@greptileai please review", "2026-01-01T10:00:00Z")]);
        assert_eq!(Assessment::of(&old, &asking_settings(30, 3), now()).bots[0].asks, 0);

        // Thirty minutes after the last: due again, with the count.
        let a = Assessment::of(&asked, &asking_settings(10, 3), now());
        assert_eq!(a.asks_due().iter().map(|d| d.asks).collect::<Vec<_>>(), vec![1]);
    }

    #[test]
    fn a_head_with_no_time_cannot_be_measured_and_live_reading_says_so() {
        struct NoTime;
        impl PrFeed for NoTime {
            fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<PrSnapshot, String> {
                let mut st = status("blocked", "success");
                st.head_committed_at = None;
                Ok(snap(st, vec![], vec![]))
            }
        }
        let mut st = status("blocked", "success");
        st.head_committed_at = None;
        let a = Assessment::of(&snap(st, vec![], vec![]), &settings(), now());
        assert!(a.head_time_missing().is_some_and(|m| m.contains("greptile")));
        let pr = tod_store::github::NodePr::new("o", "r", 1);
        let err = live(&NoTime, std::slice::from_ref(&pr), &settings()).unwrap_err();
        assert!(err.contains("no time for the head commit"), "{err}");
        // Without a bot there is nothing to measure.
        assert!(live(&NoTime, std::slice::from_ref(&pr), &PrReadinessSettings::default()).is_ok());
    }

    #[test]
    fn a_bot_asked_as_often_as_allowed_is_silent_and_never_asked_again() {
        let st = status("blocked", "success");
        let comments = vec![
            ask_comment("joel", "@greptileai please review", "2026-01-01T10:00:00Z"),
            ask_comment("joel", "@greptileai please review", "2026-01-01T10:30:00Z"),
            ask_comment("joel", "@greptileai please review", "2026-01-01T11:00:00Z"),
        ];
        let a = Assessment::of(&snap(st, vec![], comments), &asking_settings(30, 3), now());
        assert_eq!(a.bots[0].asks, 3);
        assert!(a.asks_due().is_empty(), "the limit is a limit");
        assert_eq!(a.silent_bots().len(), 1);
        // Still a wait, never work.
        assert!(a.work().is_empty());
        assert_eq!(a.bots[0].last_ask_at, Some(at("2026-01-01T11:00:00Z")));
    }

    /// Seen live (#6641): five comments to the bot from us, "0 asks", because
    /// they did not repeat the configured `ask` text. Any comment from
    /// someone else that mentions the bot's handle is an ask; the bot's own
    /// comments, a longer handle, and asks on an earlier head are not.
    #[test]
    fn any_comment_mentioning_the_bots_handle_is_an_ask_on_this_head() {
        let st = status("blocked", "success");
        let comments = vec![
            ask_comment("joel", "@GreptileAI could you take another look?", "2026-01-01T10:00:00Z"),
            ask_comment("joel", "retrying: @greptileai", "2026-01-01T10:30:00Z"),
            ask_comment("joel", "thanks @greptileai, now fixed.", "2026-01-01T11:00:00Z"),
            // Not asks: the bot itself, another handle that starts the same,
            // and a comment before the head commit (an earlier head's).
            ask_comment("greptile-apps[bot]", "@greptileai mentioned by itself", "2026-01-01T11:10:00Z"),
            ask_comment("joel", "@greptileaix is another account", "2026-01-01T11:20:00Z"),
            ask_comment("joel", "@greptileai please review", "2025-12-31T01:00:00Z"),
        ];
        let a = Assessment::of(&snap(st, vec![], comments), &asking_settings(30, 3), now());
        assert_eq!(a.bots[0].asks, 3);
        assert_eq!(a.bots[0].last_ask_at, Some(at("2026-01-01T11:00:00Z")));
        assert_eq!(a.silent_bots().len(), 1, "three asks of any wording are asked as often as allowed");
    }

    /// A time GitHub gave that cannot be read is an error, not a comment, an
    /// event or a ready/draft change left out.
    #[test]
    fn a_time_that_cannot_be_read_is_an_error_not_a_dropped_event() {
        let st = status("blocked", "success");
        let bad = vec![ask_comment("joel", "@greptileai please review", "yesterday")];
        let err = Assessment::of_with(&snap(st, vec![], bad), &asking_settings(30, 3), now(), &mut |_, _| {
            Ok::<_, String>(false)
        })
        .unwrap_err();
        assert!(err.contains("created_at") && err.contains("yesterday"), "{err}");

        let bot = builtin_bot("greptile").unwrap();
        let mut broken = recent(7, true, 30, None);
        broken.activity = vec![("greptile-apps[bot]".into(), "not-a-time".into())];
        let err = reviews_drafts(&[broken], bot, now(), None).unwrap_err();
        assert!(err.contains("activity time"), "{err}");
        let mut event = recent(8, true, 30, None);
        event.ready_events = vec![("??".into(), false)];
        assert!(draft_at(&event, now()).unwrap_err().contains("event's time"));
        let mut created = recent(9, true, 30, None);
        created.created_at = "later".into();
        assert!(reviews_drafts(&[created], bot, now(), None).unwrap_err().contains("created_at"));
    }

    /// A bot with an ask, a fallback, and the node's own-review state.
    fn fallback_settings(silent_after: Option<u64>, own: tod_store::OwnReviewState) -> PrReadinessSettings {
        let mut s = asking_settings(30, 3);
        s.bots[0].fallback = Some(tod_store::BotFallback::OwnReview);
        s.bots[0].silent_after_minutes = silent_after;
        s.own_review = own;
        s
    }

    fn own_review(enabled: bool, in_draft: bool, cleared: &[&str]) -> tod_store::OwnReviewState {
        tod_store::OwnReviewState {
            enabled,
            in_draft,
            in_review: false,
            cleared_shas: cleared.iter().map(|s| s.to_string()).collect(),
        }
    }

    const HEAD: &str = "abcdef1234567";

    fn asked_at(times: &[&str]) -> PrSnapshot {
        snap(
            status("blocked", "success"),
            vec![],
            times.iter().map(|t| ask_comment("joel", "@greptileai please review", t)).collect(),
        )
    }

    /// Greptile is out of credits: ask it once per PR, on the final head,
    /// only after tod's own review of that head is clean.
    #[test]
    fn a_bot_is_not_asked_before_tods_own_review_of_the_head_is_clean() {
        let st = status("blocked", "success");
        let held = Assessment::of(
            &snap(st.clone(), vec![], vec![]),
            &fallback_settings(None, own_review(true, true, &[])),
            now(),
        );
        assert!(held.asks_due().is_empty(), "an unreviewed head is not asked");
        assert_eq!(held.waits(), vec![Wait::OwnReview { bot: "greptile".into() }]);
        assert!(held.bots[0].own_review_held);

        // Once the review of this very head is clean, it is asked.
        let clean = Assessment::of(
            &snap(st.clone(), vec![], vec![]),
            &fallback_settings(None, own_review(true, true, &[HEAD])),
            now(),
        );
        assert_eq!(clean.asks_due().len(), 1);
        assert_eq!(clean.waits(), vec![Wait::BotReview { bot: "greptile".into() }]);

        // With the review steps off, it is asked as before.
        let off = Assessment::of(&snap(st, vec![], vec![]), &fallback_settings(None, own_review(false, true, &[])), now());
        assert_eq!(off.asks_due().len(), 1);
    }

    #[test]
    fn a_head_a_later_push_superseded_is_never_asked() {
        // The clean review covered an earlier head; the pull request moved on.
        let a = Assessment::of(
            &snap(status("blocked", "success"), vec![], vec![]),
            &fallback_settings(None, own_review(true, true, &["1111111aaaaaaa"])),
            now(),
        );
        assert!(a.asks_due().is_empty());
        assert!(matches!(a.waits().as_slice(), [Wait::OwnReview { .. }]));
        // A node past `pr_draft` (nothing there runs the review) is asked as before.
        let later = Assessment::of(
            &snap(status("blocked", "success"), vec![], vec![]),
            &fallback_settings(None, own_review(true, false, &[])),
            now(),
        );
        assert_eq!(later.asks_due().len(), 1);
    }

    #[test]
    fn a_silent_bot_with_a_fallback_is_given_up_on_once_the_own_review_is_clean() {
        // First asked 11:00, silent_after 60 minutes, read at 12:00.
        let s = asked_at(&["2026-01-01T11:00:00Z"]);
        let a = Assessment::of(&s, &fallback_settings(Some(60), own_review(true, true, &[HEAD])), now());
        assert!(a.bots.is_empty(), "no longer waited for, asked or required");
        assert!(a.silent_bots().is_empty(), "no question to the user");
        assert_eq!(a.fallbacks.len(), 1);
        assert_eq!(
            a.fallbacks[0].note(),
            "greptile did not review after 1 ask over 60 minutes; relying on tod's own review of abcdef1"
        );
        assert_eq!(a.next(), Next::Wait(vec![Wait::HumanReview]));
        // Before the time is up it is still waited for.
        let early = Assessment::of(&s, &fallback_settings(Some(61), own_review(true, true, &[HEAD])), now());
        assert_eq!(early.bots.len(), 1);
        assert!(early.fallbacks.is_empty());
        // The status line says what happened.
        let live = LivePr {
            pr: tod_store::github::NodePr::new("o", "r", 1),
            draft: false,
            assessment: a,
            fingerprint: String::new(),
            head_sha: Some(HEAD.into()),
            threads: vec![],
            base_ref: None,
        };
        assert!(live.status().contains("relying on tod's own review of abcdef1"), "{}", live.status());
    }

    #[test]
    fn the_default_patience_of_a_fallback_is_when_the_question_would_be_raised() {
        let st = status("blocked", "success");
        let three = vec![
            ask_comment("joel", "@greptileai please review", "2026-01-01T10:00:00Z"),
            ask_comment("joel", "@greptileai please review", "2026-01-01T10:30:00Z"),
            ask_comment("joel", "@greptileai please review", "2026-01-01T11:00:00Z"),
        ];
        let a = Assessment::of(
            &snap(st.clone(), vec![], three),
            &fallback_settings(None, own_review(true, true, &[HEAD])),
            now(),
        );
        assert_eq!(a.fallbacks.len(), 1);
        // Two asks only: still waiting for the others.
        let two = vec![
            ask_comment("joel", "@greptileai please review", "2026-01-01T10:00:00Z"),
            ask_comment("joel", "@greptileai please review", "2026-01-01T10:30:00Z"),
        ];
        let b = Assessment::of(&snap(st, vec![], two), &fallback_settings(None, own_review(true, true, &[HEAD])), now());
        assert!(b.fallbacks.is_empty());
    }

    #[test]
    fn a_silent_bot_with_a_fallback_is_not_given_up_on_while_the_own_review_is_not_clean() {
        let s = asked_at(&["2026-01-01T10:00:00Z", "2026-01-01T10:30:00Z", "2026-01-01T11:00:00Z"]);
        let a = Assessment::of(&s, &fallback_settings(Some(60), own_review(true, true, &[])), now());
        assert!(a.fallbacks.is_empty());
        assert_eq!(a.bots.len(), 1, "still waited for");
        assert!(a.silent_bots().is_empty(), "and no question to the user either");
        assert_eq!(a.waits(), vec![Wait::OwnReview { bot: "greptile".into() }]);
        assert!(a.asks_due().is_empty(), "nor asked again: its patience is over");
    }

    #[test]
    fn a_bot_without_a_fallback_still_raises_the_question() {
        let s = asked_at(&["2026-01-01T10:00:00Z", "2026-01-01T10:30:00Z", "2026-01-01T11:00:00Z"]);
        let mut settings = asking_settings(30, 3);
        settings.own_review = own_review(true, true, &[HEAD]);
        let a = Assessment::of(&s, &settings, now());
        assert_eq!(a.silent_bots().len(), 1);
        assert!(a.fallbacks.is_empty());
        // A fallback that nothing could ever satisfy (review steps off) is
        // not waited on either: the user is asked.
        let off = Assessment::of(&s, &fallback_settings(Some(60), own_review(false, true, &[])), now());
        assert_eq!(off.silent_bots().len(), 1);
        assert!(off.fallbacks.is_empty());
    }

    #[test]
    fn a_waiver_is_for_the_head_it_was_made_on() {
        let s = asked_at(&["2026-01-01T11:00:00Z"]);
        // The review that cleared the old head says nothing of this one.
        let other = Assessment::of(&s, &fallback_settings(Some(60), own_review(true, true, &["1111111aaaaaaa"])), now());
        assert!(other.fallbacks.is_empty());
        assert_eq!(other.bots.len(), 1);
        // A later push: asks since the new head's commit are the only ones
        // counted, so the bot is asked again on it, and not waived.
        let mut st = status("blocked", "success");
        st.head_sha = Some("2222222bbbbbbb".into());
        st.head_committed_at = Some("2026-01-01T11:30:00Z".into());
        let pushed = snap(st, vec![], vec![ask_comment("joel", "@greptileai please review", "2026-01-01T11:00:00Z")]);
        let again = Assessment::of(&pushed, &fallback_settings(Some(60), own_review(true, true, &["2222222bbbbbbb"])), now());
        assert!(again.fallbacks.is_empty());
        assert_eq!((again.bots[0].asks, again.asks_due().len()), (0, 1), "asked again on the new head");
    }

    /// Seen on a real pull request (Cofactr/kb#2881): Greptile answered an ask
    /// within seconds with a comment of its own.
    const CREDITS: &str = "Your organization has run out of review credits. [Add credits](https://app.greptile.com/-/switch-tenant?tenant=x) to resume code reviews.\n\n<!-- greptile-credit-pause:04319895 -->";

    fn exhausted_settings(fallback: bool, own: tod_store::OwnReviewState) -> PrReadinessSettings {
        let mut s = fallback_settings(None, own);
        if !fallback {
            s.bots[0].fallback = None;
        }
        s.bots[0].exhausted_pattern = Some(tod_store::ExhaustedPattern::new("run out of review credits").unwrap());
        s
    }

    #[test]
    fn a_bot_that_says_it_is_out_of_credits_is_not_waited_for() {
        let s = snap(
            status("blocked", "success"),
            vec![],
            vec![
                ask_comment("joel", "@greptileai please review", "2026-01-01T11:00:00Z"),
                ask_comment("greptile-apps[bot]", CREDITS, "2026-01-01T11:00:05Z"),
            ],
        );
        // No fallback: the question to the user, at once, after one ask.
        let q = Assessment::of(&s, &exhausted_settings(false, own_review(true, true, &[HEAD])), now());
        assert!(q.bots[0].exhausted);
        assert_eq!(q.silent_bots().len(), 1);
        assert!(q.asks_due().is_empty(), "no more credits spent");
        // A fallback: given up on, and the note says why.
        let f = Assessment::of(&s, &exhausted_settings(true, own_review(true, true, &[HEAD])), now());
        assert!(f.bots.is_empty());
        assert!(f.fallbacks[0].exhausted);
        assert!(f.fallbacks[0].note().contains("will not review"));
        // Own review not clean yet: the wait goes on, with no question.
        let held = Assessment::of(&s, &exhausted_settings(true, own_review(true, true, &[])), now());
        assert!(held.silent_bots().is_empty() && held.fallbacks.is_empty());
        // Without the pattern the text is only a comment.
        let mut plain = exhausted_settings(false, own_review(true, true, &[HEAD]));
        plain.bots[0].exhausted_pattern = None;
        assert!(!Assessment::of(&s, &plain, now()).bots[0].exhausted);
        // A notice from before the head commit, or one a later review
        // follows, no longer says so.
        let mut old = s.clone();
        old.status.head_committed_at = Some("2026-01-01T11:30:00Z".into());
        assert!(!Assessment::of(&old, &exhausted_settings(false, own_review(false, false, &[])), now()).bots[0].exhausted);
        let mut back = s;
        back.comments.push(comment("greptile-apps[bot]", "Confidence Score: 4/5", "2026-01-01T11:40:00Z"));
        let a = Assessment::of(&back, &exhausted_settings(false, own_review(false, false, &[])), now());
        assert!(matches!(a.bots[0].standing, BotStanding::Current { score: 4 }));
    }

    #[test]
    fn a_head_pushed_in_pr_review_is_neither_asked_nor_waived() {
        // In `pr_review` no review runs: only the head the gate's review
        // covered is cleared. The pull request has since moved on.
        let state = tod_store::OwnReviewState {
            enabled: true,
            in_draft: false,
            in_review: true,
            cleared_shas: vec!["1111111aaaaaaa".into()],
        };
        let s = asked_at(&["2026-01-01T09:00:00Z", "2026-01-01T09:30:00Z", "2026-01-01T10:00:00Z"]);
        let a = Assessment::of(&s, &fallback_settings(Some(0), state.clone()), now());
        assert!(a.fallbacks.is_empty(), "not waived");
        let fresh = Assessment::of(&snap(status("blocked", "success"), vec![], vec![]), &fallback_settings(None, state.clone()), now());
        assert!(fresh.asks_due().is_empty(), "not asked");
        // The head the review did clear is asked as usual.
        let cleared = tod_store::OwnReviewState { cleared_shas: vec![HEAD.into()], ..state };
        let ok = Assessment::of(&snap(status("blocked", "success"), vec![], vec![]), &fallback_settings(None, cleared), now());
        assert_eq!(ok.asks_due().len(), 1);
    }

    #[test]
    fn a_missing_head_commit_is_an_error_with_a_bot_and_the_own_review() {
        let mut st = status("blocked", "success");
        st.head_sha = None;
        let s = snap(st, vec![], vec![]);
        let settings = fallback_settings(None, own_review(true, true, &[]));
        assert!(own_review_head_missing(&s, &settings).is_some_and(|m| m.contains("no head commit")));
        assert!(own_review_head_missing(&s, &fallback_settings(None, own_review(false, true, &[]))).is_none());
        assert!(own_review_head_missing(&s, &PrReadinessSettings::default()).is_none());
    }

    #[test]
    fn work_the_agent_cannot_fix_is_not_a_turn_that_counts() {
        let missing = Work::BotReviewMissing { bot: "b".into(), minutes: 10, low_last_score: None };
        let low = Work::BotReviewMissing { bot: "b".into(), minutes: 10, low_last_score: Some((2, 4)) };
        assert!(!missing.agent_can_fix());
        assert!(low.agent_can_fix() && Work::Threads(1).agent_can_fix() && Work::Behind.agent_can_fix());
    }

    #[test]
    fn a_bot_the_user_went_on_without_is_not_waited_for_asked_or_required() {
        let st = status("blocked", "success");
        let with = Assessment::of(&snap(st.clone(), vec![], vec![]), &asking_settings(30, 3), now());
        assert!(!with.review_clean());
        let without_bot = crate::bot_silence::without_waived(&asking_settings(30, 3), &["greptile".to_string()]);
        let a = Assessment::of(&snap(st, vec![], vec![]), &without_bot, now());
        assert!(a.bots.is_empty() && a.asks_due().is_empty() && a.silent_bots().is_empty());
        assert!(a.review_clean(), "only a person is left");
    }

    #[test]
    fn a_low_current_score_is_work() {
        let s = snap(
            status("blocked", "success"),
            vec![],
            vec![comment("greptile-apps", "Confidence Score: 3/5", "2026-01-01T11:00:00Z")],
        );
        assert_eq!(
            Assessment::of(&s, &settings(), now()).work(),
            vec![Work::LowScore { bot: "greptile".into(), score: 3, min: 4 }]
        );
    }

    #[test]
    fn a_comment_naming_the_head_is_current_even_if_older() {
        let s = snap(
            status("blocked", "success"),
            vec![],
            vec![comment("greptile-apps", "Confidence Score: 5/5\nLast reviewed commit: abcdef1", "2026-01-01T09:00:00Z")],
        );
        assert_eq!(
            Assessment::of(&s, &settings(), now()).bots[0].standing,
            BotStanding::Current { score: 5 }
        );
    }

    /// ENG-3193: Greptile reviewed 6a3e22b9; the head only merges main in.
    fn reviewed_6a3e22b9() -> PrSnapshot {
        let mut snap = snap(status("blocked", "success"), vec![], vec![]);
        snap.status.body = Some(DESCRIPTION.replace("abcdef1234567", "6a3e22b9aaaaaaaaaaaaaaaa").replace("2/5", "5/5"));
        snap.status.head_sha = Some("0d555102bbbbbbbbbbbb".into());
        snap
    }

    #[test]
    fn a_head_that_only_merges_the_base_in_is_covered_by_the_bots_review() {
        let mut asked = Vec::new();
        let a = Assessment::of_with(&reviewed_6a3e22b9(), &greptile_settings(), now(), &mut |reviewed, head| {
            asked.push((reviewed.to_string(), head.to_string()));
            Ok::<_, String>(true)
        })
        .unwrap();
        assert_eq!(asked, vec![("6a3e22b9aaaaaaaaaaaaaaaa".to_string(), "0d555102bbbbbbbbbbbb".to_string())]);
        assert_eq!(a.bots[0].standing, BotStanding::Current { score: 5 });
        assert!(!a.work().iter().any(|w| matches!(w, Work::BotReviewMissing { .. })));
        // The score of the reviewed commit is the one used.
        let mut low = reviewed_6a3e22b9();
        low.status.body = low.status.body.map(|b| b.replace("5/5", "2/5"));
        let a = Assessment::of_with(&low, &greptile_settings(), now(), &mut |_, _| Ok::<_, String>(true)).unwrap();
        assert_eq!(a.bots[0].standing, BotStanding::Current { score: 2 });
    }

    /// A feed that has one snapshot and says whether the head's change is the
    /// reviewed commit's.
    struct Stub {
        snapshot: PrSnapshot,
        same: bool,
    }

    impl PrFeed for Stub {
        fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<PrSnapshot, String> {
            Ok(self.snapshot.clone())
        }
        fn same_change(&self, _: &tod_store::github::NodePr, base: &str, _: &str, _: &str) -> Result<bool, String> {
            assert_eq!(base, "main");
            Ok(self.same)
        }
    }

    fn node_pr() -> tod_store::github::NodePr {
        tod_store::github::NodePr {
            owner: "o".into(),
            repo: "r".into(),
            pr_number: 1,
            url: "https://github.com/o/r/pull/1".into(),
        }
    }

    /// ENG-2927: Greptile reviewed an earlier commit, the only commit since
    /// merges main in. Every reader (the gate, the babysitter, the PR actions)
    /// goes through `assess`, which asks the feed.
    #[test]
    fn a_review_is_current_when_the_head_only_merges_the_base_in_for_every_reader() {
        let mut snapshot = reviewed_6a3e22b9();
        snapshot.status.base_ref = Some("main".into());
        let pr = node_pr();
        for same in [true, false] {
            set_feed_override(Some(std::sync::Arc::new(Stub { snapshot: snapshot.clone(), same })));
            let feed = feed_override().unwrap();
            let a = assess(feed.as_ref(), &pr, &snapshot, &greptile_settings(), now()).unwrap();
            assert_eq!(matches!(a.bots[0].standing, BotStanding::Current { .. }), same);
            let live = live(feed.as_ref(), &[pr.clone()], &greptile_settings()).unwrap();
            assert_eq!(matches!(live[0].assessment.bots[0].standing, BotStanding::Current { .. }), same);
        }
        set_feed_override(None);
    }

    /// ENG-3093: no `ask` configured, so tod never asked and called the bot
    /// silent after "0 asks". The built-in bot's own ask is the default, and
    /// the agent's own ping (with its stray period) counts as an ask.
    #[test]
    fn a_bot_with_no_configured_ask_is_asked_by_default_and_not_called_silent_unasked() {
        let st = status("blocked", "success");
        let a = Assessment::of(&snap(st.clone(), vec![], vec![]), &settings(), now());
        let due = a.asks_due();
        assert_eq!(due.len(), 1, "tod asks with the built-in bot's own words");
        assert_eq!(due[0].text, "@greptileai please review");
        assert!(a.silent_bots().is_empty(), "never silent before it was asked");
        // The agent pinged it three times, in its own words.
        let comments = vec![
            ask_comment("agent", "@greptileai please review.", "2026-01-01T10:00:00Z"),
            ask_comment("agent", "@greptileai please review.", "2026-01-01T10:30:00Z"),
            ask_comment("agent", "@GreptileAI please review.", "2026-01-01T11:00:00Z"),
        ];
        let a = Assessment::of(&snap(st, vec![], comments), &settings(), now());
        assert_eq!(a.bots[0].asks, 3);
        assert!(a.asks_due().is_empty());
        assert_eq!(a.silent_bots().len(), 1);
        // Unknown bots have no default.
        assert_eq!(ask_text(&PrReviewBotSettings::new("nobody", 4, 10)), None);
    }

    #[test]
    fn a_head_with_a_real_new_change_is_not_covered() {
        let a = Assessment::of_with(&reviewed_6a3e22b9(), &greptile_settings(), now(), &mut |_, _| Ok::<_, String>(false))
            .unwrap();
        assert_eq!(a.bots[0].standing, BotStanding::Stale { last_score: Some(5) });
        // Not reviewed, and nothing of its own to fix: a wait, not work.
        assert!(a.work().is_empty());
        assert_eq!(a.waits(), vec![Wait::BotReview { bot: "greptile".into() }]);
    }

    #[test]
    fn a_comparison_that_cannot_be_made_is_the_assessments_error() {
        let err = Assessment::of_with(&reviewed_6a3e22b9(), &greptile_settings(), now(), &mut |_, _| {
            Err::<bool, _>("GitHub is unavailable (HTTP 503)".to_string())
        })
        .unwrap_err();
        assert!(err.contains("503"));
    }

    #[test]
    fn the_reviewed_commit_is_read_from_a_link_or_bare() {
        assert_eq!(reviewed_commit(DESCRIPTION.split("Last").nth(1).map(|_| &DESCRIPTION[DESCRIPTION.find("Last").unwrap()..]).unwrap()), Some("abcdef1234567"));
        assert_eq!(reviewed_commit("x\nLast reviewed commit: abcdef1"), Some("abcdef1"));
        assert_eq!(reviewed_commit("no commit here"), None);
    }

    #[test]
    fn an_edited_summary_naming_another_commit_is_stale() {
        let s = snap(
            status("blocked", "success"),
            vec![],
            vec![comment("greptile-apps", "Confidence Score: 5/5\nLast reviewed commit: 1111111", "2026-01-01T11:00:00Z")],
        );
        assert!(matches!(
            Assessment::of(&s, &settings(), now()).bots[0].standing,
            BotStanding::Stale { .. }
        ));
    }

    #[test]
    fn failing_checks_are_work_and_running_ones_a_wait() {
        let none = PrReadinessSettings::default();
        let failing = Assessment::of(&snap(status("unstable", "failure"), vec![], vec![]), &none, now());
        assert_eq!(failing.work(), vec![Work::FailingChecks(vec![])]);
        let running = Assessment::of(&snap(status("blocked", "pending"), vec![], vec![]), &none, now());
        assert_eq!(running.next(), Next::Wait(vec![Wait::ChecksRunning]));
    }


    fn failing(names: &[&str], state: &str, checks: &str) -> Assessment {
        let mut st = status(state, checks);
        st.failing_checks = names.iter().map(|n| n.to_string()).collect();
        st.checks_running = checks == "pending";
        Assessment::of(&snap(st, vec![], vec![]), &PrReadinessSettings::default(), now())
    }

    fn standing_of(check: &str, standing: UnrelatedStanding) -> Vec<UnrelatedCheck> {
        vec![UnrelatedCheck { pr: "acme/app#42".into(), check: check.into(), head: "abcdef1234567".into(), signature: String::new(), standing, at: 0 }]
    }

    #[test]
    fn a_failing_check_is_named_in_the_work() {
        let a = failing(&["terraform", "lint"], "unstable", "failure");
        assert_eq!(a.work(), vec![Work::FailingChecks(vec!["terraform".into(), "lint".into()])]);
    }

    #[test]
    fn a_check_the_agent_called_unrelated_is_no_work_while_asked_or_waived() {
        for standing in [UnrelatedStanding::Pending, UnrelatedStanding::Waived] {
            let a = failing(&["terraform"], "unstable", "failure")
                .with_unrelated("acme/app#42", &standing_of("terraform", standing));
            assert!(a.work().is_empty(), "{standing:?}: {:?}", a.work());
        }
        // Only that check: another failing one is still work, by name.
        let a = failing(&["terraform", "lint"], "unstable", "failure")
            .with_unrelated("acme/app#42", &standing_of("terraform", UnrelatedStanding::Waived));
        assert_eq!(a.work(), vec![Work::FailingChecks(vec!["lint".into()])]);
        // Another pull request's answer does not count.
        let a = failing(&["terraform"], "unstable", "failure")
            .with_unrelated("acme/app#7", &standing_of("terraform", UnrelatedStanding::Waived));
        assert_eq!(a.work(), vec![Work::FailingChecks(vec!["terraform".into()])]);
    }

    #[test]
    fn a_standing_for_another_head_is_not_a_standing_for_this_one() {
        // Waived, asked or fix-here on an earlier head: the new head that
        // still fails the check is work again, never silently excused.
        for standing in [UnrelatedStanding::Waived, UnrelatedStanding::Pending, UnrelatedStanding::FixHere] {
            let mut old = standing_of("terraform", standing);
            old[0].head = "1111111".into();
            let a = failing(&["terraform"], "unstable", "failure").with_unrelated("acme/app#42", &old);
            assert_eq!(a.work(), vec![Work::FailingChecks(vec!["terraform".into()])], "{standing:?}");
            assert_eq!(a.check_standing("terraform"), None);
        }
    }

    #[test]
    fn a_check_the_user_said_to_fix_here_is_work_again() {
        let a = failing(&["terraform"], "unstable", "failure")
            .with_unrelated("acme/app#42", &standing_of("terraform", UnrelatedStanding::FixHere));
        assert_eq!(a.work(), vec![Work::FailingChecks(vec!["terraform".into()])]);
        let text = render_work("https://github.com/acme/app/pull/42", &a);
        assert!(text.contains("terraform"), "{text}");
    }

    #[test]
    fn running_checks_are_still_waited_on_when_only_an_excused_one_fails() {
        let a = failing(&["terraform"], "blocked", "pending")
            .with_unrelated("acme/app#42", &standing_of("terraform", UnrelatedStanding::Waived));
        assert!(a.work().is_empty());
        assert_eq!(a.next(), Next::Wait(vec![Wait::ChecksRunning]));
    }

    #[test]
    fn what_is_outstanding_names_the_failing_check_for_the_stop() {
        let live = vec![LivePr {
            pr: tod_store::github::NodePr::new("acme", "app", 42),
            draft: false,
            assessment: failing(&["terraform"], "unstable", "failure"),
            fingerprint: String::new(),
            head_sha: None,
            threads: vec![],
            base_ref: None,
        }];
        let text = outstanding(&live);
        assert!(text.contains("\"terraform\""), "{text}");
        assert!(stuck_advice(&live).contains("tod-cli pr checks unrelated"));
    }

    #[test]
    fn a_human_review_still_missing_is_a_wait_for_the_babysitter() {
        let none = PrReadinessSettings::default();
        let a = Assessment::of(&snap(status("blocked", "success"), vec![], vec![]), &none, now());
        assert_eq!(a.human_review, HumanReview::Pending);
        assert_eq!(a.next(), Next::Wait(vec![Wait::HumanReview]));
        let clean = Assessment::of(&snap(status("clean", "success"), vec![], vec![]), &none, now());
        assert_eq!(clean.next(), Next::Clear);
    }

    #[test]
    fn the_review_is_clean_only_with_nothing_to_do_and_nothing_to_wait_for_but_a_person() {
        let none = PrReadinessSettings::default();
        let a = |s: &str, checks: &str| Assessment::of(&snap(status(s, checks), vec![], vec![]), &none, now());
        assert!(a("blocked", "success").review_clean(), "only a person is missing");
        assert!(a("clean", "success").review_clean());
        assert!(!a("unstable", "failure").review_clean(), "failing checks are work");
        assert!(!a("blocked", "pending").review_clean(), "running checks are a wait");
    }

    fn review(author: &str, at: &str, state: &str) -> tod_store::github::PrReview {
        tod_store::github::PrReview {
            id: None,
            author_kind: None,
            author: Some(author.into()),
            submitted_at: at.into(),
            state: state.into(),
            body: String::new(),
        }
    }

    /// A blocked pull request whose head was committed at 10:00.
    fn reviewed(head_at: &str, reviews: Vec<tod_store::github::PrReview>) -> Assessment {
        let mut s = snap(status("blocked", "success"), vec![], vec![]);
        s.status.head_committed_at = Some(head_at.into());
        s.reviews = reviews;
        Assessment::of(&s, &PrReadinessSettings::default(), now())
    }

    #[test]
    fn the_assessment_carries_the_requested_reviewers() {
        let mut s = snap(status("blocked", "success"), vec![], vec![]);
        s.status.reviewers = vec!["maria".into(), "acme/core".into()];
        let a = Assessment::of(&s, &PrReadinessSettings::default(), now());
        assert_eq!(a.requested_reviewers, vec!["maria", "acme/core"]);
        let none = Assessment::of(&snap(status("blocked", "success"), vec![], vec![]), &PrReadinessSettings::default(), now());
        assert!(none.requested_reviewers.is_empty());
    }

    #[test]
    fn an_approval_ends_the_wait_and_a_bot_or_comment_does_not_count() {
        let approved = reviewed("2026-01-01T10:00:00Z", vec![review("alice", "2026-01-01T11:00:00Z", "APPROVED")]);
        assert_eq!(approved.human_review, HumanReview::Approved);
        assert_eq!(approved.next(), Next::Clear);
        let not_a_person = reviewed(
            "2026-01-01T10:00:00Z",
            vec![
                review("greptile-apps[bot]", "2026-01-01T11:00:00Z", "APPROVED"),
                review("alice", "2026-01-01T11:30:00Z", "COMMENTED"),
            ],
        );
        assert_eq!(not_a_person.human_review, HumanReview::Pending);
        assert_eq!(not_a_person.next(), Next::Wait(vec![Wait::HumanReview]));
    }

    #[test]
    fn requested_changes_are_work_until_something_is_pushed_then_a_wait() {
        let asked = reviewed("2026-01-01T10:00:00Z", vec![review("alice", "2026-01-01T11:00:00Z", "CHANGES_REQUESTED")]);
        assert_eq!(asked.human_review, HumanReview::ChangesRequested { unaddressed: true });
        assert_eq!(asked.work(), vec![Work::ChangesRequested]);
        let answered = reviewed("2026-01-01T11:30:00Z", vec![review("alice", "2026-01-01T11:00:00Z", "CHANGES_REQUESTED")]);
        assert_eq!(answered.human_review, HumanReview::ChangesRequested { unaddressed: false });
        assert_eq!(answered.next(), Next::Wait(vec![Wait::HumanReview]));
    }

    #[test]
    fn a_later_review_replaces_an_earlier_one_by_the_same_person() {
        let flipped = reviewed(
            "2026-01-01T10:00:00Z",
            vec![
                review("alice", "2026-01-01T11:00:00Z", "CHANGES_REQUESTED"),
                review("alice", "2026-01-01T11:30:00Z", "APPROVED"),
            ],
        );
        assert_eq!(flipped.human_review, HumanReview::Approved);
        let dismissed = reviewed("2026-01-01T10:00:00Z", vec![review("alice", "2026-01-01T11:00:00Z", "DISMISSED")]);
        assert_eq!(dismissed.human_review, HumanReview::Pending);
        let split = reviewed(
            "2026-01-01T10:00:00Z",
            vec![
                review("alice", "2026-01-01T11:00:00Z", "APPROVED"),
                review("bob", "2026-01-01T11:10:00Z", "CHANGES_REQUESTED"),
            ],
        );
        assert!(matches!(split.human_review, HumanReview::ChangesRequested { .. }));
    }

    #[test]
    fn rounds_on_a_thread_are_its_exchanges() {
        let t = thread("t", false, &["please fix", "fixed in abc", "still wrong", "fixed again", "no"]);
        let none = PrReadinessSettings::default();
        let a = Assessment::of(&snap(status("blocked", "success"), vec![t], vec![]), &none, now());
        assert_eq!(a.open_threads[0].rounds, 2);
        assert!(a.stuck_thread(3).is_none());
        assert_eq!(a.stuck_thread(2).map(|t| t.id.as_str()), Some("t"));
    }

    #[test]
    fn merged_is_merged() {
        let mut st = status("clean", "success");
        st.merged = true;
        let a = Assessment::of(&snap(st, vec![thread("t", false, &["x"])], vec![]), &settings(), now());
        assert_eq!(a.next(), Next::Merged);
    }
}

/// Where the babysitter reads a pull request from and posts to: GitHub, or a
/// fake in tests ([`set_feed_override`]).
pub trait PrFeed: Send + Sync {
    fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<PrSnapshot, String>;
    /// Read only the pull request status when the caller does not need review
    /// conversations. A supplied snapshot can also answer this question.
    fn status(&self, pr: &tod_store::github::NodePr) -> Result<PrStatus, String> {
        self.snapshot(pr).map(|snapshot| snapshot.status)
    }
    fn reviews(
        &self,
        pr: &tod_store::github::NodePr,
    ) -> Result<Vec<tod_store::github::PrReview>, String> {
        self.snapshot(pr).map(|snapshot| snapshot.reviews)
    }
    /// The pull request's title and merge: what `crate::release_watch` looks
    /// for in a release's notes. Unsupported unless a feed says otherwise.
    fn merge(&self, _pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrMerge, String> {
        Err("this feed does not read merges".to_string())
    }
    /// The published releases of the pull request's repository, newest first,
    /// back to the pull request's merge.
    fn releases(&self, _pr: &tod_store::github::NodePr, _merge: &tod_store::github::PrMerge) -> Result<Vec<tod_store::github::Release>, String> {
        Err("this feed does not read releases".to_string())
    }
    fn deployment_carrying(
        &self,
        _pr: &tod_store::github::NodePr,
        _merge: &tod_store::github::PrMerge,
    ) -> Result<Option<tod_store::github::ProductionDeploy>, String> {
        Err("this feed does not read production deploys".to_string())
    }
    /// The pull request's review threads as they are now, never cached: what
    /// a review just posted became.
    fn threads(&self, pr: &tod_store::github::NodePr) -> Result<Vec<tod_store::github::ReviewThread>, String> {
        self.snapshot(pr).map(|s| s.threads)
    }
    /// The files the pull request changes, with their patches: the lines a
    /// review comment can be put on.
    fn changed_files(&self, _pr: &tod_store::github::NodePr) -> Result<Vec<tod_store::github::PrFile>, String> {
        Err("this feed does not read changed files".to_string())
    }
    /// Whether the pull request's own change against `base` is the same at
    /// `reviewed` as at `head` (`head` only merges the base in), so a review
    /// of `reviewed` still covers `head`. `Err` when that cannot be told.
    fn same_change(
        &self,
        _pr: &tod_store::github::NodePr,
        _base: &str,
        _reviewed: &str,
        _head: &str,
    ) -> Result<bool, String> {
        Err("this feed does not compare commits".to_string())
    }
    /// The repository's recent pull requests and who spoke on them, for
    /// [`reviews_drafts`]. A feed with no such history says none, which counts
    /// as "no evidence the bot skips drafts".
    ///
    /// `pool` is every repository tod has pull requests in: a review bot is one
    /// GitHub App with one configuration for its owner, so the history of the
    /// owner's other repositories counts too.
    fn recent_prs(
        &self,
        _pr: &tod_store::github::NodePr,
        _pool: &[(String, String)],
    ) -> Result<Vec<tod_store::github::RecentPr>, String> {
        Ok(Vec::new())
    }
    /// The pull requests from `branch` of `owner/repo` into it, in any state,
    /// most recently updated first: how a node's pull request is found when
    /// its link never reached this machine ([`crate::pr_discovery`]). A feed
    /// with no such listing says none.
    fn branch_prs(
        &self,
        _owner: &str,
        _repo: &str,
        _branch: &str,
    ) -> Result<Vec<tod_store::github::PullSummary>, String> {
        Ok(Vec::new())
    }
    /// The branches of the pull request's repository that start with
    /// `prefix` and have no pull request in any state. A feed with no such
    /// listing says none.
    fn branches_without_pr(&self, _pr: &tod_store::github::NodePr, _prefix: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// Rerun one failed GitHub Actions job by its id, as the "Re-run job"
    /// button does: tod's answer to an infrastructure failure, with no agent.
    fn rerun_job(&self, _pr: &tod_store::github::NodePr, _job_id: i64) -> Result<(), String> {
        Err("this feed does not rerun jobs".to_string())
    }
    /// Post a top-level comment on the pull request (the ask for a bot's
    /// review, `PrReviewBotSettings::ask`).
    fn post_comment(&self, _pr: &tod_store::github::NodePr, _body: &str) -> Result<(), String> {
        Err("this feed does not post comments".to_string())
    }
    /// Post tod's own code review of `post.commit_id` (`crate::pr_draft_review`).
    fn post_review(&self, _pr: &tod_store::github::NodePr, _post: &ReviewPost) -> Result<(), String> {
        Err("this feed does not post reviews".to_string())
    }
    /// The GitHub login tod acts as: what tod's own reviews are posted under,
    /// so they can be told from a person's. An error is never a guess.
    fn viewer_login(&self) -> Result<String, String> {
        Err("this feed does not say which account it acts as".to_string())
    }

    /// The commit the pull request's head is at now, read fresh (never from
    /// the snapshot cache): what `crate::pr_pushes` compares around each
    /// agent turn. `None` when GitHub names no head.
    fn pushed_head(&self, pr: &tod_store::github::NodePr) -> Result<Option<String>, String> {
        forget_snapshot(pr);
        self.snapshot(pr).map(|s| s.status.head_sha)
    }
    /// Merge the base branch into the pull request's branch on GitHub, as its
    /// "Update branch" button does: how tod brings a branch that is only
    /// behind up to date, with no agent (`Autopilot::update_branches`).
    ///
    /// A conflict with the base is [`BaseMerge::Conflict`], not an error: it is
    /// the agent's work, never a failure to read GitHub.
    fn update_branch(&self, _pr: &tod_store::github::NodePr) -> Result<BaseMerge, String> {
        Err("this feed does not update branches".to_string())
    }
}

/// What GitHub answered when asked to merge a pull request's base into it
/// ([`PrFeed::update_branch`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaseMerge {
    /// GitHub accepted it and is making the merge commit.
    Merged,
    /// The base and the branch conflict (GitHub's words): agent work.
    Conflict(String),
}

/// Pull requests whose update with their base was refused as a conflict, each
/// with the head it was refused at. The snapshot may not show the conflict
/// (a draft reports `draft`, `mergeable` may be unknown), so every reader of
/// the pull request reads this too ([`assess`]); a new head (the agent's merge)
/// no longer matches, and GitHub is not asked again for the same head.
static BASE_CONFLICTS: std::sync::Mutex<Vec<(String, Option<String>)>> = std::sync::Mutex::new(Vec::new());

/// Records that GitHub refused to merge the base into `pr` at `head` because
/// they conflict.
pub fn record_base_conflict(pr: &tod_store::github::NodePr, head: Option<&str>) {
    let mut all = BASE_CONFLICTS.lock().unwrap_or_else(|e| e.into_inner());
    let key = snapshot_key(pr);
    all.retain(|(k, _)| *k != key);
    all.push((key, head.map(str::to_string)));
    forget_snapshot(pr);
}

/// Whether `pr` at `head` was refused as a conflict ([`record_base_conflict`]).
pub fn base_conflict_recorded(pr: &tod_store::github::NodePr, head: Option<&str>) -> bool {
    let key = snapshot_key(pr);
    BASE_CONFLICTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|(k, h)| *k == key && h.as_deref() == head)
}

/// What tod's own review of a pull request posts: one review with `body` as
/// its text and a comment on each of `lines`, and a file-level thread for
/// each of `files`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviewPost {
    pub commit_id: String,
    pub body: String,
    pub lines: Vec<tod_store::github::LineComment>,
    /// `(path, body)`.
    pub files: Vec<(String, String)>,
}

/// [`PrFeed`] over the GitHub API, with the credentials the app itself uses.
pub struct GithubFeed(pub tod_store::github::Github);

impl PrFeed for GithubFeed {
    fn status(&self, pr: &tod_store::github::NodePr) -> Result<PrStatus, String> {
        self.0
            .get_pr_status(&pr.owner, &pr.repo, pr.pr_number)
            .map_err(|err| err.to_string())
    }

    fn reviews(
        &self,
        pr: &tod_store::github::NodePr,
    ) -> Result<Vec<tod_store::github::PrReview>, String> {
        self.0
            .list_reviews(&pr.owner, &pr.repo, pr.pr_number)
            .map_err(|err| err.to_string())
    }

    fn viewer_login(&self) -> Result<String, String> {
        self.0.viewer_login_cached().map_err(|err| err.to_string())
    }

    fn pushed_head(&self, pr: &tod_store::github::NodePr) -> Result<Option<String>, String> {
        self.0.pr_head_sha(&pr.owner, &pr.repo, pr.pr_number).map_err(|err| err.to_string())
    }

    fn merge(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrMerge, String> {
        self.0.get_pr_merge(&pr.owner, &pr.repo, pr.pr_number).map_err(|err| err.to_string())
    }

    fn releases(
        &self,
        pr: &tod_store::github::NodePr,
        merge: &tod_store::github::PrMerge,
    ) -> Result<Vec<tod_store::github::Release>, String> {
        self.0.list_releases(&pr.owner, &pr.repo, merge.merged_at.as_deref()).map_err(|err| err.to_string())
    }

    fn deployment_carrying(
        &self,
        pr: &tod_store::github::NodePr,
        merge: &tod_store::github::PrMerge,
    ) -> Result<Option<tod_store::github::ProductionDeploy>, String> {
        self.0.deployment_carrying(pr, merge).map_err(|err| err.to_string())
    }

    fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<PrSnapshot, String> {
        cached_snapshot(&self.0, pr).map_err(|err| err.to_string())
    }

    fn threads(&self, pr: &tod_store::github::NodePr) -> Result<Vec<tod_store::github::ReviewThread>, String> {
        self.0.list_review_threads(&pr.owner, &pr.repo, pr.pr_number).map_err(|err| err.to_string())
    }

    fn rerun_job(&self, pr: &tod_store::github::NodePr, job_id: i64) -> Result<(), String> {
        self.0.rerun_job(&pr.owner, &pr.repo, job_id).map_err(|err| err.to_string())
    }

    fn update_branch(&self, pr: &tod_store::github::NodePr) -> Result<BaseMerge, String> {
        match self.0.update_pr_branch(&pr.owner, &pr.repo, pr.pr_number) {
            Ok(()) => Ok(BaseMerge::Merged),
            Err(tod_store::github::GithubError::MergeConflict(why)) => Ok(BaseMerge::Conflict(why)),
            Err(err) => Err(err.to_string()),
        }
    }

    fn branch_prs(&self, owner: &str, repo: &str, branch: &str) -> Result<Vec<tod_store::github::PullSummary>, String> {
        self.0
            .list_branch_prs(&tod_store::github::GithubRepo { owner: owner.to_string(), repo: repo.to_string() }, branch)
            .map_err(|err| format!("listing the pull requests of {owner}/{repo} from {branch}: {err}"))
    }

    fn changed_files(&self, pr: &tod_store::github::NodePr) -> Result<Vec<tod_store::github::PrFile>, String> {
        self.0.list_pr_files(&pr.owner, &pr.repo, pr.pr_number).map_err(|err| err.to_string())
    }

    fn same_change(
        &self,
        pr: &tod_store::github::NodePr,
        base: &str,
        reviewed: &str,
        head: &str,
    ) -> Result<bool, String> {
        // The commits are immutable and so is the base's tip (named by sha, not
        // by the branch, which moves): asked once.
        let base_sha = self
            .0
            .branch_sha(&pr.owner, &pr.repo, base)
            .map_err(|err| format!("resolving base branch {base} to compare the bot's review with the head: {err}"))?;
        let base = base_sha.as_str();
        static ANSWERS: std::sync::Mutex<Option<std::collections::HashMap<String, bool>>> = std::sync::Mutex::new(None);
        let key = format!("{}/{}|{base}|{reviewed}|{head}", pr.owner, pr.repo);
        if let Some(known) = ANSWERS.lock().unwrap().as_ref().and_then(|m| m.get(&key)) {
            return Ok(*known);
        }
        let same = self
            .0
            .same_change(&pr.owner, &pr.repo, base, reviewed, head)
            .map_err(|err| format!("comparing {reviewed} with {head} to see whether the bot's review still covers the head: {err}"))?;
        let mut answers = ANSWERS.lock().unwrap();
        let map = answers.get_or_insert_with(Default::default);
        if map.len() > 512 {
            map.clear();
        }
        map.insert(key, same);
        Ok(same)
    }

    fn recent_prs(
        &self,
        pr: &tod_store::github::NodePr,
        pool: &[(String, String)],
    ) -> Result<Vec<tod_store::github::RecentPr>, String> {
        static CACHE: std::sync::Mutex<
            Option<std::collections::HashMap<String, (std::time::Instant, Vec<tod_store::github::RecentPr>)>>,
        > = std::sync::Mutex::new(None);
        // This pull request's repository, then the owner's other repositories
        // tod has pull requests in, each read once per `RECENT_TTL`.
        let mut repos: Vec<(String, String)> = vec![(pr.owner.clone(), pr.repo.clone())];
        for (owner, repo) in pool {
            if owner.eq_ignore_ascii_case(&pr.owner) && !repos.iter().any(|(_, r)| r.eq_ignore_ascii_case(repo)) {
                repos.push((owner.clone(), repo.clone()));
            }
        }
        let mut all = Vec::new();
        for (owner, repo) in repos {
            let key = format!("{owner}/{repo}").to_ascii_lowercase();
            let cached = CACHE
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|m| m.get(&key))
                .filter(|(at, _)| at.elapsed() < RECENT_TTL)
                .map(|(_, prs)| prs.clone());
            let prs = match cached {
                Some(prs) => prs,
                None => {
                    let prs = self.0.recent_pr_activity(&owner, &repo).map_err(|err| {
                        format!("reading {owner}/{repo}'s recent pull requests to see whether a review bot reviews drafts: {err}")
                    })?;
                    CACHE
                        .lock()
                        .unwrap()
                        .get_or_insert_with(Default::default)
                        .insert(key, (std::time::Instant::now(), prs.clone()));
                    prs
                }
            };
            all.extend(prs);
        }
        Ok(all)
    }

    fn branches_without_pr(&self, pr: &tod_store::github::NodePr, prefix: &str) -> Result<Vec<String>, String> {
        let repo = tod_store::github::GithubRepo { owner: pr.owner.clone(), repo: pr.repo.clone() };
        let branches = self
            .0
            .list_branches_with_prefix(&repo, prefix)
            .map_err(|err| format!("listing {}/{}'s branches starting with {prefix}: {err}", pr.owner, pr.repo))?;
        let mut bare = Vec::new();
        for branch in branches {
            let prs = self
                .0
                .list_branch_prs(&repo, &branch)
                .map_err(|err| format!("looking for pull requests from {}/{}'s branch {branch}: {err}", pr.owner, pr.repo))?;
            if prs.is_empty() {
                bare.push(branch);
            }
        }
        Ok(bare)
    }

    fn post_comment(&self, pr: &tod_store::github::NodePr, body: &str) -> Result<(), String> {
        self.0
            .post_issue_comment(&pr.owner, &pr.repo, pr.pr_number, body)
            .map_err(|err| format!("posting the comment on {}: {err}", pr.url))
    }

    fn post_review(&self, pr: &tod_store::github::NodePr, post: &ReviewPost) -> Result<(), String> {
        self.0
            .post_review(&pr.owner, &pr.repo, pr.pr_number, &post.commit_id, &post.body, &post.lines)
            .map_err(|err| format!("posting the review: {err}"))?;
        for (path, body) in &post.files {
            self.0
                .post_file_comment(&pr.owner, &pr.repo, pr.pr_number, &post.commit_id, path, body)
                .map_err(|err| format!("posting the comment on {path}: {err}"))?;
        }
        Ok(())
    }
}

thread_local! {
    static FEED_OVERRIDE: std::cell::RefCell<Option<std::sync::Arc<dyn PrFeed>>> =
        const { std::cell::RefCell::new(None) };
}

/// Replaces GitHub with `feed` for callers on this thread (tests, which run
/// the autopilot synchronously). `None` puts GitHub back.
pub fn set_feed_override(feed: Option<std::sync::Arc<dyn PrFeed>>) {
    FEED_OVERRIDE.with(|cell| *cell.borrow_mut() = feed);
}

/// The override set on this thread, for a thread started from it (a local
/// run) to carry on with.
pub fn feed_override() -> Option<std::sync::Arc<dyn PrFeed>> {
    FEED_OVERRIDE.with(|cell| cell.borrow().clone())
}

/// The feed for the app whose data lives at `data_root`: the override, else
/// GitHub with the stored credentials; `None` without any.
pub fn feed_for(data_root: &std::path::Path) -> Option<std::sync::Arc<dyn PrFeed>> {
    if let Some(feed) = FEED_OVERRIDE.with(|cell| cell.borrow().clone()) {
        return Some(feed);
    }
    let store = tod_store::credentials::CredentialStore::from_data_root(data_root);
    let auth = tod_store::credentials::resolve_github_auth(&store)?;
    Some(std::sync::Arc::new(GithubFeed(tod_store::github::Github::new(auth))))
}

/// The project's readiness settings for `node`: the bots the user told it
/// to go on without ([`crate::bot_silence`]) are left out.
pub fn settings_for_node(
    fleet: &tod_store::fleet::FleetStore,
    node: uuid::Uuid,
    data_root: &std::path::Path,
) -> anyhow::Result<PrReadinessSettings> {
    let settings = settings_at(data_root)?;
    Ok(fleet.read(|conn| crate::bot_silence::settings_for_node(conn, node, settings))?)
}

/// The project's readiness settings. A settings file that cannot be read or
/// fails validation is an error naming it, never "no bots". Private on
/// purpose: it knows nothing of a bot the user waived, so every reader goes
/// through [`settings_for_node`].
fn settings_at(data_root: &std::path::Path) -> anyhow::Result<PrReadinessSettings> {
    tod_store::TodSettings::load(&tod_store::TodPaths::at(data_root))
        .map(|settings| settings.pr_readiness)
        .map_err(|err| anyhow::anyhow!("the project's settings cannot be used for the pull request: {err:#}"))
}

/// Why a pull request's own review cannot be tied to its head, when it
/// cannot: with a bot to ask or waive and the own review in play, GitHub gave
/// no head commit. An error to report, never a wait that no review can end.
pub fn own_review_head_missing(snapshot: &PrSnapshot, settings: &PrReadinessSettings) -> Option<String> {
    let own = &settings.own_review;
    (!settings.bots.is_empty()
        && own.enabled
        && (own.in_draft || own.in_review)
        && !snapshot.status.merged
        && snapshot.status.head_sha.is_none())
    .then(|| "GitHub gave no head commit, so which head tod's own review covers cannot be told".to_string())
}

/// When the node's pull request agent last took a turn, if it has.
pub fn agent_answered_at(
    fleet: &tod_store::fleet::FleetStore,
    node: uuid::Uuid,
) -> anyhow::Result<Option<DateTime<Utc>>> {
    use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind, TurnRole};
    fleet.read(|conn| {
        let repo = ConversationRepo::new(conn);
        let Some(conversation) = repo.latest_for_focus_with_protocol(Focus::Node(node), ProtocolKind::Pr)? else {
            return Ok(None);
        };
        Ok(repo
            .turns(conversation.id)?
            .iter()
            .filter(|t| t.role == TurnRole::Agent)
            .map(|t| t.created_at)
            .max()
            .and_then(DateTime::from_timestamp_millis))
    })
    .map_err(Into::into)
}

/// One linked pull request as it stands now.
#[derive(Debug, Clone)]
pub struct LivePr {
    pub pr: tod_store::github::NodePr,
    pub draft: bool,
    pub assessment: Assessment,
    /// Head commit and open threads: changes when a turn did something.
    pub fingerprint: String,
    /// The head commit's SHA, when GitHub said.
    pub head_sha: Option<String>,
    /// Every review thread, open or not.
    pub threads: Vec<tod_store::github::ReviewThread>,
    /// The branch it merges into, when GitHub said.
    pub base_ref: Option<String>,
}

/// `owner/repo#number`: how a pull request is named in a status line.
pub fn pr_label(pr: &tod_store::github::NodePr) -> String {
    format!("{}/{}#{}", pr.owner, pr.repo, pr.pr_number)
}

impl LivePr {
    /// Where the pull request stands, in words: `merged`, `draft`, or the
    /// people's review (`approved`, `awaiting review`, `changes requested`),
    /// then anything else it is waiting for.
    pub fn status(&self) -> String {
        if self.assessment.merged {
            return "merged".to_string();
        }
        let mut parts = vec![if self.draft {
            "draft"
        } else {
            match self.assessment.human_review {
                HumanReview::Approved => "approved",
                HumanReview::Pending => "awaiting review",
                HumanReview::ChangesRequested { .. } => "changes requested",
            }
        }
        .to_string()];
        for wait in self.assessment.waits() {
            match wait {
                Wait::BotReview { bot, .. } => parts.push(format!("waiting for {bot} review")),
                Wait::OwnReview { bot } => parts.push(format!("waiting for tod's own review before {bot} is asked")),
                Wait::ChecksRunning => parts.push("checks running".to_string()),
                Wait::GitHub | Wait::HumanReview => {}
            }
        }
        if !self.assessment.unanswered_review_comments().is_empty() {
            parts.push("review comments to answer".to_string());
        }
        for fallback in &self.assessment.fallbacks {
            parts.push(fallback.note());
        }
        for skipped in &self.assessment.draft_skipped {
            parts.push(skipped.note());
        }
        parts.join(", ")
    }
}

/// Every linked pull request, read and assessed. `Err` says why one could
/// not be read (no credentials, GitHub down): the caller leaves that to the
/// gate, which reports it.
pub fn live(
    feed: &dyn PrFeed,
    prs: &[tod_store::github::NodePr],
    settings: &PrReadinessSettings,
) -> Result<Vec<LivePr>, String> {
    live_answered(feed, prs, settings, None)
}

/// `snapshot` of `pr` assessed against `settings`, comparing the commit a bot
/// last reviewed with the head through `feed` (so a head that only merges the
/// base in is still covered by the review). The one place every reader of a
/// pull request's readiness (the gate's criteria, the babysitter, the PR
/// actions) decides "the bot's review is current"; none calls
/// [`Assessment::of`] with a comparison it cannot make.
pub fn assess(
    feed: &dyn PrFeed,
    pr: &tod_store::github::NodePr,
    snapshot: &PrSnapshot,
    settings: &PrReadinessSettings,
    now: DateTime<Utc>,
) -> Result<Assessment, String> {
    let base = snapshot.status.base_ref.clone();
    let detected;
    let settings = if snapshot.status.draft && !snapshot.status.merged {
        // Which bots skip drafts, found from the repository's history for
        // those the settings leave open. A failed read is the assessment's
        // error, never "reviews drafts".
        let open: Vec<(&PrReviewBotSettings, &'static ReviewBot)> = settings
            .bots
            .iter()
            .filter(|b| b.reviews_drafts.is_none())
            .filter_map(|b| builtin_bot(&b.name).map(|bot| (b, bot)))
            .collect();
        let history = if open.is_empty() { Vec::new() } else { feed.recent_prs(pr, &settings.known_repos)? };
        let mut with_blind = settings.clone();
        for (configured, bot) in open {
            // This draft's own asks count as evidence at once: asked and
            // unanswered, it need not be hours old first.
            let markers = ask_markers(configured);
            let mut asked_at: Option<DateTime<Utc>> = None;
            for c in snapshot.comments.iter().filter(|c| is_ask(&c.body, &markers)) {
                let at = parse_time_strict(&c.created_at, &format!("{}: a comment's created_at", pr.url))?;
                asked_at = Some(asked_at.map_or(at, |a| a.min(at)));
            }
            let own = OwnDraft { repo: format!("{}/{}", pr.owner, pr.repo), number: pr.pr_number, asked_at };
            if !reviews_drafts(&history, bot, now, Some(&own))? {
                with_blind.draft_blind.push(configured.name.to_ascii_lowercase());
            }
        }
        detected = with_blind;
        &detected
    } else {
        settings
    };
    Assessment::of_with(snapshot, settings, now, &mut |reviewed, head| {
        let base = base.as_deref().ok_or_else(|| {
            format!("{}: the base branch is unknown, so the bot's review of {reviewed} cannot be compared with head {head}", pr.url)
        })?;
        feed.same_change(pr, base, reviewed, head).map_err(|err| format!("{}: {err}", pr.url))
    })
    .map(|assessment| assessment.with_unrelated(&pr_label(pr), &settings.unrelated_checks))
    .map(|mut assessment| {
        // GitHub refused to merge the base in at this head: a conflict, even
        // where the snapshot does not show one yet.
        if !assessment.merged && base_conflict_recorded(pr, assessment.head_sha.as_deref()) {
            assessment.mergeable = Some(false);
        }
        assessment
    })
}

/// How long a repository's recent pull requests are reused.
const RECENT_TTL: std::time::Duration = std::time::Duration::from_secs(30 * 60);
/// Pull requests older than this say nothing about how the bot reviews now.
const DRAFT_HISTORY_DAYS: i64 = 14;
/// A draft younger than this may simply not have been reached yet.
const DRAFT_MIN_AGE_HOURS: i64 = 2;
/// Drafts the bot passed over, with no review of a draft since, that show it
/// does not review them.
const DRAFT_EVIDENCE: usize = 3;

/// The pull request being assessed, as evidence for [`reviews_drafts`].
#[derive(Debug, Clone)]
pub struct OwnDraft {
    /// `owner/repo`.
    pub repo: String,
    pub number: i64,
    /// When the bot was first asked for a review of it, if it was.
    pub asked_at: Option<DateTime<Utc>>,
}

/// Whether `pr` was a draft at `at`, from its ready/convert-to-draft events
/// (replayed from the state they imply before the first one), else its state now.
fn draft_at(pr: &tod_store::github::RecentPr, at: DateTime<Utc>) -> Result<bool, String> {
    let mut state = match pr.ready_events.first() {
        Some((_, to_draft)) => !*to_draft,
        None => return Ok(pr.draft),
    };
    for (when, to_draft) in &pr.ready_events {
        if parse_time_strict(when, &format!("{}#{}: a ready/draft event's time", pr.repo, pr.number))? <= at {
            state = *to_draft;
        }
    }
    Ok(state)
}

/// Whether `bot` reviews pull requests that are drafts, from recent pull
/// requests (`history`, as [`PrFeed::recent_prs`] reads them: the repository's
/// and the owner's other repositories', since the bot is one app with one
/// configuration for its owner). The rule, in `doc/lifecycle/pr-readiness.md`:
/// let D be the latest time the bot spoke on a pull request **while it was a
/// draft** (from its ready/convert-to-draft events). The bot is taken not to
/// review drafts when **at least three** pull requests that are drafts now,
/// opened after D within the last 14 days, got nothing from it (and are over
/// two hours old, unless `own` is one of them and was asked for a review at
/// least two hours ago), **and** it has spoken on a ready pull request after D
/// and within the last 14 days (so it is alive, and only drafts are skipped).
/// Anything less leaves it as reviewing drafts.
pub fn reviews_drafts(
    history: &[tod_store::github::RecentPr],
    bot: &ReviewBot,
    now: DateTime<Utc>,
    own: Option<&OwnDraft>,
) -> Result<bool, String> {
    let window = now - chrono::Duration::days(DRAFT_HISTORY_DAYS);
    let settled = now - chrono::Duration::hours(DRAFT_MIN_AGE_HOURS);
    let spoke = |p: &tod_store::github::RecentPr| -> Result<Vec<DateTime<Utc>>, String> {
        p.activity
            .iter()
            .filter(|(who, _)| bot.is_author(who))
            .map(|(_, at)| parse_time_strict(at, &format!("{}#{}: an activity time", p.repo, p.number)))
            .collect()
    };
    let mut last_on_draft: Option<DateTime<Utc>> = None;
    let mut ready_activity: Vec<DateTime<Utc>> = Vec::new();
    let mut silent_on: Vec<&tod_store::github::RecentPr> = Vec::new();
    for p in history {
        let times = spoke(p)?;
        if p.draft && times.is_empty() {
            silent_on.push(p);
        }
        for at in times {
            if draft_at(p, at)? {
                last_on_draft = last_on_draft.max(Some(at));
            } else {
                ready_activity.push(at);
            }
        }
    }
    let after = |at: DateTime<Utc>| last_on_draft.is_none_or(|d| at > d);
    let alive = ready_activity.iter().any(|at| after(*at) && *at >= window);
    let mut passed_over = 0;
    for p in silent_on {
        let created = parse_time_strict(&p.created_at, &format!("{}#{}: created_at", p.repo, p.number))?;
        let is_own = own.is_some_and(|o| o.number == p.number && o.repo.eq_ignore_ascii_case(&p.repo));
        let old_enough = created <= settled || (is_own && own.and_then(|o| o.asked_at).is_some_and(|a| a <= settled));
        if created >= window && after(created) && old_enough {
            passed_over += 1;
        }
    }
    Ok(!(alive && passed_over >= DRAFT_EVIDENCE))
}

/// [`live`], with reviews up to `answered_at` counted as answered (see
/// [`agent_answered_at`]).
pub fn live_answered(
    feed: &dyn PrFeed,
    prs: &[tod_store::github::NodePr],
    settings: &PrReadinessSettings,
    answered_at: Option<DateTime<Utc>>,
) -> Result<Vec<LivePr>, String> {
    let now = Utc::now();
    prs.iter()
        .map(|pr| {
            let snapshot = feed.snapshot(pr).map_err(|err| format!("{}: {err}", pr.url))?;
            let assessment = assess(feed, pr, &snapshot, settings, now)?.answered_through(answered_at);
            if let Some(why) = assessment.head_time_missing().or_else(|| own_review_head_missing(&snapshot, settings)) {
                return Err(format!("{}: {why}", pr.url));
            }
            let mut open: Vec<&str> = assessment.open_threads.iter().map(|t| t.id.as_str()).collect();
            open.sort_unstable();
            let fingerprint = format!(
                "{}|{}|{}|{}",
                snapshot.status.head_sha.as_deref().unwrap_or(""),
                snapshot.status.mergeable_state.as_deref().unwrap_or(""),
                snapshot.comments.len(),
                open.join(",")
            );
            Ok(LivePr {
                pr: pr.clone(),
                draft: snapshot.status.draft,
                assessment,
                fingerprint,
                head_sha: snapshot.status.head_sha.clone(),
                threads: snapshot.threads.clone(),
                base_ref: snapshot.status.base_ref.clone(),
            })
        })
        .collect()
}

/// The start every branch the node pushed shares: its own branch up to and
/// including its ticket (`task/TOD-142` of `task/TOD-142-fix-login`, which a
/// prerequisite branch `task/TOD-142-mirror-images` shares), else the whole
/// branch. `None` when the node has no branch yet.
pub fn pushed_branch_prefix(branch: &str, ticket: Option<&str>) -> Option<String> {
    let branch = branch.trim();
    if branch.is_empty() {
        return None;
    }
    if let Some(ticket) = ticket.map(str::trim).filter(|t| !t.is_empty())
        && let Some(at) = branch.to_ascii_lowercase().find(&ticket.to_ascii_lowercase())
    {
        return Some(branch[..at + ticket.len()].to_string());
    }
    Some(branch.to_string())
}

/// The node's [`pushed_branch_prefix`], from its resolved Files branch and ticket.
pub fn node_branch_prefix(conn: &rusqlite::Connection, node_id: uuid::Uuid) -> anyhow::Result<Option<String>> {
    let Some(files) = tod_store::fleet::node_actions::resolve_files_for_node(conn, &node_id.to_string())? else {
        return Ok(None);
    };
    let Some(branch) = files.branch() else {
        return Ok(None);
    };
    let ticket: Option<String> = rusqlite::OptionalExtension::optional(conn.query_row(
        "SELECT ticket FROM node_fields WHERE node_id = ?1",
        rusqlite::params![node_id.as_bytes().to_vec()],
        |row| row.get::<_, Option<String>>(0),
    ))?
    .flatten();
    Ok(pushed_branch_prefix(branch, ticket.as_deref()))
}

/// The branches other nodes record as their own, and this node's own: never
/// ones this node owes a pull request for.
pub fn branches_of_other_nodes(
    conn: &rusqlite::Connection,
    node_id: uuid::Uuid,
) -> anyhow::Result<std::collections::HashSet<String>> {
    let mut stmt =
        conn.prepare("SELECT branch FROM node_fields WHERE branch IS NOT NULL AND branch != '' AND node_id != ?1")?;
    let rows = stmt.query_map(rusqlite::params![node_id.as_bytes().to_vec()], |row| row.get::<_, String>(0))?;
    let mut set: std::collections::HashSet<String> = rows.collect::<Result<_, _>>()?;
    // Its own branch is what its linked pull requests are from.
    if let Some(own) = tod_store::fleet::node_actions::resolve_files_for_node(conn, &node_id.to_string())?
        .and_then(|f| f.branch().map(str::to_string))
    {
        set.insert(own);
    }
    Ok(set)
}

/// Whether `branch`, found by the string prefix `prefix`, is the same ticket's:
/// a prefix ending in a digit (`task/ENG-3129`) does not take a branch that
/// goes on with another digit (`task/ENG-31290-x`, another ticket).
pub fn within_prefix(prefix: &str, branch: &str) -> bool {
    let Some(rest) = branch.strip_prefix(prefix) else {
        return false;
    };
    !(prefix.ends_with(|c: char| c.is_ascii_digit()) && rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// Every branch the node pushed (in the repository of each of `prs`, those
/// starting with `prefix`, on the same ticket, and not recorded as another
/// node's: `others`) that has no pull request, as `(repository, branch)`.
pub fn unlinked_branches(
    feed: &dyn PrFeed,
    prs: &[tod_store::github::NodePr],
    prefix: &str,
    others: &std::collections::HashSet<String>,
) -> Result<Vec<(String, String)>, String> {
    let mut seen: Vec<(String, String)> = Vec::new();
    let mut out = Vec::new();
    for pr in prs {
        let key = (pr.owner.to_ascii_lowercase(), pr.repo.to_ascii_lowercase());
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        for branch in feed.branches_without_pr(pr, prefix)? {
            if within_prefix(prefix, &branch) && !others.contains(&branch) {
                out.push((format!("{}/{}", pr.owner, pr.repo), branch));
            }
        }
    }
    Ok(out)
}

/// Names the branches of `unlinked` on `live`: each repository's go on the
/// first pull request in it, so the agent is told once.
pub fn attach_unlinked_branches(live: &mut [LivePr], unlinked: &[(String, String)]) {
    for (repo, branch) in unlinked {
        if let Some(p) = live.iter_mut().find(|p| format!("{}/{}", p.pr.owner, p.pr.repo).eq_ignore_ascii_case(repo)) {
            p.assessment.unlinked_branches.push(format!("{repo}:{branch}"));
        }
    }
}

/// What the babysitter does next across `prs`: the first work, else the
/// waits together, else clear; merged only when every one is.
pub fn overall(prs: &[LivePr]) -> Next {
    if prs.iter().all(|p| p.assessment.merged) {
        return Next::Merged;
    }
    let mut work = Vec::new();
    let mut waits = Vec::new();
    for p in prs {
        match p.assessment.next() {
            Next::Work(w) => work.extend(w),
            Next::Wait(w) => waits.extend(w),
            Next::Merged | Next::Clear => {}
        }
    }
    if !work.is_empty() {
        Next::Work(work)
    } else if !waits.is_empty() {
        Next::Wait(waits)
    } else {
        Next::Clear
    }
}

#[cfg(test)]
mod pushed_branch_tests {
    use super::*;

    #[test]
    fn siblings_share_the_branch_up_to_its_ticket() {
        // ENG-3129: `task/ENG-3129ci-tests-...` and the prerequisite
        // `task/ENG-3129-mirror-postgres-to-ecr` share `task/ENG-3129`.
        assert_eq!(
            pushed_branch_prefix("task/ENG-3129ci-tests-run", Some("ENG-3129")).as_deref(),
            Some("task/ENG-3129")
        );
        assert_eq!(pushed_branch_prefix("task/eng-3129-x", Some("ENG-3129")).as_deref(), Some("task/eng-3129"));
        // No ticket in the branch (or no ticket): the whole branch.
        assert_eq!(pushed_branch_prefix("task/fix-login", None).as_deref(), Some("task/fix-login"));
        assert_eq!(pushed_branch_prefix("task/fix-login", Some("TOD-1")).as_deref(), Some("task/fix-login"));
        assert_eq!(pushed_branch_prefix("  ", Some("TOD-1")), None);
    }

    struct Branches;
    impl PrFeed for Branches {
        fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<PrSnapshot, String> {
            Err("unused".into())
        }
        fn branches_without_pr(&self, pr: &tod_store::github::NodePr, _: &str) -> Result<Vec<String>, String> {
            Ok(vec![format!("task/T-1-in-{}", pr.repo)])
        }
    }

    #[test]
    fn each_repository_is_asked_once_and_the_branch_named_for_the_agent() {
        let prs = [
            tod_store::github::NodePr::new("acme", "app", 1),
            tod_store::github::NodePr::new("acme", "app", 2),
            tod_store::github::NodePr::new("acme", "docs", 3),
        ];
        let found = unlinked_branches(&Branches, &prs, "task/T-1", &Default::default()).unwrap();
        assert_eq!(
            found,
            vec![
                ("acme/app".to_string(), "task/T-1-in-app".to_string()),
                ("acme/docs".to_string(), "task/T-1-in-docs".to_string())
            ]
        );
        let mut assessment = Assessment::of(
            &PrSnapshot { status: Default::default(), threads: vec![], comments: vec![], reviews: vec![] },
            &PrReadinessSettings::default(),
            Utc::now(),
        );
        assert!(assessment.work().iter().all(|w| !matches!(w, Work::BranchesWithoutPr(_))));
        assessment.unlinked_branches = vec!["acme/app:task/T-1-in-app".into()];
        let work = assessment.work();
        assert_eq!(work[0], Work::BranchesWithoutPr(vec!["acme/app:task/T-1-in-app".into()]));
        assert!(!work[0].is_feedback() && work[0].agent_can_fix());
        let text = render_work("acme/app#1", &assessment);
        assert!(text.contains("acme/app:task/T-1-in-app") && text.contains("no pull request"), "{text}");
    }

    struct Listing(Vec<&'static str>);
    impl PrFeed for Listing {
        fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<PrSnapshot, String> {
            Err("unused".into())
        }
        fn branches_without_pr(&self, _: &tod_store::github::NodePr, _: &str) -> Result<Vec<String>, String> {
            Ok(self.0.iter().map(|b| b.to_string()).collect())
        }
    }

    /// Another ticket sharing the digits' start, and another node's own
    /// branch, are not this node's pushed branches.
    #[test]
    fn other_tickets_and_other_nodes_branches_are_not_this_nodes() {
        let feed = Listing(vec![
            "task/ENG-3129",
            "task/ENG-31290-x",
            "task/ENG-31291-x",
            "task/ENG-3129ci-y",
            "task/ENG-3129-mirror",
            "task/ENG-3129-other-node",
        ]);
        let prs = [tod_store::github::NodePr::new("acme", "app", 1)];
        let others: std::collections::HashSet<String> = ["task/ENG-3129-other-node".to_string()].into();
        let found: Vec<String> = unlinked_branches(&feed, &prs, "task/ENG-3129", &others)
            .unwrap()
            .into_iter()
            .map(|(_, b)| b)
            .collect();
        // The node's own branch is in `others` too, as the store reports it.
        assert_eq!(found, ["task/ENG-3129", "task/ENG-3129ci-y", "task/ENG-3129-mirror"]);
        let mut with_own = others.clone();
        with_own.insert("task/ENG-3129".into());
        let found: Vec<String> =
            unlinked_branches(&feed, &prs, "task/ENG-3129", &with_own).unwrap().into_iter().map(|(_, b)| b).collect();
        assert_eq!(found, ["task/ENG-3129ci-y", "task/ENG-3129-mirror"]);
    }
}
