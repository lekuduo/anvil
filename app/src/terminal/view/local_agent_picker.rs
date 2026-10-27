//! The card that asks which local agent should answer natural language typed in the terminal.
use warp_cli::agent::Harness;
use warp_core::ui::theme::color::internal_colors;
use warpui::elements::{
    Border, ConstrainedBox, Container, CornerRadius, CrossAxisAlignment, Element, Expanded, Flex,
    Hoverable, MainAxisSize, MouseStateHandle, ParentElement, Radius, Text,
};
use warpui::keymap::FixedBinding;
use warpui::{AppContext, BlurContext, Entity, SingletonEntity, TypedActionView, View, ViewContext};

use crate::appearance::Appearance;
use crate::terminal::CLIAgent;
use crate::ui_components::icon_with_status::{IconWithStatusVariant, render_icon_with_status};

const CARD_WIDTH: f32 = 300.;
const AGENT_ICON_SIZE: f32 = 28.;

pub fn init(app: &mut AppContext) {
    use warpui::keymap::macros::*;
    let view_id = id!(LocalAgentPicker::ui_name());
    app.register_fixed_bindings([
        FixedBinding::new("up", LocalAgentPickerAction::Previous, view_id.clone()),
        FixedBinding::new("down", LocalAgentPickerAction::Next, view_id.clone()),
        FixedBinding::new("tab", LocalAgentPickerAction::Next, view_id.clone()),
        FixedBinding::new("enter", LocalAgentPickerAction::Confirm, view_id.clone()),
        FixedBinding::new("escape", LocalAgentPickerAction::Dismiss, view_id),
    ]);
}

/// An agent the card offers.
struct Choice {
    harness: Harness,
    name: &'static str,
    maker: &'static str,
    mouse_state: MouseStateHandle,
}

pub struct LocalAgentPicker {
    prompt: String,
    choices: Vec<Choice>,
    selected: usize,
    last: Harness,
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
    Chosen { harness: Harness, prompt: String },
    /// Closed without choosing. `by_escape` when the user pressed Escape rather than moving on.
    Dismissed { by_escape: bool },
}

impl LocalAgentPicker {
    /// A card for `prompt`, with `last` — the agent picked last time — selected.
    pub fn new(prompt: String, last: Harness) -> Self {
        let choices = vec![
            Choice {
                harness: Harness::Claude,
                name: "Claude Code",
                maker: "Anthropic",
                mouse_state: MouseStateHandle::default(),
            },
            Choice {
                harness: Harness::Codex,
                name: "Codex",
                maker: "OpenAI",
                mouse_state: MouseStateHandle::default(),
            },
        ];
        let selected = choices
            .iter()
            .position(|choice| choice.harness == last)
            .unwrap_or(0);
        Self {
            prompt,
            choices,
            selected,
            last,
        }
    }

    fn choose(&self, index: usize, ctx: &mut ViewContext<Self>) {
        if let Some(choice) = self.choices.get(index) {
            ctx.emit(LocalAgentPickerEvent::Chosen {
                harness: choice.harness,
                prompt: self.prompt.clone(),
            });
        }
    }

    fn render_choice(
        &self,
        index: usize,
        choice: &Choice,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        let theme = appearance.theme();
        let font = appearance.ui_font_family();
        let is_selected = index == self.selected;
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
        let text = Flex::column()
            .with_child(
                Text::new_inline(choice.name, font, 13.)
                    .with_color(theme.main_text_color(theme.surface_2()).into_solid())
                    .finish(),
            )
            .with_child(
                Container::new(
                    Text::new_inline(format!("{} · 本地运行", choice.maker), font, 11.)
                        .with_color(theme.sub_text_color(theme.surface_2()).into_solid())
                        .finish(),
                )
                .with_margin_top(2.)
                .finish(),
            )
            .finish();
        let mut row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_main_axis_size(MainAxisSize::Max)
            .with_child(Container::new(icon).with_margin_right(10.).finish())
            .with_child(Expanded::new(1., text).finish());
        if choice.harness == self.last {
            row.add_child(
                Container::new(
                    Text::new_inline("上次", font, 10.)
                        .with_color(theme.sub_text_color(theme.surface_2()).into_solid())
                        .finish(),
                )
                .with_horizontal_padding(6.)
                .with_vertical_padding(2.)
                .with_background(internal_colors::fg_overlay_1(theme))
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)))
                .finish(),
            );
        }
        let row = row.finish();

        Hoverable::new(choice.mouse_state.clone(), move |state| {
            let mut container = Container::new(row)
                .with_horizontal_padding(10.)
                .with_vertical_padding(8.)
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)));
            if is_selected {
                container = container.with_background(internal_colors::fg_overlay_2(theme));
            } else if state.is_hovered() {
                container = container.with_background(internal_colors::fg_overlay_1(theme));
            }
            container.finish()
        })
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
                ctx.emit(LocalAgentPickerEvent::Dismissed { by_escape: true })
            }
        }
    }
}

impl View for LocalAgentPicker {
    fn ui_name() -> &'static str {
        "LocalAgentPicker"
    }

    /// Clicking or typing anywhere else closes the card, as leaving a menu does.
    fn on_blur(&mut self, _blur_ctx: &BlurContext, ctx: &mut ViewContext<Self>) {
        if !ctx.is_self_or_child_focused() {
            ctx.emit(LocalAgentPickerEvent::Dismissed { by_escape: false });
        }
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let mut column = Flex::column();
        for (index, choice) in self.choices.iter().enumerate() {
            column.add_child(self.render_choice(index, choice, appearance));
        }
        ConstrainedBox::new(
            Container::new(column.finish())
                .with_uniform_padding(4.)
                .with_background(theme.surface_2())
                .with_border(Border::all(1.).with_border_fill(theme.outline()))
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(10.)))
                .finish(),
        )
        .with_width(CARD_WIDTH)
        .finish()
    }
}
