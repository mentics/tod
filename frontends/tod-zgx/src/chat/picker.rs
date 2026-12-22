//! What a conversation runs on, picked above it: the agent, its model and its
//! effort. Picking starts nothing; the next message runs on it.

use tod_agent::{AgentLaunchOptions, AgentPlatform};
use tod_core::chat::Provider;
use zgx::compose::prelude::*;

use super::Panel;

#[derive(Clone, PartialEq)]
struct Choice {
    launch: AgentLaunchOptions,
    /// It is the item's default, not the user's pick.
    default: bool,
    providers: Vec<Provider>,
}

impl Choice {
    fn provider(&self) -> Option<&Provider> {
        self.providers
            .iter()
            .find(|provider| provider.platform == self.launch.platform)
    }
}

/// `value`, first when the list lacks it (a model set in Settings that the
/// agent has not listed).
fn with_current(list: &[String], value: &str) -> Vec<String> {
    let missing = !value.is_empty() && !list.iter().any(|item| item == value);
    missing
        .then(|| value.to_string())
        .into_iter()
        .chain(list.iter().cloned())
        .collect()
}

impl Panel {
    fn choice(&self) -> Option<Choice> {
        let (launch, default) = self.shown.with(|shown| {
            let shown = shown.as_ref()?;
            Some((shown.launch()?, shown.chosen().is_none()))
        })?;
        Some(Choice {
            launch,
            default,
            providers: self
                .chats
                .0
                .overview
                .with(|overview| overview.providers.clone()),
        })
    }

    pub(super) fn picker(&self) -> View {
        let (read, panel) = (self.clone(), self.clone());
        switch_or_none(
            move || read.choice(),
            move |choice, _| choice.map(|choice| panel.pickers(choice)),
        )
    }

    fn pickers(&self, choice: Choice) -> View {
        let launch = &choice.launch;
        let provider = choice.provider();
        let agents = choice
            .providers
            .iter()
            .map(|provider| {
                let pick = AgentLaunchOptions {
                    platform: provider.platform,
                    model: provider.default_model.clone(),
                    effort: provider.default_effort.clone(),
                };
                (
                    provider.platform.label().to_string(),
                    provider.platform == launch.platform,
                    pick,
                )
            })
            .collect();
        let models = provider.map_or_else(Vec::new, |provider| {
            with_current(&provider.models, &launch.model)
                .into_iter()
                .map(|model| {
                    (
                        model.clone(),
                        model == launch.model,
                        AgentLaunchOptions {
                            model,
                            ..launch.clone()
                        },
                    )
                })
                .collect()
        });
        let efforts: Vec<_> = provider
            .filter(|provider| !provider.efforts.is_empty())
            .map_or_else(Vec::new, |provider| {
                with_current(&provider.efforts, &launch.effort)
                    .into_iter()
                    .map(|effort| {
                        (
                            effort.clone(),
                            effort == launch.effort,
                            AgentLaunchOptions {
                                effort,
                                ..launch.clone()
                            },
                        )
                    })
                    .collect()
            });
        let quiet = |words: &'static str| {
            text(words)
                .text_size(11.)
                .text_color(zgx::theme::tok::TEXT_TERTIARY)
        };
        let back = self.clone();
        row()
            .id(self.id("chat-picker"))
            .w_full()
            .gap(4.)
            .flex_wrap()
            .items_center()
            .child(self.dropdown("chat-agent", "Agent", launch.platform.label(), agents))
            .child(self.dropdown("chat-model", "Model", &launch.model, models))
            .children(
                (!efforts.is_empty())
                    .then(|| self.dropdown("chat-effort", "Effort", &launch.effort, efforts)),
            )
            // Cursor's protocol has no effort to set.
            .children(
                (launch.platform == AgentPlatform::Cursor)
                    .then(|| quiet("Effort is set in Cursor")),
            )
            .child(if choice.default {
                quiet("Default")
            } else {
                button()
                    .id(self.id("chat-default"))
                    .h(crate::theme::CONTROL_HEIGHT_SM)
                    .px(6.)
                    .rounded(5.)
                    .items_center()
                    .bg(rgba(0))
                    .hover(|style| style.bg(zgx::theme::tok::HOVER))
                    .child(quiet("Use the default"))
                    .on_click(move || back.pick(None))
            })
    }

    fn dropdown(
        &self,
        id: &str,
        label: &str,
        value: &str,
        options: Vec<(String, bool, AgentLaunchOptions)>,
    ) -> View {
        let open = self.chats.0.runtime.signal(false);
        let show = open.clone();
        let anchor = button()
            .id(self.id(id))
            .accessible_label(format!("{label}: {value}"))
            .h(crate::theme::CONTROL_HEIGHT_SM)
            .px(8.)
            .gap(4.)
            .rounded(5.)
            .items_center()
            .bg(zgx::theme::tok::BUTTON_BG)
            .child(text(value.to_string()).text_size(12.))
            .child(crate::icons::icon("alt-arrow-down", 10.))
            .on_click(move || {
                show.update(|open| *open = !*open);
            });
        menu(label, open, anchor).children_vec(
            options
                .into_iter()
                .map(|(name, current, launch)| {
                    let panel = self.clone();
                    let item = self.id(&format!("{id}-{name}"));
                    menu_item(if current {
                        format!("✓  {name}")
                    } else {
                        format!("    {name}")
                    })
                    .id(item)
                    .accessible_label(name)
                    .on_click(move || panel.pick(Some(launch.clone())))
                })
                .collect(),
        )
    }
}
