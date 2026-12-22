//! `tod://` links: a URL anywhere (a document, a chat, a ticket) that the
//! operating system hands to this app, which then shows what it names.
//!
//! `tod://node/<key>` opens an item. `<key>` is the item's id, its slug, or
//! its Linear identifier. `tod://notifications` opens the list of notices
//! (what a summary notification opens). A link only navigates: it never changes anything.

/// The URL scheme the app registers with the operating system.
pub const SCHEME: &str = "tod";

/// The application ID, which is also the macOS bundle identifier.
pub const APP_ID: &str = "com.cofactr.tod.zgx";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// Open the item whose id, slug or Linear identifier is the key.
    Node(String),
    /// Show the list of notices.
    Notices,
}

impl Link {
    pub fn parse(url: &str) -> Result<Link, String> {
        let rest = url
            .strip_prefix(SCHEME)
            .and_then(|rest| rest.strip_prefix("://"))
            .ok_or_else(|| format!("Not a {SCHEME}:// link: {url}"))?;
        let rest = rest.split(['?', '#']).next().unwrap_or_default();
        let mut parts = rest.trim_matches('/').split('/');
        match (parts.next(), parts.next(), parts.next()) {
            (Some("notifications"), None, None) => Ok(Link::Notices),
            (Some("node"), Some(key), None) if !key.is_empty() => {
                Ok(Link::Node(decode(key)?))
            }
            _ => Err(format!("Unknown link {url}. Expected {SCHEME}://node/<id or slug>.")),
        }
    }

    /// The link that names an item, for whatever writes one (`tod-cli link`, later).
    #[allow(dead_code)]
    pub fn node(key: &str) -> String {
        let mut out = format!("{SCHEME}://node/");
        for byte in key.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                out.push(byte as char);
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    }
}

fn decode(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = text
                .get(at + 1..at + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                .ok_or_else(|| format!("Bad escape in link {text}"))?;
            out.push(hex);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).map_err(|_| format!("Link {text} is not valid text"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_node_link() {
        assert_eq!(Link::parse("tod://node/sync-retries"), Ok(Link::Node("sync-retries".into())));
        assert_eq!(Link::parse("tod://node/ENG-12/?x=1#y"), Ok(Link::Node("ENG-12".into())));
    }

    #[test]
    fn round_trips_awkward_keys() {
        let url = Link::node("a b/c");
        assert_eq!(url, "tod://node/a%20b%2Fc");
        assert_eq!(Link::parse(&url), Ok(Link::Node("a b/c".into())));
    }

    #[test]
    fn refuses_other_links() {
        assert!(Link::parse("https://node/x").is_err());
        assert_eq!(Link::parse("tod://notifications"), Ok(Link::Notices));
        assert!(Link::parse("tod://node/").is_err());
        assert!(Link::parse("tod://node/a/b").is_err());
        assert!(Link::parse("tod://delete/a").is_err());
        assert!(Link::parse("tod://node/%zz").is_err());
    }
}
