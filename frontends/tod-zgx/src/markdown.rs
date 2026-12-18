//! Markdown as selectable text, for what agents write (a request's question,
//! what it found, the requirements it touches). The conversation draws its
//! replies in the Luau chat panel (`chat/ds/markdown`); the Rust panels use
//! this small renderer: paragraphs, headings, bullet and numbered lists,
//! fenced code, and the inline marks bold, emphasis, code and links. Raw
//! marks are never shown.

use zgx::{compose::prelude::*, theme::tok};

/// One run of inline text and how it is marked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading(Vec<Run>),
    Paragraph(Vec<Run>),
    /// A list item: its marker (`•` or `1.`) and its text.
    Item(String, Vec<Run>),
    Code(String),
}

/// The blocks of `source`.
pub fn parse(source: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut paragraph: Vec<String> = Vec::new();
    let mut lines = source.lines().peekable();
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
            blocks.push(Block::Item(marker, inline(rest)));
        } else {
            paragraph.push(trimmed.to_string());
        }
    }
    flush(&mut paragraph, &mut blocks);
    blocks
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
                    runs.extend(inline(&chars[open + 1..close].iter().collect::<String>()));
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

fn spans(runs: &[Run], size: f32, weight: u16) -> Vec<TextSpan> {
    runs.iter()
        .map(|run| {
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
            span
        })
        .collect()
}

/// `source` as selectable, wrapping text of `size` and `weight`. `id` names
/// the block for the inspect socket (parts get `-<n>` after it).
pub fn view(source: &str, id: &str, size: f32, weight: u16) -> View {
    let blocks = parse(source);
    if blocks.len() == 1
        && let Block::Paragraph(runs) = &blocks[0]
    {
        return rich_text().id(id).selectable(true).w_full().min_w(0.).text_wrap(true).children(spans(runs, size, weight)).into();
    }
    let mut out = column().w_full().min_w(0.).gap(6.).id(id);
    for (n, block) in blocks.iter().enumerate() {
        let part = format!("{id}-{n}");
        out = out.child(match block {
            Block::Paragraph(runs) => {
                rich_text().id(part).selectable(true).w_full().min_w(0.).text_wrap(true).children(spans(runs, size, weight)).into()
            }
            Block::Heading(runs) => rich_text().id(part).selectable(true).w_full().min_w(0.).text_wrap(true).children(spans(runs, size, 600)).into(),
            Block::Item(marker, runs) => row()
                .w_full()
                .gap(6.)
                .items_start()
                .child(text(marker.clone()).min_w(14.).text_size(size).text_color(tok::TEXT_TERTIARY))
                .child(
                    rich_text()
                        .id(part)
                        .selectable(true)
                        .grow()
                        .min_w(0.)
                        .text_wrap(true)
                        .children(spans(runs, size, weight)),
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
                .selectable(true),
        });
    }
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fences_and_marks_do_not_show() {
        let blocks = parse("Need a key\n\n```\nexport A=1\n```\n\n**Tried**\n\n- one\n- `two`");
        assert_eq!(blocks[1], Block::Code("export A=1".into()));
        let Block::Paragraph(runs) = &blocks[2] else { panic!() };
        assert_eq!(plain(runs), "Tried");
        assert!(runs[0].bold);
        assert_eq!(blocks[3], Block::Item("•".into(), vec![Run { text: "one".into(), ..Run::default() }]));
        let Block::Item(_, runs) = &blocks[4] else { panic!() };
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
}
