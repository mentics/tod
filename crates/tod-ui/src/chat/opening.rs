//! What a conversation opens outside tod: the code its replies name, in the
//! editor, and the conversation itself, in its agent's own command line
//! (`tod_core::open_work`). What it came to shows under the header.

use tod_core::{
    open_work::{self, Failure, Open},
    ref_links::{self, RefLinks},
};
use tokio::sync::mpsc::unbounded_channel;
use zgx::{compose::prelude::*, theme::tok};

use super::Panel;
use crate::{collection::open_work::{Opens, Said}, form};

impl super::Chats {
    /// How code and terminals are opened.
    pub fn set_opens(&self, opens: Opens) {
        *self.0.opens.borrow_mut() = Some(opens);
    }
}

impl Panel {
    /// The page's call: open the code a link in the conversation names.
    pub(super) fn answer_opening(&self) {
        let handle = self.handle();
        self.host.action("chat.open_code", move |target| {
            let (Some(panel), zgx_script::Value::Str(target)) = (handle.panel(), target) else { return };
            let node = panel.shown.with_untracked(|shown| shown.as_ref().map(|shown| shown.ask.about.node));
            if open_work::is_code_target(&target) {
                panel.open_outside(Open::Code { node, target: target.to_string() });
            } else {
                panel.said.set(Some(Said::Failed(Failure { message: format!("{target} names no file."), no_sshd: None })));
            }
        });
    }

    /// Go on with this conversation in its agent's own command line. The
    /// daemon lets go of the agent's session first: two writers would tangle it.
    pub(super) fn continue_in_terminal(&self) {
        if let Some(id) = self.conversation() {
            self.open_outside(Open::Conversation(id));
        }
    }

    fn open_outside(&self, what: Open) {
        if self.said.with_untracked(|said| matches!(said, Some(Said::Step(_)))) {
            return;
        }
        let Some(opens) = self.chats.0.opens.borrow().clone() else { return };
        self.said.set(Some(Said::Step(what.starting().into())));
        let (panel, asked) = (self.clone(), self.conversation());
        self.chats.0.tasks.spawn(async move {
            let result = panel.opened(opens, what).await;
            // (Another conversation may be open by now.)
            if panel.conversation() == asked {
                panel.said.set(Some(result.map_or_else(Said::Failed, Said::Opened)));
            }
        });
    }

    async fn opened(&self, opens: Opens, what: Open) -> Result<String, Failure> {
        let failed = |message| Failure { message, no_sshd: None };
        if let Open::Conversation(id) = what {
            self.chats.0.source.release(id).await.map_err(failed)?;
        }
        let (steps, mut told) = unbounded_channel();
        let mut opening = opens(what, steps);
        loop {
            tokio::select! {
                biased;
                result = &mut opening => break result.unwrap_or_else(|message| Err(failed(message))),
                Some(step) = told.recv() => {
                    self.said.set(Some(Said::Step(step)));
                }
            }
        }
    }

    /// The last word on what was opened.
    pub(super) fn opening_view(&self) -> View {
        let (said, panel) = (self.said.clone(), self.clone());
        switch_or_none(
            move || said.get(),
            move |said, _| {
                let id = panel.id("chat-opened");
                Some(match said? {
                    Said::Step(words) | Said::Opened(words) => form::says(id, words),
                    Said::Failed(failure) => {
                        let install = failure.no_sshd.map(|container| {
                            let panel = panel.clone();
                            row().child(
                                crate::collection::control("Install OpenSSH in the container")
                                    .id(panel.id("chat-install-sshd"))
                                    .on_click(move || panel.open_outside(Open::InstallSshd(container.clone()))),
                            )
                        });
                        column().w_full().gap(6.).child(form::says(id, failure.message).text_color(tok::DANGER)).children(install)
                    }
                })
            },
        )
    }
}

/// `markdown` with every `path:line` in its words or inline code a link, for
/// the page to draw. Code blocks and links stay as they are.
pub(super) fn linked(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut fence: Option<&str> = None;
    let links = ref_links::current();
    for line in markdown.split_inclusive('\n') {
        let start = line.trim_start();
        let mark = ["```", "~~~"].into_iter().find(|mark| start.starts_with(mark));
        match (fence, mark) {
            (None, Some(mark)) => fence = Some(mark),
            (Some(open), Some(mark)) if open == mark => fence = None,
            (None, None) => {
                let mut code = String::new();
                link_line(line, &mut code);
                link_tickets(&code, &links, &mut out);
                continue;
            }
            _ => {}
        }
        out.push_str(line);
    }
    out
}

/// `line` with the ticket ids outside its code spans and links made links.
fn link_tickets(line: &str, links: &RefLinks, out: &mut String) {
    let mut from = 0;
    for (at, url) in links.find(line) {
        let (before, after) = (&line[..at.start], &line[at.end..]);
        let in_code = before.matches('`').count() % 2 == 1;
        let in_target = before.rfind("](").is_some_and(|open| !before[open..].contains(')'));
        let in_label = before.rfind('[').is_some_and(|open| !before[open..].contains(']')) && after.contains(']');
        if in_code || in_target || in_label || before.ends_with('<') {
            continue;
        }
        out.push_str(&line[from..at.start]);
        out.push_str(&format!("[{}](<{url}>)", &line[at.clone()]));
        from = at.end;
    }
    out.push_str(&line[from..]);
}

fn link_line(line: &str, out: &mut String) {
    let refs = open_work::code_refs(line);
    if refs.is_empty() {
        return out.push_str(line);
    }
    let mut from = 0;
    for at in refs {
        // Already a link: its text (`[a.rs:1](…`), its target, or `<a.rs:1>`.
        let (before, after) = (&line[from..at.start], &line[at.end..]);
        let in_target = before.rfind("](").is_some_and(|open| !before[open..].contains(')'));
        let in_label = before.rfind('[').is_some_and(|open| !before[open..].contains(']')) && after.split_once(']').is_some_and(|(label, rest)| !label.contains('[') && rest.starts_with('('));
        if in_target || in_label || before.ends_with('<') || before.ends_with("//") {
            continue;
        }
        let words = &line[at.clone()];
        let ticks = line[..at.start].matches('`').count();
        let (start, end, label) = if ticks % 2 == 0 {
            (at.start, at.end, words.to_string())
        } else if before.ends_with('`') && after.starts_with('`') {
            // The whole of a code span.
            (at.start - 1, at.end + 1, format!("`{words}`"))
        } else {
            continue;
        };
        out.push_str(&line[from..start]);
        out.push_str(&format!("[{label}](<{words}>)"));
        from = end;
    }
    out.push_str(&line[from..]);
}

#[cfg(test)]
mod tests {
    use super::linked;

    #[test]
    fn code_named_in_a_reply_is_a_link_and_code_blocks_and_links_are_not_touched() {
        assert_eq!(
            linked("See src/a.rs:2 and `b/c.rs:10:4`.\n"),
            "See [src/a.rs:2](<src/a.rs:2>) and [`b/c.rs:10:4`](<b/c.rs:10:4>).\n"
        );
        for same in [
            "```\nsrc/a.rs:2\n```\n",
            "[here](src/a.rs:2)",
            "[src/a.rs:2](src/a.rs:2)",
            "`cat src/a.rs:2 now`",
            "at 10:30, nothing",
        ] {
            assert_eq!(linked(same), same);
        }
        assert_eq!(linked("```\na.rs:1\n```\nthen a.rs:1"), "```\na.rs:1\n```\nthen [a.rs:1](<a.rs:1>)");
    }
}
