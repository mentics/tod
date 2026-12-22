//! Zeron's interface icons (`chat/ds/icon_svgs.luau`), drawn from Rust. Each
//! follows the text colour of where it sits, so a theme switch recolours it.

use std::{cell::RefCell, collections::HashMap, sync::Arc};
use zgx::{
    compose::{View, prelude::*},
    svg::SvgData,
};

static SOURCE: &str = include_str!("../chat/ds/icon_svgs.luau");

thread_local! {
    static PARSED: RefCell<Option<HashMap<&'static str, Arc<SvgData>>>> = const { RefCell::new(None) };
}

/// Every icon in the set by name: `["name"] = [==[<svg …>]==]`.
fn entries() -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    let mut rest = SOURCE;
    while let Some(start) = rest.find("[\"") {
        rest = &rest[start + 2..];
        let Some(end) = rest.find('"') else { break };
        let name = &rest[..end];
        let Some(open) = rest.find("[==[") else { break };
        let body = &rest[open + 4..];
        let Some(close) = body.find("]==]") else { break };
        out.push((name, &body[..close]));
        rest = &body[close + 4..];
    }
    out
}

fn data(name: &str) -> Arc<SvgData> {
    PARSED.with(|parsed| {
        let mut parsed = parsed.borrow_mut();
        let map = parsed.get_or_insert_with(|| {
            entries()
                .into_iter()
                .filter_map(|(name, svg)| {
                    SvgData::new(svg.as_bytes().to_vec()).ok().map(|data| (name, Arc::new(data.current_color())))
                })
                .collect()
        });
        map.get(name).cloned().unwrap_or_else(|| panic!("no icon named {name} in chat/ds/icon_svgs.luau"))
    })
}

/// The icon `name` at `size` points, in the surrounding text colour.
pub fn icon(name: &'static str, size: f32) -> View {
    let source = data(name);
    zgx::compose::svg(name, source).size(size, size).shrink_0()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icons_the_shell_uses_are_in_the_set() {
        let names: Vec<_> = entries().into_iter().map(|(name, _)| name).collect();
        for name in crate::shell::ICONS_USED {
            assert!(names.contains(name), "{name} is not in chat/ds/icon_svgs.luau");
        }
        assert!(names.len() > 100);
    }
}
