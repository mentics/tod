//! Where a conversation panel's data comes from and its messages go. The
//! panel knows only this: point it at another source, and it shows that one.

use tod_agent::{AgentPlatform, RunId};
use tod_core::chat::{
    Overview, Page, Provider,
    changes::{Ask, Outcome},
};
use tod_core::chat::images::Picture;
use tod_store::{
    chats::{Live, QueueOp, Send},
    conversation::TurnAttachment,
};
use uuid::Uuid;

use super::About;
use crate::collection::draft::Pending;

/// Every read and write leaves the UI thread at once.
pub(crate) trait Source {
    /// `conversation` about `about`, or its latest.
    fn page(&self, about: About, conversation: Option<Uuid>, live: Vec<Live>) -> Pending<Page>;
    /// Every item's mark, and what a chat can run on.
    fn overview(&self, live: Vec<Live>) -> Pending<Overview>;
    /// Send a message. Answers once it is on its way, not when it is replied to.
    /// `true` when the agent is still replying there, and the message is queued.
    fn send(&self, send: Send) -> Pending<bool>;
    fn queue(&self, conversation: Uuid, op: QueueOp) -> Pending<()>;
    /// Keep `pictures` for a message to `conversation` (`tod_core::chat::images`).
    fn attach(&self, conversation: Uuid, pictures: Vec<Picture>) -> Pending<Vec<TurnAttachment>>;
    /// The folder attachments are kept under.
    fn root(&self) -> std::path::PathBuf;
    /// Answers after `time`.
    fn after(&self, time: std::time::Duration) -> Pending<()>;
    fn stop(&self, conversation: Uuid) -> Pending<()>;
    /// Let go of the agent's session, for a terminal to go on with.
    fn release(&self, conversation: Uuid) -> Pending<()>;
    fn respond(&self, conversation: Uuid, run: RunId, option: String) -> Pending<()>;
    fn seen(&self, conversation: Uuid, seq: i64) -> Pending<()>;
    /// Reverse changes a conversation made (`tod_core::chat::changes::reverse`).
    fn reverse(&self, conversation: Uuid, actions: Vec<i64>, confirmed: Option<Ask>) -> Pending<Outcome>;
    /// Keep a page to give when it is read again (the smoke test's).
    fn hold(&self, _: About, _: &Page) {}
    /// Why nothing can be sent here, when nothing can.
    fn closed(&self) -> Option<String>;
}

/// Conversations held in memory: the smoke test's, which has no data root.
#[derive(Default)]
pub(crate) struct Memory(pub std::cell::RefCell<std::collections::HashMap<Uuid, Page>>);

fn done<T: 'static>(result: Result<T, String>) -> Pending<T> {
    Box::pin(std::future::ready(result))
}

fn attach(root: &std::path::Path, conversation: Uuid, pictures: Vec<Picture>) -> Result<Vec<TurnAttachment>, String> {
    pictures
        .into_iter()
        .map(|picture| tod_core::chat::images::attach(root, conversation, picture).map_err(|error| format!("{error:#}.")))
        .collect()
}

const NO_ROOT: &str = "This window has no data root, so no agent can run.";

impl Source for Memory {
    fn page(&self, about: About, _: Option<Uuid>, _: Vec<Live>) -> Pending<Page> {
        done(
            self.0
                .borrow()
                .get(&about.node)
                .cloned()
                .ok_or_else(|| "This item is no longer available.".into()),
        )
    }
    fn overview(&self, _: Vec<Live>) -> Pending<Overview> {
        done(Ok(Overview {
            marks: Default::default(),
            providers: [AgentPlatform::Claude, AgentPlatform::OpenAi]
                .map(|platform| Provider {
                    platform,
                    models: Vec::new(),
                    efforts: Vec::new(),
                    default_model: "default".into(),
                    default_effort: String::new(),
                })
                .into(),
        }))
    }
    fn send(&self, _: Send) -> Pending<bool> {
        done(Err(NO_ROOT.into()))
    }
    fn queue(&self, _: Uuid, _: QueueOp) -> Pending<()> {
        done(Err(NO_ROOT.into()))
    }
    fn attach(&self, conversation: Uuid, pictures: Vec<Picture>) -> Pending<Vec<TurnAttachment>> {
        done(attach(&self.root(), conversation, pictures))
    }
    /// The smoke test removes it.
    fn root(&self) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("tod-chat-smoke-{}", std::process::id()))
    }
    fn after(&self, _: std::time::Duration) -> Pending<()> {
        done(Err(NO_ROOT.into()))
    }
    fn stop(&self, _: Uuid) -> Pending<()> {
        done(Err(NO_ROOT.into()))
    }
    fn release(&self, _: Uuid) -> Pending<()> {
        done(Ok(()))
    }
    fn respond(&self, _: Uuid, _: RunId, _: String) -> Pending<()> {
        done(Err(NO_ROOT.into()))
    }
    fn seen(&self, _: Uuid, _: i64) -> Pending<()> {
        done(Ok(()))
    }
    fn hold(&self, about: About, page: &Page) {
        self.0.borrow_mut().insert(about.node, page.clone());
    }
    /// The first change of several to be reversed is asked about.
    fn reverse(&self, conversation: Uuid, actions: Vec<i64>, confirmed: Option<Ask>) -> Pending<Outcome> {
        let mut pages = self.0.borrow_mut();
        let Some(chat) = pages.values_mut().filter_map(|page| page.chat.as_mut()).find(|chat| chat.id == conversation) else {
            return done(Err(NO_ROOT.into()));
        };
        let mine = |change: &&mut tod_core::chat::changes::Change| change.actions.iter().any(|id| actions.contains(id));
        if actions.len() > 1 && confirmed.is_none() {
            let changed_since = chat.changes.iter_mut().filter(mine).take(1).map(|change| change.clone()).collect();
            return done(Ok(Outcome::Confirm(Ask { changed_since, ..Default::default() })));
        }
        for change in chat.changes.iter_mut().filter(mine) {
            change.reversed = !change.reversed;
        }
        done(Ok(Outcome::Reversed))
    }
    fn closed(&self) -> Option<String> {
        None
    }
}

#[cfg(feature = "live")]
mod data_root {
    use super::*;
    use crate::{
        collection::draft::joined,
        live::{Backend, read_only, refuse_write},
    };
    use tod_agentd_client::remote::DaemonWriter;
    use tod_store::{
        chats::Op,
        interview::{ACTOR_USER, InterviewCommand},
    };

    /// The data root's conversations, which `tod-agentd` runs.
    impl Source for Backend {
        fn page(&self, about: About, conversation: Option<Uuid>, live: Vec<Live>) -> Pending<Page> {
            joined(self.with_store(move |fleet, root| {
                tod_core::chat::page(fleet, root, about.node, about.request, conversation, &live)
                    .map_err(|error| format!("Could not read the conversation. {error:#}"))
            }))
        }
        fn overview(&self, live: Vec<Live>) -> Pending<Overview> {
            joined(self.with_store(move |fleet, root| {
                tod_core::chat::overview(fleet, root, &live)
                    .map_err(|error| format!("Could not read the conversations. {error:#}"))
            }))
        }
        fn send(&self, send: Send) -> Pending<bool> {
            joined(self.with_store(move |_, root| {
                refuse_write("A message to an agent")?;
                DaemonWriter::new(root, None)
                    .chat_send(send.clone())
                    .map_err(|error| format!("Could not send the message. {error:#}"))
            }))
        }
        fn queue(&self, conversation: Uuid, op: QueueOp) -> Pending<()> {
            joined(self.with_store(move |_, root| {
                refuse_write("Changing the queued messages")?;
                DaemonWriter::new(root, None)
                    .chat_queue(conversation, op.clone())
                    .map_err(|error| format!("Could not change the queued messages. {error:#}"))
            }))
        }
        fn attach(&self, conversation: Uuid, pictures: Vec<Picture>) -> Pending<Vec<TurnAttachment>> {
            let pictures = std::sync::Mutex::new(pictures);
            joined(self.with_store(move |_, root| {
                refuse_write("Attaching an image")?;
                let pictures = std::mem::take(&mut *pictures.lock().unwrap_or_else(|e| e.into_inner()));
                attach(root, conversation, pictures)
            }))
        }
        fn root(&self) -> std::path::PathBuf {
            Backend::root(self).to_path_buf()
        }
        fn after(&self, time: std::time::Duration) -> Pending<()> {
            joined(self.after(time))
        }
        fn stop(&self, conversation: Uuid) -> Pending<()> {
            joined(self.with_store(move |_, root| {
                refuse_write("Stopping the reply")?;
                DaemonWriter::new(root, None)
                    .chat_cancel(conversation)
                    .map_err(|error| format!("Could not stop the reply. {error:#}"))
            }))
        }
        fn release(&self, conversation: Uuid) -> Pending<()> {
            joined(self.with_store(move |_, root| {
                refuse_write("Continuing in a terminal")?;
                DaemonWriter::new(root, None)
                    .chat_release(conversation)
                    .map_err(|error| format!("Could not continue in a terminal: {error:#}."))
            }))
        }
        fn respond(&self, conversation: Uuid, run: RunId, option: String) -> Pending<()> {
            joined(self.with_store(move |_, root| {
                refuse_write("The answer")?;
                DaemonWriter::new(root, None)
                    .chat_respond(conversation, run, option.clone())
                    .map_err(|error| format!("Could not answer the agent. {error:#}"))
            }))
        }
        fn seen(&self, conversation: Uuid, seq: i64) -> Pending<()> {
            joined(self.with_store(move |fleet, _| {
                refuse_write("Marking the conversation seen")?;
                fleet
                    .interview(
                        ACTOR_USER,
                        InterviewCommand::Chats(Op::Seen { conversation, seq }),
                    )
                    .map(|_| ())
                    .map_err(|error| format!("Could not mark the conversation seen. {error:#}"))
            }))
        }
        fn reverse(&self, conversation: Uuid, actions: Vec<i64>, confirmed: Option<Ask>) -> Pending<Outcome> {
            joined(self.with_store(move |fleet, _| {
                refuse_write("Reversing the change")?;
                tod_core::chat::changes::reverse(fleet, conversation, &actions, confirmed.as_ref())
                    .map_err(|error| format!("Could not reverse it: {error:#}."))
            }))
        }
        fn closed(&self) -> Option<String> {
            read_only().then(|| "This window is read-only (--read-only): the conversation can be read, not continued.".into())
        }
    }
}
