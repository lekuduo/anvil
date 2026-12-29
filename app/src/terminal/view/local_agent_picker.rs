//! The card that asks which local agent should answer natural language typed in the terminal.
use warp_cli::agent::Harness;
use warp_core::ui::theme::color::internal_colors;
use warpui::elements::{
    Border, ConstrainedBox, Container, CornerRadius, CrossAxisAlignment, Dismiss, Element,
    Expanded, Flex, Hoverable, MainAxisSize, MouseStateHandle, ParentElement, Radius, Text,
};
use warpui::keymap::{FixedBinding, Keystroke};
use warpui::platform::Cursor;
use warpui::text_layout::ClipConfig;
use warpui::{
    AppContext, BlurContext, Entity, SingletonEntity, TypedActionView, View, ViewContext,
};

use crate::ai::acp_session::{install_command, is_installed};
use crate::ai::blocklist::agent_view::shortcuts::render_keystroke_with_color_overrides;
use crate::appearance::Appearance;
use crate::terminal::CLIAgent;
use crate::ui_components::icon_with_status::{IconWithStatusVariant, render_icon_with_status};

const CARD_WIDTH: f32 = 240.;
const AGENT_ICON_SIZE: f32 = 20.;
const ROW_HORIZONTAL_PADDING: f32 = 8.;

/// More of a prompt than fits on the card's one line of it, so a long one isn't laid out in full.
const PROMPT_PREVIEW_MAX_CHARS: usize = 80;

const AGENTS: [(Harness, &str); 3] = [
    (Harness::Claude, "Claude Code"),
    (Harness::Codex, "Codex"),
    (Harness::Antigravity, "Antigravity"),
];

pub fn init(app: &mut AppContext) {
    use warpui::keymap::macros::*;
    let view_id = id!(LocalAgentPicker::ui_name());
    app.register_fixed_bindings([
        FixedBinding::new("up", LocalAgentPickerAction::Previous, view_id.clone()),
        FixedBinding::new("down", LocalAgentPickerAction::Next, view_id.clone()),
        FixedBinding::new("tab", LocalAgentPickerAction::Next, view_id.clone()),
        FixedBinding::new("enter", LocalAgentPickerAction::Confirm, view_id.clone()),
        FixedBinding::new("escape", LocalAgentPickerAction::Dismiss, view_id.clone()),
        FixedBinding::new("1", LocalAgentPickerAction::Choose(0), view_id.clone()),
        FixedBinding::new("2", LocalAgentPickerAction::Choose(1), view_id.clone()),
        FixedBinding::new("3", LocalAgentPickerAction::Choose(2), view_id),
    ]);
}

/// An agent the card offers.
struct Choice {
    harness: Harness,
    name: &'static str,
    installed: bool,
    mouse_state: MouseStateHandle,
}

pub struct LocalAgentPicker {
    prompt: String,
    choices: Vec<Choice>,
    selected: usize,
}

#[derive(Clone, Debug)]
pub enum LocalAgentPickerAction {
    Previous,
    Next,
    Confirm,
    Choose(usize),
    Dismiss,
}

pub enum LocalAgentPickerEvent {
    Chosen {
        harness: Harness,
        prompt: String,
    },
    /// An agent that isn't installed was chosen; `command` installs it.
    Install {
        command: &'static str,
    },
    /// Closed without choosing. `return_focus` unless the user has moved on to something else.
    Dismissed {
        return_focus: bool,
    },
}

impl LocalAgentPicker {
    /// A card for `prompt`, with `last` — the agent picked last time — selected.
    pub fn new(prompt: String, last: Harness) -> Self {
        let choices = AGENTS
            .map(|(harness, name)| Choice {
                harness,
                name,
                installed: is_installed(harness),
                mouse_state: MouseStateHandle::default(),
            })
            .into();
        Self::with_choices(prompt, choices, last)
    }

    fn with_choices(prompt: String, choices: Vec<Choice>, last: Harness) -> Self {
        let selected = choices
            .iter()
            .position(|choice| choice.installed && choice.harness == last)
            .or_else(|| choices.iter().position(|choice| choice.installed))
            .unwrap_or(0);
        Self {
            prompt,
            choices,
            selected,
        }
    }

    fn event_for(&self, index: usize) -> Option<LocalAgentPickerEvent> {
        let choice = self.choices.get(index)?;
        match install_command(choice.harness) {
            Some(command) if !choice.installed => Some(LocalAgentPickerEvent::Install { command }),
            Some(_) | None => Some(LocalAgentPickerEvent::Chosen {
                harness: choice.harness,
                prompt: self.prompt.clone(),
            }),
        }
    }

    fn choose(&self, index: usize, ctx: &mut ViewContext<Self>) {
        if let Some(event) = self.event_for(index) {
            ctx.emit(event);
        }
    }

    /// The question the chosen agent will be asked, when one was typed before the card opened.
    fn render_prompt(&self, appearance: &Appearance) -> Option<Box<dyn Element>> {
        let line = self.prompt.lines().find(|line| !line.trim().is_empty())?;
        let preview: String = line.trim().chars().take(PROMPT_PREVIEW_MAX_CHARS).collect();
        let theme = appearance.theme();
        Some(
            Container::new(
                Text::new_inline(format!("发送：{preview}"), appearance.ui_font_family(), 11.)
                    .with_color(theme.sub_text_color(theme.surface_2()).into_solid())
                    .with_clip(ClipConfig::ellipsis())
                    .finish(),
            )
            .with_horizontal_padding(ROW_HORIZONTAL_PADDING)
            .with_vertical_padding(6.)
            .finish(),
        )
    }

    fn render_choice(&self, index: usize, choice: &Choice, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let font = appearance.ui_font_family();
        let is_selected = index == self.selected;
        let main_text = theme.main_text_color(theme.surface_2()).into_solid();
        let sub_text = theme.sub_text_color(theme.surface_2()).into_solid();
        let agent = CLIAgent::from_harness(choice.harness).unwrap_or(CLIAgent::Unknown);
        let icon = render_icon_with_status(
            IconWithStatusVariant::CLIAgent {
                agent,
                status: None,
                is_ambient: false,
            },
            AGENT_ICON_SIZE,
            0.,
            theme,
            theme.surface_2(),
        );
        let name = Text::new_inline(choice.name, font, 13.)
            .with_color(if choice.installed {
                main_text
            } else {
                sub_text
            })
            .finish();
        let mut row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_main_axis_size(MainAxisSize::Max)
            .with_child(Container::new(icon).with_margin_right(8.).finish())
            .with_child(Expanded::new(1., name).finish());
        if !choice.installed {
            row.add_child(
                Container::new(
                    Text::new_inline("未安装", font, 11.)
                        .with_color(sub_text)
                        .finish(),
                )
                .with_margin_right(8.)
                .finish(),
            );
        }
        row.add_child(render_keystroke_with_color_overrides(
            &Keystroke {
                key: (index + 1).to_string(),
                ..Default::default()
            },
            Some(sub_text),
            None,
            app,
        ));
        let row = row.finish();

        Hoverable::new(choice.mouse_state.clone(), move |state| {
            let mut container = Container::new(row)
                .with_horizontal_padding(ROW_HORIZONTAL_PADDING)
                .with_vertical_padding(6.)
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)));
            if is_selected {
                container = container.with_background(internal_colors::fg_overlay_2(theme));
            } else if state.is_hovered() {
                container = container.with_background(internal_colors::fg_overlay_1(theme));
            }
            container.finish()
        })
        .with_cursor(Cursor::PointingHand)
        .on_click(move |ctx, _, _| {
            ctx.dispatch_typed_action(LocalAgentPickerAction::Choose(index));
        })
        .finish()
    }
}

impl Entity for LocalAgentPicker {
    type Event = LocalAgentPickerEvent;
}

impl TypedActionView for LocalAgentPicker {
    type Action = LocalAgentPickerAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        let count = self.choices.len();
        match action {
            LocalAgentPickerAction::Previous => {
                self.selected = (self.selected + count - 1) % count;
                ctx.notify();
            }
            LocalAgentPickerAction::Next => {
                self.selected = (self.selected + 1) % count;
                ctx.notify();
            }
            LocalAgentPickerAction::Confirm => self.choose(self.selected, ctx),
            LocalAgentPickerAction::Choose(index) => self.choose(*index, ctx),
            LocalAgentPickerAction::Dismiss => {
                ctx.emit(LocalAgentPickerEvent::Dismissed { return_focus: true })
            }
        }
    }
}

impl View for LocalAgentPicker {
    fn ui_name() -> &'static str {
        "LocalAgentPicker"
    }

    /// Moving focus elsewhere closes the card, as leaving a menu does.
    fn on_blur(&mut self, _blur_ctx: &BlurContext, ctx: &mut ViewContext<Self>) {
        if !ctx.is_self_or_child_focused() {
            ctx.emit(LocalAgentPickerEvent::Dismissed {
                return_focus: false,
            });
        }
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let mut column = Flex::column();
        if let Some(prompt) = self.render_prompt(appearance) {
            column.add_child(prompt);
        }
        for (index, choice) in self.choices.iter().enumerate() {
            column.add_child(self.render_choice(index, choice, app));
        }
        let card = ConstrainedBox::new(
            Container::new(column.finish())
                .with_uniform_padding(4.)
                .with_background(theme.surface_2())
                .with_border(Border::all(1.).with_border_fill(theme.outline()))
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(8.)))
                .finish(),
        )
        .with_width(CARD_WIDTH)
        .finish();
        // Keeps the click that closes the card from also reaching the Agent button under it, which
        // would open it again.
        Dismiss::new(card)
            .on_dismiss(|ctx, _| ctx.dispatch_typed_action(LocalAgentPickerAction::Dismiss))
            .prevent_interaction_with_other_elements()
            .finish()
    }
}

#[cfg(test)]
#[path = "local_agent_picker_tests.rs"]
mod tests;
