//! The side panel showing a saved reply, drawn the way the conversation drew it.
//!
//! The reply is kept as markdown, which is split into text, code and tables by the same parser
//! the conversation uses and drawn by the same renderer, so it reads as it did there.
use warp_core::ui::appearance::Appearance;
use warp_core::ui::theme::color::internal_colors;
use warpui::clipboard::ClipboardContent;
use warpui::elements::new_scrollable::{NewScrollable, ScrollableAppearance, SingleAxisConfig};
use warpui::elements::{
    Border, ClippedScrollStateHandle, Container, CornerRadius, CrossAxisAlignment, Flex,
    Hoverable, MouseStateHandle, ParentElement, Radius, ScrollbarWidth, Text,
};
use warpui::fonts::{Properties, Weight};
use warpui::platform::Cursor;
use warpui::{AppContext, Element, Entity, SingletonEntity, TypedActionView, View, ViewContext};

use crate::ai::agent::AIAgentTextSection;
use crate::ai::agent::conversation::AIConversationId;
use crate::ai::agent::util::parse_markdown_into_text_and_code_sections;
use crate::ai::agent_conversations_model::{
    AgentConversationEntryId, AgentConversationNavigationSubject, AgentConversationsModel,
};
use crate::ai::blocklist::block::TableSectionHandles;
use crate::ai::blocklist::block::secret_redaction::SecretRedactionState;
use crate::ai::blocklist::block::view_impl::common::{TextSectionsProps, render_text_sections};
use crate::ai::blocklist::code_block::CodeSnippetButtonHandles;
use crate::ai::saved_replies::{self, SavedReply};
use crate::ui_components::blended_colors;
use crate::workspace::WorkspaceAction;

const PADDING: f32 = 18.;

#[derive(Clone, Debug)]
pub enum SavedReplyPanelAction {
    CopyReply,
    CopyCode(String),
    OpenConversation,
    Unsave,
}

fn copy_code(code: String) -> SavedReplyPanelAction {
    SavedReplyPanelAction::CopyCode(code)
}

pub struct SavedReplyPanel {
    reply: Option<SavedReply>,
    sections: Vec<AIAgentTextSection>,
    table_handles: Vec<TableSectionHandles>,
    code_button_handles: Vec<CodeSnippetButtonHandles>,
    secret_redaction_state: SecretRedactionState,
    copy_mouse_state: MouseStateHandle,
    open_mouse_state: MouseStateHandle,
    unsave_mouse_state: MouseStateHandle,
    scroll_state: ClippedScrollStateHandle,
}

impl SavedReplyPanel {
    pub fn new(_ctx: &mut ViewContext<Self>) -> Self {
        Self {
            reply: None,
            sections: Vec::new(),
            table_handles: Vec::new(),
            code_button_handles: Vec::new(),
            secret_redaction_state: SecretRedactionState::default(),
            copy_mouse_state: MouseStateHandle::default(),
            open_mouse_state: MouseStateHandle::default(),
            unsave_mouse_state: MouseStateHandle::default(),
            scroll_state: ClippedScrollStateHandle::default(),
        }
    }

    /// Shows the saved reply `id`.
    pub fn show(&mut self, id: &str, ctx: &mut ViewContext<Self>) {
        self.reply = saved_replies::get(id);
        self.sections = self
            .reply
            .as_ref()
            .map(|reply| parse_markdown_into_text_and_code_sections(&reply.answer))
            .unwrap_or_default();
        let count = |is_kind: fn(&AIAgentTextSection) -> bool| {
            self.sections.iter().filter(|section| is_kind(section)).count()
        };
        let tables = count(|section| matches!(section, AIAgentTextSection::Table { .. }));
        let codes = count(|section| matches!(section, AIAgentTextSection::Code { .. }));
        self.table_handles = vec![TableSectionHandles::default(); tables];
        self.code_button_handles = vec![CodeSnippetButtonHandles::default(); codes];
        self.scroll_state = ClippedScrollStateHandle::default();
        ctx.notify();
    }

    /// The conversation the shown reply was given in, while it still exists.
    fn conversation(&self, app: &AppContext) -> Option<WorkspaceAction> {
        let id = self.reply.as_ref()?.conversation_id.clone()?;
        let id = AIConversationId::try_from(id).ok()?;
        AgentConversationsModel::resolve_open_action(
            AgentConversationNavigationSubject::Entry(AgentConversationEntryId::Conversation(id)),
            None,
            app,
        )
    }
}

impl Entity for SavedReplyPanel {
    type Event = ();
}

impl TypedActionView for SavedReplyPanel {
    type Action = SavedReplyPanelAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        match action {
            SavedReplyPanelAction::CopyReply => {
                if let Some(reply) = &self.reply {
                    ctx.clipboard()
                        .write(ClipboardContent::plain_text(reply.answer.clone()));
                }
            }
            SavedReplyPanelAction::CopyCode(code) => {
                ctx.clipboard()
                    .write(ClipboardContent::plain_text(code.clone()));
            }
            SavedReplyPanelAction::OpenConversation => {
                if let Some(action) = self.conversation(ctx) {
                    ctx.dispatch_typed_action(&action);
                }
            }
            SavedReplyPanelAction::Unsave => {
                if let Some(reply) = self.reply.take() {
                    saved_replies::remove(&reply.id);
                    self.sections.clear();
                    ctx.dispatch_typed_action(&WorkspaceAction::SavedRepliesChanged);
                }
                ctx.notify();
            }
        }
    }
}

impl View for SavedReplyPanel {
    fn ui_name() -> &'static str {
        "SavedReplyPanel"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let surface = theme.background();
        let font = appearance.ui_font_family();
        let size = appearance.ui_font_size();
        let sub_text = blended_colors::text_sub(theme, surface);

        let Some(reply) = &self.reply else {
            return Container::new(
                Text::new_inline("This reply is no longer saved.", font, size)
                    .with_color(sub_text)
                    .finish(),
            )
            .with_uniform_padding(PADDING)
            .finish();
        };

        let mut column = Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_spacing(12.);
        column.add_child(
            Text::new(reply.title.clone(), font, size + 4.)
                .with_style(Properties::default().weight(Weight::Bold))
                .with_color(blended_colors::text_main(theme, surface))
                .finish(),
        );
        column.add_child(
            Text::new_inline(meta_line(reply), font, size - 1.)
                .with_color(sub_text)
                .finish(),
        );

        let mut buttons = Flex::row().with_spacing(8.);
        buttons.add_child(text_button(
            "Copy",
            self.copy_mouse_state.clone(),
            SavedReplyPanelAction::CopyReply,
            app,
        ));
        if self.conversation(app).is_some() {
            buttons.add_child(text_button(
                "Open conversation",
                self.open_mouse_state.clone(),
                SavedReplyPanelAction::OpenConversation,
                app,
            ));
        }
        buttons.add_child(text_button(
            "Remove",
            self.unsave_mouse_state.clone(),
            SavedReplyPanelAction::Unsave,
            app,
        ));
        column.add_child(buttons.finish());

        if !reply.question.trim().is_empty() {
            column.add_child(
                Container::new(
                    Text::new(reply.question.clone(), font, size)
                        .with_color(sub_text)
                        .finish(),
                )
                .with_uniform_padding(10.)
                .with_background(internal_colors::fg_overlay_1(theme))
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
                .finish(),
            );
        }

        let (mut text_index, mut code_index, mut table_index, mut image_index) = (0, 0, 0, 0);
        column.add_child(render_text_sections(
            TextSectionsProps {
                is_restored: true,
                starting_text_section_index: &mut text_index,
                starting_code_section_index: &mut code_index,
                starting_table_section_index: &mut table_index,
                starting_image_section_index: &mut image_index,
                sections: &self.sections,
                selectable: false,
                text_color: blended_colors::text_main(theme, theme.surface_1()),
                is_ai_input_enabled: false,
                find_context: None,
                shell_launch_data: None,
                current_working_directory: reply.cwd.as_ref(),
                embedded_code_editor_views: &[],
                code_snippet_button_handles: &self.code_button_handles,
                table_section_handles: &self.table_handles,
                image_section_tooltip_handles: &[],
                open_code_block_action_factory: None,
                copy_code_action_factory: Some(&copy_code),
                detected_links: None,
                secret_redaction_state: &self.secret_redaction_state,
                is_selecting_text: false,
                item_spacing: 12.,
                #[cfg(feature = "local_fs")]
                resolved_code_block_paths: None,
                #[cfg(feature = "local_fs")]
                resolved_blocklist_image_sources: None,
            },
            app,
        ));

        NewScrollable::vertical(
            SingleAxisConfig::Clipped {
                handle: self.scroll_state.clone(),
                child: Container::new(column.finish())
                    .with_uniform_padding(PADDING)
                    .finish(),
            },
            theme.nonactive_ui_detail().into(),
            theme.active_ui_detail().into(),
            warpui::elements::Fill::None,
        )
        .with_vertical_scrollbar(ScrollableAppearance::new(ScrollbarWidth::Auto, false))
        .finish()
    }
}

/// Where and when the reply was saved.
pub(crate) fn meta_line(reply: &SavedReply) -> String {
    let saved_at = chrono::DateTime::from_timestamp_millis(reply.saved_at_ms as i64)
        .map(|at| {
            at.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default();
    match reply.cwd.as_deref() {
        Some(cwd) => format!("{} · {saved_at}", short_directory(cwd)),
        None => saved_at,
    }
}

/// The last component of `cwd`, which names the project.
fn short_directory(cwd: &str) -> String {
    std::path::Path::new(cwd)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(cwd)
        .to_owned()
}

fn text_button(
    label: &'static str,
    mouse_state: MouseStateHandle,
    action: SavedReplyPanelAction,
    app: &AppContext,
) -> Box<dyn Element> {
    let appearance = Appearance::as_ref(app);
    let theme = appearance.theme();
    let surface = theme.background();
    let font = appearance.ui_font_family();
    let size = appearance.ui_font_size();
    Hoverable::new(mouse_state, move |hover| {
        let mut container = Container::new(
            Text::new_inline(label, font, size - 1.)
                .with_color(blended_colors::text_main(theme, surface))
                .finish(),
        )
        .with_horizontal_padding(10.)
        .with_vertical_padding(4.)
        .with_border(Border::all(1.).with_border_fill(theme.surface_3()))
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)));
        if hover.is_hovered() {
            container = container.with_background(internal_colors::fg_overlay_1(theme));
        }
        container.finish()
    })
    .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
    .with_cursor(Cursor::PointingHand)
    .finish()
}
