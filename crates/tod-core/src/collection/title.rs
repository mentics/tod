//! An item's displayed title as plain text. Titles come from tickets, pull
//! request comments and agent requests, so they carry markdown and HTML
//! (`**Nit:** ...`, `<a href=""><img alt="P1" ...>`, `` `code` ``). Every
//! surface shows the title as one line of plain text, made once here where
//! items are constructed.

/// `raw` as one line of plain text: the first non-empty line, HTML tags gone
/// (an image keeps its alt text), markdown links reduced to their text,
/// emphasis and code marks removed, whitespace collapsed.
pub fn plain_title(raw: &str) -> String {
    let first = raw.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("");
    let first = first.trim_start_matches("```").trim();
    let without_tags = strip_tags(first);
    let without_marks = strip_marks(&without_tags);
    without_marks.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Removes `<...>` tags that look like HTML (a letter, `/` or `!` after `<`),
/// keeping an `<img>`'s `alt` text. A bare `<` (as in `a < b`) stays.
fn strip_tags(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let looks_like_tag = after.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '/' || c == '!');
        let end = after.find('>');
        match (looks_like_tag, end) {
            (true, Some(end)) => {
                let tag = &after[..end];
                if tag.len() >= 3 && tag[..3].eq_ignore_ascii_case("img") && !tag[3..].starts_with(|c: char| c.is_ascii_alphanumeric()) {
                    if let Some(alt) = attribute(tag, "alt") {
                        out.push_str(&alt);
                    }
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push('<');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The value of `name="..."` (or single quotes) in a tag's text.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find(name) {
        let at = from + found;
        from = at + name.len();
        let before_ok = at == 0 || lower.as_bytes()[at - 1].is_ascii_whitespace();
        let tail = tag[at + name.len()..].trim_start();
        if !before_ok || !tail.starts_with('=') {
            continue;
        }
        let value = tail[1..].trim_start();
        let quote = value.chars().next()?;
        if quote == '"' || quote == '\'' {
            let inner = &value[1..];
            return inner.find(quote).map(|end| inner[..end].to_string());
        }
        return Some(value.split_whitespace().next().unwrap_or("").to_string());
    }
    None
}

/// Markdown marks: `[text](url)` becomes `text`, `![alt](url)` becomes `alt`,
/// and `*`, `_` emphasis (only where it wraps words), `~~` and backticks go.
fn strip_marks(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '!' && chars.get(i + 1) == Some(&'[') {
            i += 1;
            continue;
        }
        if c == '[' {
            if let Some((label_end, url_end)) = link_at(&chars, i) {
                out.push_str(&strip_marks(&chars[i + 1..label_end].iter().collect::<String>()));
                i = url_end + 1;
                continue;
            }
        }
        match c {
            '*' => {
                // A multiplication or a lone bullet (`2*3`, `a * b`) is text.
                let before = i.checked_sub(1).map(|j| chars[j]);
                let after = chars.get(i + 1).copied();
                let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
                let space = |c: Option<char>| c.is_some_and(char::is_whitespace);
                if (digit(before) && digit(after)) || (space(before) && space(after)) {
                    out.push('*');
                }
            }
            '`' => {}
            '~' if chars.get(i + 1) == Some(&'~') => i += 1,
            '_' => {
                let before = i.checked_sub(1).map(|j| chars[j]);
                let after = chars.get(i + 1).copied();
                let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
                // An underscore inside a word (`review_finding`) is part of it.
                if word(before) && word(after) {
                    out.push('_');
                }
            }
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

/// For `[label](url)` starting at `open`: the index of `]` and of `)`.
fn link_at(chars: &[char], open: usize) -> Option<(usize, usize)> {
    let close = (open + 1..chars.len()).find(|&j| chars[j] == ']')?;
    if chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let end = (close + 2..chars.len()).find(|&j| chars[j] == ')')?;
    Some((close, end))
}

#[cfg(test)]
mod tests {
    use super::plain_title;

    #[test]
    fn emphasis_and_code_marks_go() {
        assert_eq!(plain_title("**Nit:** The PR needs `foo_bar` and _more_"), "Nit: The PR needs foo_bar and more");
        assert_eq!(plain_title("A `review_finding` request"), "A review_finding request");
        assert_eq!(plain_title("~~old~~ new"), "old new");
    }

    #[test]
    fn html_is_stripped_and_image_alt_kept() {
        assert_eq!(
            plain_title(r#"<a href=""><img alt="P1" src="https://x/y.svg"></a> Fix the thing"#),
            "P1 Fix the thing"
        );
        assert_eq!(plain_title("<b>bold</b> <br/> text"), "bold text");
    }

    #[test]
    fn links_keep_their_text() {
        assert_eq!(plain_title("See [the doc](https://x.y/z) now"), "See the doc now");
        assert_eq!(plain_title("![logo](a.png) title"), "logo title");
    }

    #[test]
    fn first_line_only_and_whitespace_collapsed() {
        assert_eq!(plain_title("\n\n  one   two \nthree"), "one two");
        assert_eq!(plain_title(""), "");
    }

    #[test]
    fn plain_text_is_left_alone() {
        assert_eq!(plain_title("a < b and c > d"), "a < b and c > d");
        assert_eq!(plain_title("Add 2*3 support"), "Add 2*3 support");
    }
}
