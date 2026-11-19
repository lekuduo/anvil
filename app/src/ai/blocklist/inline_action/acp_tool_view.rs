//! Native presentation for calls owned and executed by an ACP agent.

use std::path::{Path, PathBuf};

use acp_bridge::tool::{self, DisplayBlock, DisplayKind, ToolCall, ToolCallStatus};
use ai_types::AIConversationId;
use base64::Engine as _;
use ui_components::lightbox;
use warp_core::ui::Icon;
use warp_core::ui::appearance::Appearance;
use warp_editor::content::buffer::InitialBufferState;
use warp_editor::render::element::VerticalExpansionBehavior;
use warp_util::path::LineAndColumnArg;
use warpui::assets::asset_cache::{AssetCache, AssetSource};
use warpui::clipboard::ClipboardContent;
use warpui::elements::new_scrollable::{NewScrollable, ScrollableAppearance, SingleAxisConfig};
use warpui::elements::{
    ChildView, ClippedScrollStateHandle, ConstrainedBox, Container, CrossAxisAlignment, Flex,
    ParentElement, ScrollbarWidth, Text,
};
use warpui::image_cache::{CacheOption, ImageType};
use warpui::{
    AppContext, Element, Entity, SingletonEntity, TypedActionView, View, ViewContext, ViewHandle,
};

use super::inline_action_header::{ExpandedConfig, HeaderConfig, InteractionMode};
#[cfg(not(target_family = "wasm"))]
use super::{acp_audio_view::AcpAudioView, acp_terminal_view::AcpTerminalView};
use crate::code::editor::view::{CodeEditorRenderOptions, CodeEditorView};
use crate::editor::InteractionState;
use crate::ui_components::blended_colors;
use crate::view_components::action_button::{ActionButton, ButtonSize, NakedTheme};
use crate::workspace::WorkspaceAction;

const MAX_MEDIA_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug)]
pub enum AcpToolAction {
    ToggleExpanded,
    Copy(usize),
    Preview(usize),
    OpenLink(usize),
    OpenImage(usize),
    Save(usize),
    ViewInput,
    ViewRawOutput,
}

struct Part {
    block: DisplayBlock,
    editor: Option<ViewHandle<CodeEditorView>>,
    asset: Option<AssetSource>,
    buttons: Vec<ViewHandle<ActionButton>>,
    editor_lines: usize,
    #[cfg(not(target_family = "wasm"))]
    audio: Option<ViewHandle<AcpAudioView>>,
    #[cfg(not(target_family = "wasm"))]
    terminal: Option<ViewHandle<AcpTerminalView>>,
}

pub struct AcpToolView {
    call: ToolCall,
    conversation_id: AIConversationId,
    expanded: bool,
    mouse: warpui::elements::MouseStateHandle,
    scroll: ClippedScrollStateHandle,
    parts: Vec<Part>,
    dirty: bool,
    message: Option<String>,
    agent_working: bool,
    detail_buttons: Vec<ViewHandle<ActionButton>>,
    asset_prefix: String,
}

impl AcpToolView {
    pub fn new(
        call: ToolCall,
        agent_working: bool,
        conversation_id: AIConversationId,
        ctx: &mut ViewContext<Self>,
    ) -> Self {
        let detail_buttons = [
            ("View input", AcpToolAction::ViewInput),
            ("View raw result", AcpToolAction::ViewRawOutput),
        ]
        .into_iter()
        .map(|(label, action)| {
            ctx.add_typed_action_view(|_| {
                ActionButton::new(label, NakedTheme)
                    .with_icon(Icon::InlineCode)
                    .with_size(ButtonSize::Small)
                    .on_click(move |ctx| ctx.dispatch_typed_action(action.clone()))
            })
        })
        .collect();
        Self {
            call,
            conversation_id,
            expanded: false,
            mouse: Default::default(),
            scroll: Default::default(),
            parts: Vec::new(),
            dirty: true,
            message: None,
            agent_working,
            detail_buttons,
            asset_prefix: uuid::Uuid::new_v4().to_string(),
        }
    }

    pub fn update_activity(&mut self, agent_working: bool, ctx: &mut ViewContext<Self>) {
        if self.agent_working != agent_working {
            self.agent_working = agent_working;
            ctx.notify();
        }
    }

    pub fn update(&mut self, call: ToolCall, ctx: &mut ViewContext<Self>) {
        if self.call == call {
            return;
        }
        self.dirty |= self.call.content != call.content
            || self.call.locations != call.locations
            || self.call.raw_output != call.raw_output
            || self.call.raw_input != call.raw_input
            || self.call.kind != call.kind
            || self.call.name != call.name
            || self.call.title != call.title;
        self.call = call;
        if self.expanded {
            self.prepare(ctx);
        }
        ctx.notify();
    }

    fn prepare(&mut self, ctx: &mut ViewContext<Self>) {
        if !self.dirty {
            #[cfg(not(target_family = "wasm"))]
            for part in &self.parts {
                if let DisplayBlock::Terminal { id } = &part.block
                    && let Some(view) = &part.terminal
                {
                    let live = crate::ai::acp_sessions::AcpSessions::as_ref(ctx)
                        .get(&self.conversation_id)
                        .and_then(|session| session.read(ctx, |session, _| session.terminal(id)));
                    let saved = self
                        .call
                        .meta
                        .as_ref()
                        .and_then(|meta| meta.get(tool::TERMINAL_OUTPUT_KEY))
                        .and_then(|outputs| outputs.get(id));
                    view.update(ctx, |view, ctx| view.update_source(live, saved, ctx));
                }
            }
            return;
        }
        let blocks = tool::display_blocks(&self.call);
        let old_parts = std::mem::take(&mut self.parts);
        self.parts = blocks.into_iter().enumerate().map(|(index, block)| {
            let old = old_parts.get(index);
            let editor = match &block {
                DisplayBlock::Text { text, path, line, base, .. } => {
                    let editor = old.filter(|part| matches!(&part.block, DisplayBlock::Text { path: old_path, base: old_base, .. } if old_path == path && old_base.is_some() == base.is_some())).and_then(|part| part.editor.clone()).unwrap_or_else(|| {
                        ctx.add_typed_action_view(|ctx| {
                            let mut editor = CodeEditorView::new(None, None,
                                CodeEditorRenderOptions::new(VerticalExpansionBehavior::FillMaxHeight).lazy_layout(), ctx);
                            editor.set_interaction_state(InteractionState::Selectable, ctx);
                            editor.set_show_current_line_highlights(false, ctx);
                            editor.set_show_nav_bar(false);
                            editor
                        })
                    });
                    if old.is_none_or(|part| part.block != block) {
                        editor.update(ctx, |editor, ctx| {
                            editor.reset(InitialBufferState::plain_text(text), ctx);
                            editor.set_starting_line_number(line.map(|line| line as usize));
                            if let Some(path) = path { editor.set_language_with_local_path(Path::new(path), ctx); }
                            if let Some(base) = base { editor.set_base(base, true, ctx); }
                        });
                    }
                    Some(editor)
                }
                DisplayBlock::Link { .. } | DisplayBlock::Image { .. } | DisplayBlock::Binary { .. } | DisplayBlock::Terminal { .. } => None,
            };
            let asset = match &block {
                DisplayBlock::Image { data, mime_type } if mime_type.starts_with("image/") => {
                    if let Some(part) = old.filter(|part| part.block == block) { part.asset.clone() }
                    else if let Some(bytes) = decode_media(data) {
                        let id = format!("acp-tool-{}-{index}", self.asset_prefix);
                        AssetCache::handle(ctx).update(ctx, |cache, ctx| cache.insert_raw_asset_bytes::<ImageType>(id.clone(), &bytes, ctx));
                        Some(AssetSource::Raw { id })
                    } else { None }
                }
                _ => None,
            };
            let mut buttons = Vec::new();
            let actions = match &block {
                DisplayBlock::Text { .. } => vec![("Copy", Icon::Copy, AcpToolAction::Copy(index)), ("View full text", Icon::Maximize, AcpToolAction::Preview(index))],
                DisplayBlock::Link { uri, line, .. } => {
                    if local_location(uri, *line).is_some() || is_web_url(uri) {
                        vec![("Open", Icon::LinkExternal, AcpToolAction::OpenLink(index)), ("Copy link", Icon::Copy, AcpToolAction::Copy(index))]
                    } else {
                        vec![("Copy URI", Icon::Copy, AcpToolAction::Copy(index))]
                    }
                },
                DisplayBlock::Image { .. } => vec![("View image", Icon::LinkExternal, AcpToolAction::OpenImage(index)), ("Save", Icon::Download, AcpToolAction::Save(index))],
                DisplayBlock::Binary { .. } => vec![("Save", Icon::Download, AcpToolAction::Save(index))],
                DisplayBlock::Terminal { .. } => vec![("Copy ID", Icon::Copy, AcpToolAction::Copy(index))],
            };
            if let Some(part) = old.filter(|part| std::mem::discriminant(&part.block) == std::mem::discriminant(&block) && part.buttons.len() == actions.len()) {
                buttons = part.buttons.clone();
            } else {
                for (label, icon, action) in actions {
                    buttons.push(ctx.add_typed_action_view(|_| ActionButton::new(label, NakedTheme).with_icon(icon).with_size(ButtonSize::Small).on_click(move |ctx| ctx.dispatch_typed_action(action.clone()))));
                }
            }
            let editor_lines = match &block {
                DisplayBlock::Text { text, base, .. } => preview_lines(text).max(base.as_deref().map(preview_lines).unwrap_or(0)),
                _ => 0,
            };
            #[cfg(not(target_family = "wasm"))]
            let audio = if let DisplayBlock::Binary { data, mime_type, .. } = &block {
                if mime_type.starts_with("audio/") {
                    old.filter(|part| part.block == block).and_then(|part| part.audio.clone()).or_else(|| Some(ctx.add_typed_action_view(|ctx| AcpAudioView::new(data.clone(), ctx))))
                } else { None }
            } else { None };
            #[cfg(not(target_family = "wasm"))]
            let terminal = if let DisplayBlock::Terminal { id } = &block {
                let live = crate::ai::acp_sessions::AcpSessions::as_ref(ctx).get(&self.conversation_id).and_then(|session| session.read(ctx, |session, _| session.terminal(id)));
                let saved = self.call.meta.as_ref().and_then(|meta| meta.get(tool::TERMINAL_OUTPUT_KEY)).and_then(|outputs| outputs.get(id));
                if let Some(view) = old.filter(|part| part.block == block).and_then(|part| part.terminal.clone()) {
                    view.update(ctx, |view, ctx| view.update_source(live, saved, ctx));
                    Some(view)
                } else { Some(ctx.add_typed_action_view(|ctx| AcpTerminalView::new(live, saved, ctx))) }
            } else { None };
            Part { block, editor, asset, buttons, editor_lines,
                #[cfg(not(target_family = "wasm"))] audio,
                #[cfg(not(target_family = "wasm"))] terminal,
            }
        }).collect();
        self.dirty = false;
    }

    fn copy_text(&self, index: usize) -> Option<String> {
        match &self.parts.get(index)?.block {
            DisplayBlock::Text { text, .. } => Some(text.clone()),
            DisplayBlock::Link { uri, .. } => Some(uri.clone()),
            DisplayBlock::Terminal { id } => Some(id.clone()),
            DisplayBlock::Image { .. } | DisplayBlock::Binary { .. } => None,
        }
    }

    fn save(&mut self, index: usize, ctx: &mut ViewContext<Self>) {
        let Some(part) = self.parts.get(index) else {
            return;
        };
        let (data, mime) = match &part.block {
            DisplayBlock::Image { data, mime_type }
            | DisplayBlock::Binary {
                data, mime_type, ..
            } => (data, mime_type),
            _ => return,
        };
        let Some(bytes) = decode_media(data) else {
            self.message =
                Some("The attachment is invalid or exceeds the preview size limit.".to_owned());
            ctx.notify();
            return;
        };
        #[cfg(feature = "local_fs")]
        {
            let extension = match mime.as_str() {
                "image/png" => "png",
                "image/jpeg" => "jpg",
                "image/gif" => "gif",
                "image/webp" => "webp",
                "audio/wav" => "wav",
                "audio/mpeg" => "mp3",
                "audio/ogg" => "ogg",
                "audio/flac" => "flac",
                "application/pdf" => "pdf",
                "application/json" => "json",
                "text/plain" => "txt",
                _ => "bin",
            };
            let config = warpui::platform::SaveFilePickerConfiguration::new()
                .with_default_filename(format!("agent-attachment.{extension}"));
            ctx.open_save_file_picker(
                move |path, _, ctx| {
                    let Some(path) = path else {
                        return;
                    };
                    ctx.spawn(
                        async move { tokio::fs::write(path, bytes).await },
                        |view, result, ctx| {
                            view.message = Some(
                                if result.is_ok() {
                                    "Attachment saved."
                                } else {
                                    "Could not save attachment."
                                }
                                .to_owned(),
                            );
                            ctx.notify();
                        },
                    );
                },
                config,
            );
        }
        #[cfg(not(feature = "local_fs"))]
        {
            let _ = (bytes, mime);
            self.message = Some("Saving attachments is unavailable on this platform.".to_owned());
            ctx.notify();
        }
    }
}

impl Entity for AcpToolView {
    type Event = ();
}

impl View for AcpToolView {
    fn ui_name() -> &'static str {
        "AcpToolView"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let kind = tool::display_kind(&self.call);
        let icon = match kind {
            DisplayKind::Command => Icon::Terminal,
            DisplayKind::File => Icon::File,
            DisplayKind::Edit => Icon::Pencil,
            DisplayKind::Search => Icon::Search,
            DisplayKind::Web => Icon::Globe,
            DisplayKind::Resource => Icon::Link,
            DisplayKind::Skill => Icon::BookOpen,
            DisplayKind::Think => Icon::Lightbulb,
            DisplayKind::Other if self.call.content.iter().any(|item| matches!(item, tool::ToolCallContent::Content(content) if matches!(content.content, tool::ContentBlock::Image(_)))) => Icon::Image,
            DisplayKind::Other if self.call.content.iter().any(|item| matches!(item, tool::ToolCallContent::Content(content) if matches!(content.content, tool::ContentBlock::Resource(_) | tool::ContentBlock::ResourceLink(_)))) => Icon::Link,
            DisplayKind::Other => Icon::Tool,
        };
        let (state, tone) = match self.call.status {
            ToolCallStatus::Pending | ToolCallStatus::InProgress if !self.agent_working => (
                "Stopped",
                blended_colors::text_sub(theme, theme.surface_2()),
            ),
            ToolCallStatus::Pending => (
                "Pending",
                blended_colors::text_sub(theme, theme.surface_2()),
            ),
            ToolCallStatus::InProgress => ("Running", theme.ansi_fg_yellow()),
            ToolCallStatus::Completed => ("Done", theme.ansi_fg_green()),
            ToolCallStatus::Failed => ("Failed", theme.ansi_fg_red()),
            _ => (
                "Unknown",
                blended_colors::text_sub(theme, theme.surface_2()),
            ),
        };
        let title = tool::summary(&self.call);
        let header = HeaderConfig::new(title, app)
            .with_icon(warpui::elements::Icon::new(icon.into(), tone))
            .with_badge(state.to_owned())
            .with_interaction_mode(InteractionMode::ManuallyExpandable(
                ExpandedConfig::new(self.expanded, self.mouse.clone()).with_toggle_callback(
                    |ctx| ctx.dispatch_typed_action(AcpToolAction::ToggleExpanded),
                ),
            ));
        let mut column = Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(header.render(app));
        if self.expanded {
            let mut body = Flex::column().with_cross_axis_alignment(CrossAxisAlignment::Stretch);
            let mut details = Flex::row();
            if self.call.raw_input.is_some() {
                details.add_child(ChildView::new(&self.detail_buttons[0]).finish());
            }
            if self.call.raw_output.is_some() {
                details.add_child(ChildView::new(&self.detail_buttons[1]).finish());
            }
            body.add_child(details.finish());
            for part in &self.parts {
                let label = match &part.block {
                    DisplayBlock::Text { title, .. } => title.clone(),
                    DisplayBlock::Link { label, line, .. } => match line {
                        Some(line) => format!("{label}:{line}"),
                        None => label.clone(),
                    },
                    DisplayBlock::Image { mime_type, .. } => mime_type.clone(),
                    DisplayBlock::Binary {
                        label, mime_type, ..
                    } => format!("{label} · {mime_type}"),
                    DisplayBlock::Terminal { id } => format!("Terminal · {id}"),
                };
                let mut row = Flex::row()
                    .with_cross_axis_alignment(CrossAxisAlignment::Center)
                    .with_child(
                        warpui::elements::Expanded::new(
                            1.,
                            Text::new(
                                label,
                                appearance.ui_font_family(),
                                appearance.monospace_font_size() - 1.,
                            )
                            .with_color(blended_colors::text_sub(theme, theme.background()))
                            .finish(),
                        )
                        .finish(),
                    );
                for button in &part.buttons {
                    row.add_child(ChildView::new(button).finish());
                }
                body.add_child(Container::new(row.finish()).with_padding_top(8.).finish());
                #[cfg(not(target_family = "wasm"))]
                if let Some(audio) = &part.audio {
                    body.add_child(ChildView::new(audio).finish());
                }
                #[cfg(not(target_family = "wasm"))]
                if let Some(terminal) = &part.terminal {
                    body.add_child(ChildView::new(terminal).finish());
                }
                if let Some(editor) = &part.editor {
                    body.add_child(
                        ConstrainedBox::new(ChildView::new(editor).finish())
                            .with_height(
                                (part.editor_lines as f32 * appearance.monospace_font_size() * 1.5
                                    + 20.)
                                    .clamp(56., 240.),
                            )
                            .finish(),
                    );
                }
                if let Some(asset) = &part.asset {
                    body.add_child(
                        ConstrainedBox::new(
                            warpui::elements::Image::new(asset.clone(), CacheOption::BySize)
                                .contain()
                                .finish(),
                        )
                        .with_height(240.)
                        .finish(),
                    );
                } else if matches!(part.block, DisplayBlock::Image { .. }) {
                    body.add_child(
                        Text::new(
                            "Image preview unavailable".to_owned(),
                            appearance.ui_font_family(),
                            appearance.monospace_font_size(),
                        )
                        .with_color(theme.ui_error_color())
                        .finish(),
                    );
                }
            }
            if self.parts.is_empty() {
                body.add_child(
                    Text::new(
                        if self.agent_working
                            && matches!(
                                self.call.status,
                                ToolCallStatus::Pending | ToolCallStatus::InProgress
                            )
                        {
                            "Waiting for output…"
                        } else {
                            "No output reported."
                        }
                        .to_owned(),
                        appearance.ui_font_family(),
                        appearance.monospace_font_size(),
                    )
                    .with_color(blended_colors::text_sub(theme, theme.background()))
                    .finish(),
                );
            }
            if let Some(message) = &self.message {
                body.add_child(
                    Text::new(
                        message.clone(),
                        appearance.ui_font_family(),
                        appearance.monospace_font_size(),
                    )
                    .finish(),
                );
            }
            let scroll = NewScrollable::vertical(
                SingleAxisConfig::Clipped {
                    handle: self.scroll.clone(),
                    child: body.finish(),
                },
                theme.nonactive_ui_detail().into(),
                theme.active_ui_detail().into(),
                warpui::elements::Fill::None,
            )
            .with_vertical_scrollbar(ScrollableAppearance::new(ScrollbarWidth::Auto, false))
            .with_propagate_mousewheel_if_not_handled(true)
            .finish();
            column.add_child(
                Container::new(ConstrainedBox::new(scroll).with_max_height(560.).finish())
                    .with_horizontal_padding(16.)
                    .with_vertical_padding(10.)
                    .with_background(theme.background())
                    .finish(),
            );
        }
        column.finish()
    }
}

impl TypedActionView for AcpToolView {
    type Action = AcpToolAction;
    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        match action {
            AcpToolAction::ToggleExpanded => {
                self.expanded = !self.expanded;
                #[cfg(not(target_family = "wasm"))]
                for part in &self.parts {
                    if !self.expanded
                        && let Some(audio) = &part.audio
                    {
                        audio.read(ctx, |audio, _| audio.pause());
                    }
                    if let Some(terminal) = &part.terminal {
                        terminal.update(ctx, |terminal, ctx| {
                            terminal.set_visible(self.expanded, ctx)
                        });
                    }
                }
                if self.expanded {
                    self.prepare(ctx);
                }
                ctx.notify();
            }
            AcpToolAction::Copy(index) => {
                if let Some(text) = self.copy_text(*index) {
                    ctx.clipboard().write(ClipboardContent::plain_text(text));
                }
            }
            AcpToolAction::Preview(index) => {
                if let Some(text) = self.copy_text(*index) {
                    ctx.dispatch_typed_action(&WorkspaceAction::OpenTextPreview { text });
                }
            }
            AcpToolAction::OpenLink(index) => {
                if let Some(Part {
                    block: DisplayBlock::Link { uri, line, .. },
                    ..
                }) = self.parts.get(*index)
                {
                    if let Some((path, line_and_column)) = local_location(uri, *line) {
                        ctx.dispatch_typed_action(&WorkspaceAction::OpenFileInNewTab {
                            full_path: path,
                            line_and_column,
                        });
                    } else if is_web_url(uri) {
                        ctx.open_url(uri);
                    } else {
                        ctx.clipboard()
                            .write(ClipboardContent::plain_text(uri.clone()));
                    }
                }
            }
            AcpToolAction::OpenImage(index) => {
                if let Some(asset) = self.parts.get(*index).and_then(|part| part.asset.clone()) {
                    ctx.dispatch_typed_action(&WorkspaceAction::OpenLightbox {
                        images: vec![lightbox::LightboxImage {
                            source: lightbox::LightboxImageSource::Resolved {
                                asset_source: asset,
                            },
                            description: Some(self.call.title.clone()),
                        }],
                        initial_index: 0,
                    });
                }
            }
            AcpToolAction::Save(index) => self.save(*index, ctx),
            AcpToolAction::ViewInput | AcpToolAction::ViewRawOutput => {
                let value = match action {
                    AcpToolAction::ViewInput => self.call.raw_input.as_ref(),
                    _ => self.call.raw_output.as_ref(),
                };
                if let Some(value) = value {
                    let text = value
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| serde_json::to_string_pretty(value).unwrap_or_default());
                    ctx.dispatch_typed_action(&WorkspaceAction::OpenTextPreview { text });
                }
            }
        }
    }
}

pub(super) fn decode_media(data: &str) -> Option<Vec<u8>> {
    if data.len() > MAX_MEDIA_BYTES * 4 / 3 + 4 {
        return None;
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    (decoded.len() <= MAX_MEDIA_BYTES).then_some(decoded)
}

fn is_web_url(uri: &str) -> bool {
    uri.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    }) && url::Url::parse(uri)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
}

fn local_location(uri: &str, line: Option<u32>) -> Option<(PathBuf, Option<LineAndColumnArg>)> {
    let path = PathBuf::from(uri);
    let path = if path.is_absolute() {
        path
    } else {
        url::Url::parse(uri).ok()?.to_file_path().ok()?
    };
    if !path.is_absolute() {
        return None;
    }
    Some((
        path,
        line.map(|line| LineAndColumnArg {
            line_num: line.max(1) as usize,
            column_num: None,
        }),
    ))
}

fn preview_lines(text: &str) -> usize {
    1 + text
        .bytes()
        .take(20_000)
        .filter(|byte| *byte == b'\n')
        .take(12)
        .count()
}

#[cfg(test)]
#[path = "acp_tool_view_tests.rs"]
mod tests;
