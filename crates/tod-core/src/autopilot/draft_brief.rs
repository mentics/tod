//! A draft's brief (`tod_store::draft_briefs`, REQ-BLOCKERS-01): once only a
//! person is left on a draft (marking it ready), the PR agent is asked one
//! turn to tell that person what changed at the head they will mark ready.
//! Once per head; a turn that records nothing is noted on the Activity and not
//! asked again for that head.

use super::*;
use tod_store::conversation::{ConversationRepo, Focus};
use tod_store::node_timeline::{KIND_NOTE, TimelineEntry, TimelineRepo};

fn no_brief_title(head: &str) -> String {
    format!("No draft brief for {}", &head[..head.len().min(12)])
}

/// The turn's message.
pub fn message(head: &str) -> String {
    format!(
        "Only a person is left on this draft: they mark it ready. Tell them what changed at its head \
         {head} with `tod-cli pr brief --head {head}` (a summary, and a diagram of the parts it changes). \
         Do nothing else this turn."
    )
}

impl Autopilot {
    pub(super) fn draft_brief_step<A: AgentAccess + ?Sized, H: StepHook + ?Sized>(
        &mut self,
        fleet: &FleetStore,
        agent: &mut A,
        hook: &mut H,
    ) -> Result<Option<Outcome>> {
        let node = self.node;
        let owed = fleet.read(|conn| {
            let Some(push) = tod_store::pr_pushes::PrPushRepo::new(conn).list_for_node(node)?.pop() else {
                return Ok(None);
            };
            if tod_store::draft_briefs::latest(conn, node)?.is_some_and(|b| tod_store::draft_briefs::covers(&b, &push.head)) {
                return Ok(None);
            }
            let title = no_brief_title(&push.head);
            if TimelineRepo::new(conn).list(node)?.iter().any(|n| n.kind == KIND_NOTE && n.title == title) {
                return Ok(None);
            }
            let Some(pr) = ConversationRepo::new(conn).latest_for_focus_with_protocol(Focus::Node(node), ProtocolKind::Pr)? else {
                return Ok(None);
            };
            Ok(Some((push.head, pr.id)))
        })?;
        let Some((head, conversation)) = owed else { return Ok(None) };
        hook.working_on("writing the draft's brief");
        if let Some(outcome) = self.converse_group(fleet, agent, hook, ProtocolKind::Pr, Some((conversation, message(&head))), 0)? {
            return Ok(Some(outcome));
        }
        let written = fleet.read(|conn| {
            Ok(tod_store::draft_briefs::latest(conn, node)?.is_some_and(|b| tod_store::draft_briefs::covers(&b, &head)))
        })?;
        if !written {
            let lifecycle = lifecycle::current_state(fleet, node)?;
            let entry = TimelineEntry::new(
                node,
                KIND_NOTE,
                &lifecycle,
                no_brief_title(&head),
                false,
                "The pull request agent was asked what changed at this head and recorded no brief.".to_string(),
            );
            fleet.enqueue(tod_store::fleet::FleetMutation::RecordTimeline(Box::new(entry)))?;
            fleet.writer().flush()?;
        }
        Ok(None)
    }
}
