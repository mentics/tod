//! `path:line` references in data text, as links: an agent's "see
//! `src/foo.rs:42`" can be clicked wherever a view shows it. The target is the
//! reference itself, which [`tod_store::fleet::CodeLocation::parse`] reads
//! back; `crate::open_work` opens it.

use tod_store::fleet::find_code_refs;

/// Link every code reference in `markdown`, leaving code blocks and existing
/// links alone. An inline code span that is exactly one reference becomes a
/// link around the span.
pub fn linkify_markdown(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut fence: Option<String> = None;
    for line in markdown.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let marker: String = trimmed
            .chars()
            .take_while(|c| *c == '`' || *c == '~')
            .collect();
        if let Some(open) = &fence {
            if marker.len() >= open.len() && marker.starts_with(&open[..1]) {
                fence = None;
            }
            out.push_str(line);
            continue;
        }
        if marker.len() >= 3
            && (marker.chars().all(|c| c == '`') || marker.chars().all(|c| c == '~'))
        {
            fence = Some(marker);
            out.push_str(line);
            continue;
        }
        linkify_markdown_line(line, &mut out);
    }
    out
}

fn linkify_markdown_line(line: &str, out: &mut String) {
    let bytes = line.as_bytes();
    let mut text_start = 0;
    let mut i = 0;
    while i < line.len() {
        match bytes[i] {
            b'`' => {
                let run = line[i..].bytes().take_while(|b| *b == b'`').count();
                let ticks = &line[i..i + run];
                let Some(close) = line[i + run..].find(ticks) else {
                    i += run;
                    continue;
                };
                let content_end = i + run + close;
                let span_end = content_end + run;
                push_linked_text(&line[text_start..i], out);
                let content = &line[i + run..content_end];
                let refs = find_code_refs(content.trim());
                match refs.as_slice() {
                    [(range, _)] if range.len() == content.trim().len() => {
                        out.push('[');
                        out.push_str(&line[i..span_end]);
                        out.push_str("](");
                        out.push_str(content.trim());
                        out.push(')');
                    }
                    _ => out.push_str(&line[i..span_end]),
                }
                i = span_end;
                text_start = i;
            }
            b'[' => {
                // An existing `[text](target)` link is left as written.
                let Some(end) = link_end(line, i) else {
                    i += 1;
                    continue;
                };
                push_linked_text(&line[text_start..i], out);
                out.push_str(&line[i..end]);
                i = end;
                text_start = i;
            }
            b'<' => {
                // An autolink or inline HTML.
                let Some(close) = line[i..].find('>') else {
                    i += 1;
                    continue;
                };
                push_linked_text(&line[text_start..i], out);
                out.push_str(&line[i..i + close + 1]);
                i += close + 1;
                text_start = i;
            }
            _ => i += 1,
        }
    }
    push_linked_text(&line[text_start..], out);
}

/// Where the `[text](target)` link starting at `start` ends, if it is one.
fn link_end(line: &str, start: usize) -> Option<usize> {
    let close = start + line[start..].find("](")?;
    let target_end = close + 2 + line[close + 2..].find(')')?;
    Some(target_end + 1)
}

fn push_linked_text(text: &str, out: &mut String) {
    let mut at = 0;
    for (range, _) in find_code_refs(text) {
        out.push_str(&text[at..range.start]);
        let reference = &text[range.clone()];
        out.push('[');
        out.push_str(reference);
        out.push_str("](");
        out.push_str(reference);
        out.push(')');
        at = range.end;
    }
    out.push_str(&text[at..]);
}

/// `line` as escaped HTML with every code reference linked.
pub fn linkify_html_line(line: &str, escape: impl Fn(&str) -> String) -> String {
    let mut out = String::new();
    let mut at = 0;
    for (range, _) in find_code_refs(line) {
        out.push_str(&escape(&line[at..range.start]));
        let reference = escape(&line[range.clone()]);
        out.push_str("<a href=\"");
        out.push_str(&reference);
        out.push_str("\">");
        out.push_str(&reference);
        out.push_str("</a>");
        at = range.end;
    }
    out.push_str(&escape(&line[at..]));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_references_in_prose() {
        assert_eq!(
            linkify_markdown("See src/foo.rs:42 and a.rs:1:2."),
            "See [src/foo.rs:42](src/foo.rs:42) and [a.rs:1:2](a.rs:1:2)."
        );
    }

    #[test]
    fn links_a_code_span_that_is_one_reference() {
        assert_eq!(
            linkify_markdown("In `src/foo.rs:42`, x"),
            "In [`src/foo.rs:42`](src/foo.rs:42), x"
        );
        assert_eq!(linkify_markdown("`let x = a.rs:3;`"), "`let x = a.rs:3;`");
    }

    #[test]
    fn leaves_code_blocks_and_links_alone() {
        let block = "```\nsrc/foo.rs:42\n```\nafter b.rs:1\n";
        assert_eq!(
            linkify_markdown(block),
            "```\nsrc/foo.rs:42\n```\nafter [b.rs:1](b.rs:1)\n"
        );
        let link = "[the file](src/foo.rs:42) and <https://x.dev/a.rs:1>";
        assert_eq!(linkify_markdown(link), link);
    }

    #[test]
    fn links_references_in_html_lines() {
        let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;");
        assert_eq!(
            linkify_html_line("a < b at x.rs:3", escape),
            "a &lt; b at <a href=\"x.rs:3\">x.rs:3</a>"
        );
    }
}
