//! The card for changing how the local agent works: its model and how hard that thinks, or when it
//! asks for permission.
use acp_bridge::session::{AgentSetting, AgentSettingChoice};
use warp_cli::agent::Harness;
use warp_core::ui::theme::color::internal_colors;
use warp_core::ui::theme::{Fill as ThemeFill, WarpTheme};
use warpui::elements::{
    Border, ClippedScrollStateHandle, ClippedScrollable, ConstrainedBox, Container, CornerRadius,
    CrossAxisAlignment, Dismiss, Element, Expanded, Fill, Flex, Hoverable, MainAxisSize,
    MouseStateHandle, ParentElement, Radius, ScrollbarWidth, Shrinkable, Text,
};
use warpui::keymap::FixedBinding;
use warpui::platform::Cursor;
use warpui::text_layout::ClipConfig;
use warpui::{
    AppContext, BlurContext, Entity, ModelHandle, SingletonEntity, TypedActionView, View,
    ViewContext,
};

use crate::ai::acp_session::AcpSessionModel;
use crate::ai::acp_sessions::{AcpSessions, AcpSessionsEvent};
use crate::ai::harness_display;
use crate::appearance::Appearance;
use crate::ui_components::icons::Icon;

const MODEL: &str = "model";
const EFFORT: &str = "thought_level";
const PERMISSIONS: &str = "mode";

const CARD_PADDING: f32 = 6.;
const HEADING_HEIGHT: f32 = 28.;
const ROW_HEIGHT: f32 = 30.;
/// Past this many, a list scrolls.
const MAX_VISIBLE_ROWS: usize = 12;
const ICON_SIZE: f32 = 14.;
/// Kept clear beside a list that scrolls, for its scrollbar.
const SCROLLBAR_GUTTER: f32 = 10.;

pub(crate) fn init(app: &mut AppContext) {
    use warpui::keymap::macros::*;
    let view_id = id!(AgentSettingsPicker::ui_name());
    app.register_fixed_bindings([
        FixedBinding::new("up", AgentSettingsPickerAction::Up, view_id.clone()),
        FixedBinding::new("down", AgentSettingsPickerAction::Down, view_id.clone()),
        FixedBinding::new("left", AgentSettingsPickerAction::Left, view_id.clone()),
        FixedBinding::new("right", AgentSettingsPickerAction::Right, view_id.clone()),
        FixedBinding::new("tab", AgentSettingsPickerAction::Right, view_id.clone()),
        FixedBinding::new("enter", AgentSettingsPickerAction::Confirm, view_id.clone()),
        FixedBinding::new("escape", AgentSettingsPickerAction::Dismiss, view_id),
    ]);
}

/// Which of the agent's settings a card is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentSettingsKind {
    Model,
    Permissions,
}

impl AgentSettingsKind {
    /// The card a setting of `category`, as agents classify them, is changed in.
    pub(crate) fn for_category(category: &str) -> Option<Self> {
        match category {
            MODEL | EFFORT => Some(Self::Model),
            PERMISSIONS => Some(Self::Permissions),
            _ => None,
        }
    }

    /// The settings on the card, by category, with the heading and width of each one's list.
    fn lists(self) -> &'static [(&'static str, &'static str, f32)] {
        match self {
            Self::Model => &[(MODEL, "模型", 260.), (EFFORT, "思考深度", 150.)],
            Self::Permissions => &[(PERMISSIONS, "权限", 200.)],
        }
    }
}

/// What to call `choice` of a setting in `category`. Agents name how hard they can think in
/// English only, and by the same few names.
pub(super) fn choice_label(category: &str, choice: &AgentSettingChoice) -> String {
    let known = match (category, choice.value.as_str()) {
        (EFFORT, "none") => "关闭",
        (EFFORT, "minimal") => "最低",
        (EFFORT, "low") => "低",
        (EFFORT, "medium") => "中",
        (EFFORT, "high") => "高",
        (EFFORT, "xhigh") => "极高",
        (EFFORT, "max") => "最高",
        (EFFORT, "default") => "默认",
        _ => return choice.name.clone(),
    };
    known.to_owned()
}

/// How hard the agent is set to think, unless that is left to it.
pub(super) fn effort_label(session: &AcpSessionModel) -> Option<String> {
    let setting = session.settings_in(EFFORT).next()?;
    let choice = setting
        .choices
        .iter()
        .find(|choice| choice.value == setting.current_value)?;
    (choice.value != "default").then(|| choice_label(EFFORT, choice))
}

/// The mark of the agent that is `harness`. Only Claude's is known by its color; the others' are
/// drawn in the text's, as theirs is black or white.
pub(super) fn render_agent_icon(
    harness: Harness,
    size: f32,
    theme: &WarpTheme,
) -> Box<dyn Element> {
    let color = match harness {
        Harness::Claude => harness_display::brand_color(harness).map(ThemeFill::Solid),
        Harness::Codex
        | Harness::Gemini
        | Harness::Antigravity
        | Harness::OpenCode
        | Harness::Pi
        | Harness::Oz
        | Harness::Unknown => None,
    }
    .unwrap_or_else(|| theme.main_text_color(theme.surface_1()));
    render_icon(harness_display::icon_for(harness), color, size)
}

fn render_icon(icon: Icon, color: ThemeFill, size: f32) -> Box<dyn Element> {
    ConstrainedBox::new(icon.to_warpui_icon(color).finish())
        .with_width(size)
        .with_height(size)
        .finish()
}

/// One setting's choices.
struct List {
    heading: &'static str,
    width: f32,
    setting: AgentSetting,
    mouse_states: Vec<MouseStateHandle>,
    scroll_state: ClippedScrollStateHandle,
}

impl List {
    fn current(&self) -> usize {
        self.setting
            .choices
            .iter()
            .position(|choice| choice.value == self.setting.current_value)
            .unwrap_or(0)
    }

    fn visible_rows(&self) -> usize {
        self.setting.choices.len().min(MAX_VISIBLE_ROWS)
    }

    /// How tall the card holding the list is, border aside.
    fn card_height(&self) -> f32 {
        card_height(self.visible_rows())
    }
}

fn card_height(rows: usize) -> f32 {
    2. * CARD_PADDING + HEADING_HEIGHT + rows as f32 * ROW_HEIGHT
}

/// How far to raise a card `height` tall, standing on the same line as one `beside` tall, for its
/// top to be `row_top` below the top of that one. Never below the line.
fn raise_beside(beside: f32, height: f32, row_top: f32) -> f32 {
    (beside - height - row_top.max(0.)).max(0.)
}

pub(crate) struct AgentSettingsPicker {
    kind: AgentSettingsKind,
    session: ModelHandle<AcpSessionModel>,
    lists: Vec<List>,
    /// The list and the choice in it that the keyboard is on.
    cursor: (usize, usize),
}

#[derive(Clone, Debug)]
pub(crate) enum AgentSettingsPickerAction {
    Up,
    Down,
    Left,
    Right,
    Confirm,
    Choose { list: usize, choice: usize },
    Dismiss,
}

pub(crate) enum AgentSettingsPickerEvent {
    /// `return_focus` unless the user has moved on to something else.
    Closed { return_focus: bool },
}

impl AgentSettingsPicker {
    /// The card with the setting of `category` on it, and the keyboard on that setting.
    pub(super) fn new(
        kind: AgentSettingsKind,
        category: &str,
        session: ModelHandle<AcpSessionModel>,
        ctx: &mut ViewContext<Self>,
    ) -> Self {
        ctx.subscribe_to_model(&AcpSessions::handle(ctx), |me, _, event, ctx| {
            let AcpSessionsEvent::Changed { .. } = event;
            me.refresh(ctx);
            ctx.notify();
        });
        let mut me = Self {
            kind,
            session,
            lists: Vec::new(),
            cursor: (0, 0),
        };
        me.refresh(ctx);
        let list = me
            .lists
            .iter()
            .position(|list| list.setting.category == category)
            .unwrap_or(0);
        me.move_to_list(list);
        me
    }

    pub(super) fn kind(&self) -> AgentSettingsKind {
        self.kind
    }

    /// Whether the agent has none of the settings the card is for.
    pub(super) fn is_empty(&self) -> bool {
        self.lists.is_empty()
    }

    /// Takes the settings from the agent again: changing one can change what another offers, as a
    /// different model can think harder or not at all.
    fn refresh(&mut self, ctx: &AppContext) {
        let session = self.session.as_ref(ctx);
        let mut previous = std::mem::take(&mut self.lists);
        for (category, heading, width) in self.kind.lists() {
            let Some(setting) = session
                .settings_in(category)
                .find(|setting| !setting.choices.is_empty())
                .cloned()
            else {
                continue;
            };
            let (mut mouse_states, scroll_state) = previous
                .iter()
                .position(|list| list.setting.category == *category)
                .map(|index| previous.swap_remove(index))
                .map(|list| (list.mouse_states, list.scroll_state))
                .unwrap_or_default();
            mouse_states.resize_with(setting.choices.len(), Default::default);
            self.lists.push(List {
                heading,
                width: *width,
                setting,
                mouse_states,
                scroll_state,
            });
        }
        let list = self.cursor.0.min(self.lists.len().saturating_sub(1));
        let choices = self
            .lists
            .get(list)
            .map_or(0, |list| list.setting.choices.len());
        self.cursor = (list, self.cursor.1.min(choices.saturating_sub(1)));
    }

    fn move_to_list(&mut self, index: usize) {
        if let Some(list) = self.lists.get(index) {
            self.cursor = (index, list.current());
        }
    }

    fn move_by(&mut self, step: isize) {
        if let Some(list) = self.lists.get(self.cursor.0) {
            let count = list.setting.choices.len() as isize;
            self.cursor.1 = (self.cursor.1 as isize + step).rem_euclid(count) as usize;
        }
    }

    fn choose(&mut self, list_index: usize, choice_index: usize, ctx: &mut ViewContext<Self>) {
        let Some(list) = self.lists.get(list_index) else {
            return;
        };
        let Some(choice) = list.setting.choices.get(choice_index) else {
            return;
        };
        if choice.value != list.setting.current_value {
            let (id, value) = (list.setting.id.clone(), choice.value.clone());
            self.session
                .update(ctx, |session, ctx| session.set_setting(id, value, ctx));
        }
        // Whoever picks a model may well want to say how hard it thinks next.
        if list_index + 1 < self.lists.len() {
            self.cursor = (list_index, choice_index);
            ctx.notify();
        } else {
            ctx.emit(AgentSettingsPickerEvent::Closed { return_focus: true });
        }
    }

    fn render_choice(
        &self,
        list_index: usize,
        list: &List,
        choice_index: usize,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let choice = &list.setting.choices[choice_index];
        let is_current = choice.value == list.setting.current_value;
        let has_cursor = self.cursor == (list_index, choice_index);
        let is_model = list.setting.category == MODEL;
        let main_color = theme.main_text_color(theme.surface_1());
        let sub_color = theme.sub_text_color(theme.surface_1());
        let text = |text: String, color: ThemeFill| {
            Text::new_inline(text, appearance.ui_font_family(), 13.)
                .with_color(color.into_solid())
                .with_clip(ClipConfig::ellipsis())
                .finish()
        };

        let mut row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_main_axis_size(MainAxisSize::Max)
            .with_spacing(8.);
        let session = self.session.as_ref(app);
        if is_model {
            row.add_child(render_agent_icon(session.harness(), ICON_SIZE, theme));
        }
        let mut name = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(6.)
            .with_child(
                Shrinkable::new(
                    1.,
                    text(choice_label(&list.setting.category, choice), main_color),
                )
                .finish(),
            );
        // Only the model in use is known to think at all, and how hard.
        if is_model
            && is_current
            && let Some(effort) = effort_label(session)
        {
            name.add_child(text(effort, sub_color));
        }
        row.add_child(Expanded::new(1., name.finish()).finish());
        if is_current {
            row.add_child(render_icon(Icon::Check, main_color, ICON_SIZE));
            if list_index + 1 < self.lists.len() {
                row.add_child(render_icon(Icon::ChevronRight, sub_color, ICON_SIZE));
            }
        }
        let row = ConstrainedBox::new(row.finish())
            .with_height(ROW_HEIGHT)
            .finish();

        Hoverable::new(list.mouse_states[choice_index].clone(), move |state| {
            let mut container = Container::new(row)
                .with_horizontal_padding(10.)
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(8.)));
            if has_cursor {
                container = container.with_background(internal_colors::fg_overlay_2(theme));
            } else if state.is_hovered() {
                container = container.with_background(internal_colors::fg_overlay_1(theme));
            }
            container.finish()
        })
        .with_cursor(Cursor::PointingHand)
        .on_click(move |ctx, _, _| {
            ctx.dispatch_typed_action(AgentSettingsPickerAction::Choose {
                list: list_index,
                choice: choice_index,
            });
        })
        .finish()
    }

    /// A list on a card of its own.
    fn render_list(&self, index: usize, list: &List, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let heading = ConstrainedBox::new(
            Flex::row()
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_child(
                    Container::new(
                        Text::new_inline(list.heading, appearance.ui_font_family(), 12.)
                            .with_color(theme.sub_text_color(theme.surface_1()).into_solid())
                            .finish(),
                    )
                    .with_horizontal_padding(10.)
                    .finish(),
                )
                .finish(),
        )
        .with_height(HEADING_HEIGHT)
        .finish();

        let count = list.setting.choices.len();
        let mut choices = Flex::column()
            .with_children((0..count).map(|choice| self.render_choice(index, list, choice, app)))
            .finish();
        if count > MAX_VISIBLE_ROWS {
            choices = ConstrainedBox::new(
                ClippedScrollable::vertical(
                    list.scroll_state.clone(),
                    Container::new(choices)
                        .with_padding_right(SCROLLBAR_GUTTER)
                        .finish(),
                    ScrollbarWidth::Auto,
                    theme.nonactive_ui_detail().into(),
                    theme.active_ui_detail().into(),
                    Fill::None,
                )
                .with_overlayed_scrollbar()
                .finish(),
            )
            .with_height(MAX_VISIBLE_ROWS as f32 * ROW_HEIGHT)
            .finish();
        }

        Container::new(
            ConstrainedBox::new(
                Flex::column()
                    .with_child(heading)
                    .with_child(choices)
                    .finish(),
            )
            .with_width(list.width)
            .finish(),
        )
        .with_uniform_padding(CARD_PADDING)
        .with_background(theme.surface_1())
        .with_border(Border::all(1.).with_border_fill(theme.outline()))
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(12.)))
        .finish()
    }
}

impl Entity for AgentSettingsPicker {
    type Event = AgentSettingsPickerEvent;
}

impl TypedActionView for AgentSettingsPicker {
    type Action = AgentSettingsPickerAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        match action {
            AgentSettingsPickerAction::Up => self.move_by(-1),
            AgentSettingsPickerAction::Down => self.move_by(1),
            AgentSettingsPickerAction::Left => {
                self.move_to_list(self.cursor.0.saturating_sub(1));
            }
            AgentSettingsPickerAction::Right => self.move_to_list(self.cursor.0 + 1),
            AgentSettingsPickerAction::Confirm => {
                let (list, choice) = self.cursor;
                self.choose(list, choice, ctx);
            }
            AgentSettingsPickerAction::Choose { list, choice } => self.choose(*list, *choice, ctx),
            AgentSettingsPickerAction::Dismiss => {
                ctx.emit(AgentSettingsPickerEvent::Closed { return_focus: true });
            }
        }
        ctx.notify();
    }
}

impl View for AgentSettingsPicker {
    fn ui_name() -> &'static str {
        "AgentSettingsPicker"
    }

    fn on_blur(&mut self, _blur_ctx: &BlurContext, ctx: &mut ViewContext<Self>) {
        if !ctx.is_self_or_child_focused() {
            ctx.emit(AgentSettingsPickerEvent::Closed {
                return_focus: false,
            });
        }
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let mut cards = Flex::row()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::End);
        for (index, list) in self.lists.iter().enumerate() {
            let card = self.render_list(index, list, app);
            // The next setting's card belongs to the current choice, and stands level with it.
            let raised = index
                .checked_sub(1)
                .and_then(|index| self.lists.get(index))
                .map(|before| {
                    let row_top = before.current() as f32 * ROW_HEIGHT
                        - before.scroll_state.scroll_start().as_f32();
                    raise_beside(before.card_height(), list.card_height(), row_top)
                });
            cards.add_child(match raised {
                Some(raised) => Container::new(card)
                    .with_margin_left(4.)
                    .with_margin_bottom(raised)
                    .finish(),
                None => card,
            });
        }
        // Keeps the click that closes the card from also reaching the button that opens it.
        Dismiss::new(cards.finish())
            .on_dismiss(|ctx, _| ctx.dispatch_typed_action(AgentSettingsPickerAction::Dismiss))
            .prevent_interaction_with_other_elements()
            .finish()
    }
}

#[cfg(test)]
#[path = "agent_settings_picker_tests.rs"]
mod tests;
