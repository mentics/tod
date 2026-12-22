//! The agent turns a runner has in flight on this machine, as a conversation
//! panel follows them: the same [`Live`] a chat streams, so a lifecycle
//! session is read while it runs like any other conversation. (A cloud
//! runner's turn is synced instead: `tod_store::conversation_live`.)

use std::collections::HashMap;

use tod_store::{chats::Live, conversation::Focus};
use uuid::Uuid;

use crate::autopilot::local::RunnerState;

/// The turn each node's runner has in flight.
#[derive(Debug, Default)]
pub struct Turns(HashMap<Uuid, Live>);

impl Turns {
    /// What changed for those who follow the conversations, now that a node's
    /// runner is in `state`: a turn that ended, then the one in flight.
    pub fn take(&mut self, state: &RunnerState) -> Vec<Live> {
        let now = turn(state);
        let before = self.0.get(&state.node);
        if before == now.as_ref() {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(before) = before.filter(|before| now.as_ref().is_none_or(|now| now.conversation != before.conversation)) {
            out.push(Live { running: false, activity: None, parts: Vec::new(), ..before.clone() });
        }
        match now {
            Some(now) => {
                self.0.insert(state.node, now.clone());
                out.push(now);
            }
            None => {
                self.0.remove(&state.node);
            }
        }
        out
    }

    /// Every turn in flight, for one who starts to follow now.
    pub fn current(&self) -> Vec<Live> {
        self.0.values().cloned().collect()
    }
}

fn turn(state: &RunnerState) -> Option<Live> {
    let (status, conversation) = (&state.live.status, state.live.conversation_id?);
    // (Between turns the run may be starting the next one: nothing to read.)
    (state.running && status.running && status.started_at > 0).then(|| Live {
        conversation,
        focus: Focus::Node(state.node),
        running: true,
        started_at: status.started_at,
        activity: status.activity.clone(),
        parts: status.parts.clone(),
        // A runner's permissions are answered where requests are.
        permission: None,
        error: None,
        launch: status.launch.clone(),
        queued: None,
        runner: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{autopilot::local, conversation::ConversationStatus};
    use tod_agent::ReplyPart;

    fn state(node: Uuid, conversation: Option<Uuid>, started_at: i64, said: &str) -> RunnerState {
        RunnerState {
            node,
            running: true,
            pausing: false,
            since: 1,
            live: local::Live {
                conversation_id: conversation,
                status: ConversationStatus {
                    running: conversation.is_some(),
                    started_at,
                    parts: vec![ReplyPart::Text { text: said.into() }],
                    ..Default::default()
                },
                ..Default::default()
            },
            outcome: None,
        }
    }

    #[test]
    fn a_runners_turn_is_followed_until_it_ends() {
        let (node, implement, review) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut turns = Turns::default();
        let [first] = turns.take(&state(node, Some(implement), 5, "On it")).try_into().unwrap();
        assert!(first.running && first.runner);
        assert_eq!((first.conversation, first.started_at), (implement, 5));
        assert_eq!(turns.current(), [first]);
        assert!(turns.take(&state(node, Some(implement), 5, "On it")).is_empty(), "nothing new is not told again");
        assert_eq!(turns.take(&state(node, Some(implement), 5, "On it. Done")).len(), 1);

        // The next session ends the one before it.
        let [ended, next] = turns.take(&state(node, Some(review), 9, "Reading")).try_into().unwrap();
        assert_eq!((ended.conversation, ended.running, ended.parts.len()), (implement, false, 0));
        assert_eq!((next.conversation, next.running), (review, true));

        let [ended] = turns.take(&state(node, None, 0, "")).try_into().unwrap();
        assert_eq!((ended.conversation, ended.running), (review, false));
        assert!(turns.current().is_empty());
    }
}
