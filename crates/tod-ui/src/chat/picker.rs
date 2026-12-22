//! What a conversation runs on, picked above it: the agent, its model and its
//! effort. Picking starts nothing; the next message runs on it.

use tod_agent::agent_launch::ModelTier;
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

/// How a model is named: tod's own sizes (`tier:sonnet`) by Claude's name, or
/// by the model that size is at another agent.
fn model_label(platform: AgentPlatform, model: &str, listed: &[String]) -> String {
    let Some(tier) = ModelTier::from_token(model) else {
        return model.to_string();
    };
    let mut name = tier.name().to_string();
    name[..1].make_ascii_uppercase();
    // The list names the sizes too: only a real model answers which one it is.
    let models: Vec<String> = listed.iter().filter(|id| ModelTier::from_token(id).is_none()).cloned().collect();
    match tier.newest_in(&models) {
        _ if platform == AgentPlatform::Claude => name,
        Some(id) => format!("{id} (newest)"),
        None => format!("{name} size"),
    }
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
                        model_label(launch.platform, &model, &provider.models),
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
        let model = model_label(launch.platform, &launch.model, provider.map_or(&[], |provider| &provider.models));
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
            .child(self.dropdown("chat-model", "Model", &model, models))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_is_named_for_the_agent_it_runs_on() {
        let listed = vec!["tier:sonnet".to_string(), "tier:haiku".into(), "gpt-6-terra".into(), "gpt-5-terra".into()];
        assert_eq!(model_label(AgentPlatform::Claude, "tier:sonnet", &listed), "Sonnet");
        assert_eq!(model_label(AgentPlatform::OpenAi, "tier:sonnet", &listed), "gpt-6-terra (newest)");
        assert_eq!(model_label(AgentPlatform::OpenAi, "tier:haiku", &listed), "Haiku size");
        assert_eq!(model_label(AgentPlatform::Cursor, "grok-4.7", &[]), "grok-4.7");
    }
}
