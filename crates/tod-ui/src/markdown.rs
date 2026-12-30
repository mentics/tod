//! Markdown as selectable text, for what agents write (a request's question,
//! what it found, the requirements it touches). The conversation draws its
//! replies in the Luau chat panel (`chat/ds/markdown`); the Rust panels use
//! this small renderer: paragraphs, headings, bullet and numbered lists,
//! fenced code, and the inline marks bold, emphasis, code and links. Raw
//! marks are never shown. A long paragraph written with no structure at all
//! is shown as its first sentence with the rest as bullets ([`outline`]).
//! [`view`] is the one way the Rust panels draw prose someone wrote: use it
//! rather than a plain `text` for any body, description, or reason.

use zgx::{compose::prelude::*, theme::tok};

/// One run of inline text and how it is marked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    /// The code it names (`path:line`, or a link's path), for an [`Opener`].
    pub target: Option<String>,
    /// The web page a written link names.
    pub href: Option<String>,
}

/// Opens the code a reference in the text names.
pub type Opener = std::rc::Rc<dyn Fn(&str)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading(Vec<Run>),
    Paragraph(Vec<Run>),
    /// A list item: its depth, its marker (`•` or `1.`) and its text.
    Item(usize, String, Vec<Run>),
    Code(String),
}

/// The blocks of `source`.
pub fn parse(source: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut paragraph: Vec<String> = Vec::new();
    let mut lines = source.lines().peekable();
    // The indents of the lists that are open, outermost first.
    let mut indents: Vec<usize> = Vec::new();
    let flush = |paragraph: &mut Vec<String>, blocks: &mut Vec<Block>| {
        if !paragraph.is_empty() {
            blocks.push(Block::Paragraph(inline(&paragraph.join(" "))));
            paragraph.clear();
        }
    };
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if let Some(fence) = fence_of(trimmed) {
            flush(&mut paragraph, &mut blocks);
            let mut code = Vec::new();
            for next in lines.by_ref() {
                if next.trim().starts_with(&fence) && next.trim().chars().all(|c| c == '`' || c == '~') {
                    break;
                }
                code.push(next);
            }
            blocks.push(Block::Code(code.join("\n")));
        } else if trimmed.is_empty() {
            flush(&mut paragraph, &mut blocks);
        } else if let Some(heading) = trimmed.strip_prefix('#').map(|rest| rest.trim_start_matches('#')) {
            flush(&mut paragraph, &mut blocks);
            blocks.push(Block::Heading(inline(heading.trim())));
        } else if let Some((marker, rest)) = list_marker(trimmed) {
            flush(&mut paragraph, &mut blocks);
            let indent = line.len() - line.trim_start().len();
            if !matches!(blocks.last(), Some(Block::Item(..))) {
                indents.clear();
            }
            while indents.last().is_some_and(|open| *open > indent) {
                indents.pop();
            }
            if indents.last().is_none_or(|open| *open < indent) {
                indents.push(indent);
            }
            blocks.push(Block::Item(indents.len() - 1, marker, inline(rest)));
        } else if let Some(Block::Item(_, _, runs)) = blocks.last_mut()
            && paragraph.is_empty()
            && line.starts_with([' ', '\t'])
        {
            // A list item's text carried onto an indented line.
            runs.push(Run { text: " ".into(), ..Run::default() });
            runs.extend(inline(trimmed));
        } else {
            paragraph.push(trimmed.to_string());
        }
    }
    flush(&mut paragraph, &mut blocks);
    blocks
}

/// A paragraph at least this long is broken up.
const LONG: usize = 240;

/// `blocks`, with a source that is one long paragraph (nothing to scan: text
/// written before agents were asked for structure) shown as its first sentence
/// and then a bullet for each further one. The words are not changed.
pub fn outline(blocks: Vec<Block>) -> Vec<Block> {
    let [Block::Paragraph(runs)] = blocks.as_slice() else { return blocks };
    if plain(runs).chars().count() < LONG {
        return blocks;
    }
    let mut parts = sentences(runs);
    if parts.len() < 3 {
        return blocks;
    }
    let rest = parts.split_off(1);
    parts
        .into_iter()
        .map(Block::Paragraph)
        .chain(rest.into_iter().map(|part| Block::Item(0, "•".into(), part)))
        .collect()
}

/// `runs` cut after each sentence or `;` clause, never inside code or brackets.
fn sentences(runs: &[Run]) -> Vec<Vec<Run>> {
    let mut parts = vec![Vec::new()];
    let mut depth = 0usize;
    for run in runs {
        if run.code {
            parts.last_mut().expect("one part").push(run.clone());
            continue;
        }
        let chars: Vec<(usize, char)> = run.text.char_indices().collect();
        let mut from = 0;
        for (n, &(at, c)) in chars.iter().enumerate() {
            match c {
                '(' | '[' => depth += 1,
                ')' | ']' => depth = depth.saturating_sub(1),
                '.' | '?' | '!' | ';' if depth == 0 && chars.get(n + 1).is_some_and(|next| next.1 == ' ') => {
                    let word = run.text[..at].rsplit([' ', '(']).next().unwrap_or("").to_lowercase();
                    let abbreviated = c == '.' && matches!(word.as_str(), "e.g" | "i.e" | "vs" | "etc" | "cf" | "approx");
                    if !abbreviated {
                        let text = run.text[from..=at].trim().to_string();
                        parts.last_mut().expect("one part").push(Run { text, ..run.clone() });
                        parts.push(Vec::new());
                        from = at + 1;
                    }
                }
                _ => {}
            }
        }
        let tail = &run.text[from..];
        let tail = if parts.last().is_some_and(Vec::is_empty) { tail.trim_start() } else { tail };
        if !tail.is_empty() {
            parts.last_mut().expect("one part").push(Run { text: tail.to_string(), ..run.clone() });
        }
    }
    parts.retain(|part| !part.is_empty());
    parts
}

/// The fence (three or more backticks or tildes) a line opens, with any
/// language name after it dropped.
fn fence_of(line: &str) -> Option<String> {
    let mark = line.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let count = line.chars().take_while(|c| *c == mark).count();
    (count >= 3).then(|| mark.to_string().repeat(count))
}

fn list_marker(line: &str) -> Option<(String, &str)> {
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(bullet) {
            return Some(("•".into(), rest.trim_start()));
        }
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && digits <= 3 {
        let rest = &line[digits..];
        if let Some(rest) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some((format!("{}.", &line[..digits]), rest.trim_start()));
        }
    }
    None
}

/// Inline marks: `**bold**`, `*em*`/`_em_`, `` `code` ``, `[text](url)`
/// (shown as its text); an unmatched mark is left as written.
pub fn inline(text: &str) -> Vec<Run> {
    let chars: Vec<char> = text.chars().collect();
    let mut runs: Vec<Run> = Vec::new();
    let mut plain = String::new();
    let push = |runs: &mut Vec<Run>, plain: &mut String| {
        if !plain.is_empty() {
            runs.push(Run { text: std::mem::take(plain), ..Run::default() });
        }
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let find = |from: usize, pattern: &[char]| -> Option<usize> {
            (from..chars.len().saturating_sub(pattern.len() - 1)).find(|&j| chars[j..].starts_with(pattern))
        };
        if c == '`' {
            let ticks = chars[i..].iter().take_while(|c| **c == '`').count();
            let pattern = vec!['`'; ticks];
            if let Some(end) = find(i + ticks, &pattern) {
                push(&mut runs, &mut plain);
                runs.push(Run { text: chars[i + ticks..end].iter().collect::<String>().trim().to_string(), code: true, ..Run::default() });
                i = end + ticks;
                continue;
            }
        } else if (c == '*' || c == '_') && chars.get(i + 1) == Some(&c) && chars.get(i + 2).is_some_and(|n| !n.is_whitespace()) {
            if let Some(end) = find(i + 2, &[c, c]) {
                push(&mut runs, &mut plain);
                for mut run in inline(&chars[i + 2..end].iter().collect::<String>()) {
                    run.bold = true;
                    runs.push(run);
                }
                i = end + 2;
                continue;
            }
        } else if (c == '*' || c == '_')
            && chars.get(i + 1).is_some_and(|n| !n.is_whitespace() && *n != c)
            && (c == '*' || i == 0 || !chars[i - 1].is_alphanumeric())
        {
            if let Some(end) = find(i + 1, &[c]).filter(|&e| !chars[e - 1].is_whitespace()) {
                push(&mut runs, &mut plain);
                for mut run in inline(&chars[i + 1..end].iter().collect::<String>()) {
                    run.italic = true;
                    runs.push(run);
                }
                i = end + 1;
                continue;
            }
        } else if c == '[' || (c == '!' && chars.get(i + 1) == Some(&'[')) {
            let open = if c == '!' { i + 1 } else { i };
            if let Some(close) = find(open + 1, &[']']).filter(|&j| chars.get(j + 1) == Some(&'(')) {
                if let Some(end) = find(close + 2, &[')']) {
                    push(&mut runs, &mut plain);
                    let to: String = chars[close + 2..end].iter().collect();
                    let web = to.trim().trim_start_matches('<').trim_end_matches('>');
                    let web = (web.starts_with("https://") || web.starts_with("http://")).then(|| web.to_string());
                    let to = tod_core::open_work::is_code_target(&to).then(|| to.trim().to_string());
                    runs.extend(
                        inline(&chars[open + 1..close].iter().collect::<String>()).into_iter().map(|run| Run { target: to.clone(), href: web.clone(), ..run }),
                    );
                    i = end + 1;
                    continue;
                }
            }
        }
        plain.push(c);
        i += 1;
    }
    push(&mut runs, &mut plain);
    runs
}

/// The plain text of `runs`.
pub fn plain(runs: &[Run]) -> String {
    runs.iter().map(|run| run.text.as_str()).collect()
}

/// `runs` with every `path:line` in them a run of its own that names its code.
pub fn with_code_refs(runs: &[Run]) -> Vec<Run> {
    let mut out = Vec::new();
    for run in runs {
        let mut from = 0;
        let refs = if run.target.is_none() { tod_core::open_work::code_refs(&run.text) } else { Vec::new() };
        for at in refs {
            if at.start > from {
                out.push(Run { text: run.text[from..at.start].into(), ..run.clone() });
            }
            let words = run.text[at.clone()].to_string();
            out.push(Run { text: words.clone(), target: Some(words), ..run.clone() });
            from = at.end;
        }
        if from < run.text.len() || run.text.is_empty() {
            out.push(Run { text: run.text[from..].into(), ..run.clone() });
        }
    }
    out
}

fn spans(runs: &[Run], size: f32, weight: u16, open: Option<&Opener>) -> Vec<TextSpan> {
    let runs = if open.is_some() { with_code_refs(runs) } else { runs.to_vec() };
    let links = tod_core::ref_links::current();
    crate::links::split(&runs, &links)
        .iter()
        .map(|(run, url)| {
            let mut span = text_span(run.text.clone()).text_size(size);
            span = span.font_weight(if run.bold { weight.max(600) } else { weight });
            if run.italic {
                span = span.italic(true);
            }
            if run.code {
                span = span
                    .font_family("Geist Mono")
                    .text_size((size - 1.).max(10.))
                    .background(tok::SURFACE_SUNKEN)
                    .padding(3., 0.)
                    .radius(3.);
            }
            if let Some(url) = url {
                span = crate::links::link(span, url);
            }
            if let (Some(open), Some(target)) = (open, &run.target) {
                let (open, target) = (open.clone(), target.clone());
                span = span.text_color(tok::ACCENT).label(format!("Open {target}")).on_click(move || open(&target));
            }
            span
        })
        .collect()
}

/// `source` as selectable, wrapping text of `size` and `weight`. `id` names
/// the block for the inspect socket (parts get `-<n>` after it).
pub fn view(source: &str, id: &str, size: f32, weight: u16) -> View {
    draw(source, id, size, weight, true, None)
}

/// [`view`] with the code it names (`src/a.rs:12`) as links that `open` opens.
pub fn linked(source: &str, id: &str, size: f32, weight: u16, open: Option<Opener>) -> View {
    draw(source, id, size, weight, true, open.as_ref())
}

/// [`view`] without text selection, for text inside something clicked as a
/// whole (a button or a row), which selection would take the click from.
pub fn static_view(source: &str, id: &str, size: f32, weight: u16) -> View {
    draw(source, id, size, weight, false, None)
}

fn draw(source: &str, id: &str, size: f32, weight: u16, selectable: bool, open: Option<&Opener>) -> View {
    let blocks = outline(parse(source));
    if blocks.len() == 1
        && let Block::Paragraph(runs) = &blocks[0]
    {
        let prose = rich_text().id(id).selectable(selectable).w_full().min_w(0.).text_wrap(true).children(spans(runs, size, weight, open));
        return crate::shell::panel_export::with_markdown(source, prose.into());
    }
    let mut out = column().w_full().min_w(0.).gap(6.).id(id);
    for (n, block) in blocks.iter().enumerate() {
        let part = format!("{id}-{n}");
        out = out.child(match block {
            Block::Paragraph(runs) => {
                rich_text().id(part).selectable(selectable).w_full().min_w(0.).text_wrap(true).children(spans(runs, size, weight, open)).into()
            }
            Block::Heading(runs) => rich_text().id(part).selectable(selectable).w_full().min_w(0.).text_wrap(true).children(spans(runs, size, 600, open)).into(),
            Block::Item(depth, marker, runs) => row()
                .w_full()
                .min_w(0.)
                .pl(*depth as f32 * 16.)
                .gap(6.)
                .items_start()
                .child(text(marker.clone()).min_w(14.).text_size(size).text_color(tok::TEXT_TERTIARY))
                .child(
                    rich_text()
                        .id(part)
                        .selectable(selectable)
                        .grow()
                        .min_w(0.)
                        .text_wrap(true)
                        .children(spans(runs, size, weight, open)),
                )
                .into(),
            Block::Code(code) => text(code.clone())
                .id(part)
                .w_full()
                .p(8.)
                .rounded(crate::theme::RADIUS_SM)
                .bg(tok::SURFACE_SUNKEN)
                .font_family("Geist Mono")
                .text_size((size - 1.).max(10.))
                .text_wrap(true)
                .selectable(selectable),
        });
    }
    crate::shell::panel_export::with_markdown(source, out.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_named_in_the_text_is_a_run_of_its_own() {
        let runs = with_code_refs(&inline("see `src/a.rs:12`, src/b.rs:3 and [it](src/c.rs) or [web](https://example.com)"));
        let found: Vec<_> = runs.iter().filter_map(|run| run.target.as_deref()).collect();
        assert_eq!(found, ["src/a.rs:12", "src/b.rs:3", "src/c.rs"]);
        assert_eq!(plain(&runs), "see src/a.rs:12, src/b.rs:3 and it or web");
    }

    #[test]
    fn fences_and_marks_do_not_show() {
        let blocks = parse("Need a key\n\n```\nexport A=1\n```\n\n**Tried**\n\n- one\n- `two`");
        assert_eq!(blocks[1], Block::Code("export A=1".into()));
        let Block::Paragraph(runs) = &blocks[2] else { panic!() };
        assert_eq!(plain(runs), "Tried");
        assert!(runs[0].bold);
        assert_eq!(blocks[3], Block::Item(0, "•".into(), vec![Run { text: "one".into(), ..Run::default() }]));
        let Block::Item(_, _, runs) = &blocks[4] else { panic!() };
        assert!(runs[0].code);
        assert_eq!(runs[0].text, "two");
    }

    #[test]
    fn numbered_lists_and_links() {
        assert_eq!(parse("1. a\n2. b").len(), 2);
        assert_eq!(plain(&inline("see [docs](http://x) and _it_")), "see docs and it");
        assert_eq!(plain(&inline("snake_case_name stays")), "snake_case_name stays");
    }

    #[test]
    fn unmatched_marks_stay_as_written() {
        assert_eq!(plain(&inline("a ** b and 2 * 3")), "a ** b and 2 * 3");
    }

    #[test]
    fn language_after_fence_is_dropped_and_tilde_fences_work() {
        let blocks = parse("```sh\nls\n```\n~~~\nx\n~~~");
        assert_eq!(blocks, vec![Block::Code("ls".into()), Block::Code("x".into())]);
    }

    #[test]
    fn lists_nest_and_carry_over_lines() {
        let blocks = parse("- a\n  - b\n    more\n- c");
        let shown: Vec<_> = blocks
            .iter()
            .map(|block| match block {
                Block::Item(depth, _, runs) => (*depth, plain(runs)),
                _ => panic!(),
            })
            .collect();
        assert_eq!(shown, [(0, "a".into()), (1, "b more".into()), (0, "c".into())]);
    }

    #[test]
    fn a_long_unstructured_paragraph_becomes_a_lead_and_bullets() {
        let long = "The new instance runs alongside the old one (e.g. during a deploy. Or later) and takes the record; \
            the old one is stopped only after `SHOW CLIENTS. Now` reports zero client connections on consecutive polls. \
            pgdog cannot hand over live connections and during shutdown still accepts and then rejects new clients.";
        let blocks = outline(parse(long));
        assert_eq!(blocks.len(), 3, "{blocks:?}");
        let Block::Paragraph(lead) = &blocks[0] else { panic!() };
        assert!(plain(lead).ends_with("takes the record;"));
        let Block::Item(_, _, second) = &blocks[1] else { panic!() };
        assert!(second.iter().any(|run| run.code && run.text == "SHOW CLIENTS. Now"));
        assert_eq!(outline(parse("Short. Still short. Very.")).len(), 1);
    }
}
