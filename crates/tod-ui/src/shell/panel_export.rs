//! Copy the visible text of one mounted panel in reading order.

use std::{cell::RefCell, collections::HashMap, rc::Rc};
use zgx::{
    compose::{NodeHandle, View, component},
    platform::PlatformService,
    scene::{NodeId, NodeKind, Rect, Scene},
};

use super::layout::{Layout, SlotId};

pub(super) type PanelSlot = Rc<dyn Fn(&Layout) -> Option<SlotId>>;

#[derive(Clone, Default)]
pub(super) struct MarkdownSources(Rc<RefCell<HashMap<NodeId, String>>>);

struct Source {
    sources: Rc<MarkdownSources>,
    node: NodeId,
}

impl Drop for Source {
    fn drop(&mut self) {
        self.sources.0.borrow_mut().remove(&self.node);
    }
}

/// Give the export the original prose where a panel uses the Markdown renderer.
pub(crate) fn with_markdown(markdown: &str, view: View) -> View {
    let markdown = markdown.to_string();
    component(move |cx| {
        let Some(sources) = cx.try_service::<MarkdownSources>() else {
            return view;
        };
        view.on_mount(move |node| {
            sources.0.borrow_mut().insert(node.node(), markdown);
            node.retain(Source {
                sources,
                node: node.node(),
            });
        })
    })
}

pub(super) struct MountedPanel {
    pub slot: PanelSlot,
    pub node: NodeHandle,
    pub platform: Option<Rc<PlatformService>>,
    pub sources: MarkdownSources,
}

impl MountedPanel {
    pub fn copy(&self, title: &str) -> Result<(), &'static str> {
        let platform = self
            .platform
            .as_ref()
            .ok_or("The clipboard is unavailable in this window.")?;
        let scene = self.node.scene().ok_or("The panel is no longer open.")?;
        let scene = scene.borrow();
        let root = self.node.node();
        if !scene.layout_visible(root) {
            return Err("The panel is no longer visible.");
        }
        let sources = self.sources.0.borrow();
        let mut blocks = Vec::new();
        collect(&scene, &sources, root, &mut blocks);
        if blocks.is_empty() {
            return Err("The panel has no visible text to copy.");
        }
        if !platform.0.set_clipboard_text(render(title, blocks)) {
            return Err("The clipboard refused the text.");
        }
        Ok(())
    }
}

struct Block<'a> {
    bounds: Rect,
    text: &'a str,
    markdown: bool,
}

impl Block<'_> {
    fn shares_line(&self, other: &Self) -> bool {
        if self.markdown || other.markdown || self.text.contains('\n') || other.text.contains('\n')
        {
            return false;
        }
        let (a, b) = (self.bounds, other.bounds);
        // A label and its value can have different font sizes.
        (a.y + a.height).min(b.y + b.height) - a.y.max(b.y) > a.height.min(b.height) / 2.
    }
}

fn collect<'a>(
    scene: &'a Scene,
    sources: &'a HashMap<NodeId, String>,
    node: NodeId,
    blocks: &mut Vec<Block<'a>>,
) {
    // Menus and tooltips can be mounted inside a panel but paint in their own
    // layer. Containers can have zero size (display: contents), so check their
    // clips only when collecting the text.
    if scene.is_popup(node) || !scene.layout_visible(node) {
        return;
    }
    let (text, markdown) = match (sources.get(&node), scene.kind(node)) {
        (Some(source), _) => (source.as_str(), true),
        (_, NodeKind::Text { text, .. }) => (text.as_ref(), false),
        (_, NodeKind::RichText { text }) => (text.text(), false),
        _ => {
            for &child in scene.children(node) {
                collect(scene, sources, child, blocks);
            }
            return;
        }
    };
    let text = text.trim();
    if !text.is_empty()
        && let Some(bounds) = scene.visible_bounds(node)
        && bounds.width > 0.
        && bounds.height > 0.
    {
        blocks.push(Block {
            bounds,
            text,
            markdown,
        });
    }
}

fn render(title: &str, mut blocks: Vec<Block<'_>>) -> String {
    blocks.sort_by(|a, b| {
        a.bounds
            .y
            .total_cmp(&b.bounds.y)
            .then(a.bounds.x.total_cmp(&b.bounds.x))
    });
    let mut lines: Vec<Vec<Block<'_>>> = Vec::new();
    for block in blocks {
        if let Some(line) = lines.last_mut()
            && line.first().is_some_and(|first| first.shares_line(&block))
        {
            line.push(block);
        } else {
            lines.push(vec![block]);
        }
    }

    let mut markdown = format!("# {title}\n");
    for mut line in lines {
        line.sort_by(|a, b| a.bounds.x.total_cmp(&b.bounds.x));
        let mut parts = line.iter().map(|block| block.text);
        markdown.push('\n');
        if let Some(first) = parts.next() {
            if first == "•" && line.len() > 1 {
                markdown.push_str("- ");
                markdown.push_str(&parts.collect::<Vec<_>>().join(" · "));
            } else {
                markdown.push_str(first);
                for part in parts {
                    markdown.push_str(" · ");
                    markdown.push_str(part);
                }
            }
        }
        markdown.push('\n');
    }
    markdown
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use zgx::{
        compose::{column, provide, row, text},
        platform::{FilePicker, Pending, Platform},
        style::Styled,
        widgets::Ui,
    };

    #[derive(Default)]
    struct Clipboard(RefCell<Option<String>>);

    impl Platform for Clipboard {
        fn clipboard_text(&self) -> Option<String> {
            self.0.borrow().clone()
        }

        fn set_clipboard_text(&self, text: String) -> bool {
            self.0.replace(Some(text));
            true
        }

        fn open_files(&self, _: FilePicker) -> Pending<Result<Vec<PathBuf>, String>> {
            Box::pin(async { Err("File picker unavailable".into()) })
        }

        fn save_file(&self, _: FilePicker) -> Pending<Result<Option<PathBuf>, String>> {
            Box::pin(async { Err("File picker unavailable".into()) })
        }
    }

    #[test]
    fn copies_one_panels_visible_text_and_preserves_markdown_source() {
        let mut ui = Ui::new(400., 240.);
        let clipboard = Rc::new(Clipboard::default());
        let platform = Rc::new(PlatformService(clipboard.clone()));
        let sources = MarkdownSources::default();
        let root = Rc::new(RefCell::new(None));
        let mounted = root.clone();
        let prose = "**Details** with [a link](https://example.com).";
        ui.mount(
            row()
                .child(provide(
                    sources.clone(),
                    column()
                        .w(180.)
                        .h(90.)
                        .overflow_hidden()
                        .on_mount(move |node| *mounted.borrow_mut() = Some(node))
                        .child(
                            row()
                                .h(24.)
                                .shrink_0()
                                .child(text("State"))
                                .child(text("Active")),
                        )
                        .child(
                            crate::markdown::view(prose, "export-prose", 12., 400)
                                .h(25.)
                                .shrink_0(),
                        )
                        .child(zgx::compose::div().h(60.).shrink_0())
                        .child(text("Below the viewport").h(24.).shrink_0()),
                ))
                .child(text("Another panel")),
        );
        ui.prepare_frame();

        let panel = MountedPanel {
            slot: Rc::new(|_| Some(0)),
            node: root.borrow().clone().unwrap(),
            platform: Some(platform),
            sources,
        };
        panel.copy("Inspector").unwrap();
        assert_eq!(
            clipboard.clipboard_text().unwrap(),
            format!("# Inspector\n\nState · Active\n\n{prose}\n")
        );
    }
}
