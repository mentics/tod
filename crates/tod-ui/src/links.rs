//! Linear ticket ids and pull requests in the app's text, as links the operating system opens
//! (`tod_core::ref_links` says which text is one). [`text`] draws any title
//! or value that may name a ticket; [`crate::markdown`] does the same for prose.

use tod_core::ref_links::{self, RefLinks};
use zgx::{compose::prelude::*, theme::tok};

use crate::markdown::Run;

/// `span` as a link to `url`.
pub fn link(span: TextSpan, url: &str) -> TextSpan {
    span.href(url.to_string()).text_color(tok::ACCENT)
}

/// `runs` with each ticket id and pull request a run of its own, beside its
/// URL (a written web link keeps its own). A run that leads to code is left
/// alone.
pub fn split(runs: &[Run], links: &RefLinks) -> Vec<(Run, Option<String>)> {
    let mut out = Vec::new();
    for run in runs {
        if run.href.is_some() {
            out.push((run.clone(), run.href.clone()));
            continue;
        }
        let found = if run.target.is_none() { links.find(&run.text) } else { Vec::new() };
        let mut from = 0;
        for (at, url) in found {
            if at.start > from {
                out.push((Run { text: run.text[from..at.start].into(), ..run.clone() }, None));
            }
            from = at.end;
            out.push((Run { text: run.text[at].into(), ..run.clone() }, Some(url)));
        }
        if from < run.text.len() || run.text.is_empty() {
            out.push((Run { text: run.text[from..].into(), ..run.clone() }, None));
        }
    }
    out
}

/// `words` with its ticket ids and pull requests linked. Style it as a `text`.
pub fn text(words: impl Into<String>) -> RichTextView {
    let run = Run { text: words.into(), ..Run::default() };
    let spans = split(std::slice::from_ref(&run), &ref_links::current()).into_iter().map(|(run, url)| {
        let span = text_span(run.text);
        match url {
            Some(url) => link(span, &url),
            None => span,
        }
    });
    rich_text().children(spans.collect::<Vec<_>>())
}
