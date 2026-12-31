//! The projects area below the tabs in the vertical tabs panel. Projects are folders the user
//! added; each lists the agent conversations that ran inside it.

mod grouping;
mod selection_bar;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use itertools::Itertools as _;
use pathfinder_geometry::vector::{Vector2F, vec2f};
use warp_cli::agent::Harness;
use warp_core::ui::theme::WarpTheme;
use warp_core::ui::theme::color::internal_colors;
use warpui::elements::{
    Border, ChildAnchor, ChildView, ConstrainedBox, Container, CornerRadius, CrossAxisAlignment,
    Element, Empty, Expanded, Fill, Flex, Highlight, Hoverable, MainAxisSize, MouseStateHandle,
    OffsetPositioning, ParentAnchor, ParentElement, ParentOffsetBounds, Radius, Shrinkable, Stack,
    Text,
};
use warpui::fonts::{Properties, Weight};
use warpui::platform::{Cursor, FilePickerConfiguration};
use warpui::ui_components::components::{UiComponent, UiComponentStyles};
use warpui::ui_components::text_input::TextInput;
use warpui::{
    AppContext, Entity, EventContext, ModelHandle, SingletonEntity, TypedActionView, View,
    ViewContext, ViewHandle, WindowId,
};

use self::grouping::{ProjectLabel, display_path, enclosing_project, project_labels};
pub use self::selection_bar::SelectionBar;
use super::conversation_list::view_model::{ConversationEntry, ConversationListViewModel};
use crate::ai::acp_session::conversation_harness;
use crate::ai::acp_session_store;
use crate::ai::acp_sessions::AcpSessions;
use crate::ai::active_agent_views_model::ActiveAgentViewsModel;
use crate::ai::agent::conversation::AIConversationId;
use crate::ai::agent_conversations_model::{
    AgentConversationEntry, AgentConversationEntryId, AgentConversationNavigationSubject,
    AgentConversationsModel,
};
use crate::ai::blocklist::BlocklistAIHistoryModel;
use crate::ai::conversation_rename::rename_conversation;
use crate::appearance::Appearance;
use crate::editor::{EditorView, Event as EditorEvent, SingleLineEditorOptions, TextOptions};
use crate::menu::{Event as MenuEvent, Menu, MenuItem, MenuItemFields};
use crate::projects::ProjectManagementModel;
use crate::terminal::view::context_menu::{last_local_agent, remember_local_agent};
use crate::terminal::view::local_agent_picker::{LocalAgentPicker, LocalAgentPickerEvent};
use crate::ui_components::agent_icon::{
    agent_conversation_entry_icon_variant, local_agent_icon_variant,
};
use crate::ui_components::buttons::icon_button;
use crate::ui_components::icon_with_status::{IconWithStatusVariant, render_icon_with_status};
use crate::ui_components::icons::Icon;
use crate::ui_components::menu_button::{MenuDirection, icon_button_with_context_menu};
use crate::ui_components::running_glow::{GlowPath, RunningGlow};
use crate::util::time_format::format_compact_duration_from_now_utc;
use crate::util::truncation::truncate_from_end;
use crate::view_components::DismissibleToast;
use crate::workspace::delete_conversation_confirmation_dialog::{
    ConversationToDelete, DeleteConversationDialogSource,
};
use crate::workspace::global_actions::ForkedConversationDestination;
use crate::workspace::{ActiveSession, ToastStack, WorkspaceAction};
use crate::workspaces::user_workspaces::UserWorkspaces;

/// How many conversations a section shows before "Show more". Open ones are never hidden.
const COLLAPSED_CONVERSATION_COUNT: usize = 5;
const MAX_TOOLTIP_LENGTH: usize = 80;
/// How long a conversation goes unused before it is offered for clearing out.
const STALE_AFTER: Duration = Duration::weeks(1);
const CHECKBOX_SIZE: f32 = 16.;

const ROW_HEIGHT: f32 = 40.;
const ROW_SPACING: f32 = 8.;
const ROW_CORNER_RADIUS: f32 = 4.;
const ROW_HORIZONTAL_PADDING: f32 = 8.;
const CONVERSATION_INDENT: f32 = 16.;
const PANEL_PADDING: f32 = 8.;
const FOLDER_ICON_SIZE: f32 = 18.;
const AGENT_ICON_SIZE: f32 = 24.;
const AGENT_ICON_OVERLAY_OVERHANG: f32 = 0.05;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SectionKey {
    Project(PathBuf),
    /// Conversations that ran outside of every project.
    Recent,
}

impl SectionKey {
    fn indent(&self) -> f32 {
        match self {
            Self::Project(_) => CONVERSATION_INDENT,
            Self::Recent => 0.,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuTarget {
    Project(PathBuf),
    Recent,
    Conversation(AgentConversationEntryId),
}

#[derive(Clone, Debug)]
pub enum ProjectsPanelAction {
    AddProject,
    RemoveProject(PathBuf),
    ToggleSection(SectionKey),
    ToggleShowAll(SectionKey),
    ToggleMenu(MenuTarget),
    ClickConversation {
        id: AgentConversationEntryId,
        extends_selection: bool,
        toggles_selection: bool,
    },
    SelectInSection(SectionKey),
    ToggleSelected(AgentConversationEntryId),
    CancelSelection,
    DeleteSelected,
    DeleteSection {
        key: SectionKey,
        is_stale_only: bool,
    },
    CloseConversation(AIConversationId),
    StartRename(AIConversationId),
    ForkConversation {
        id: AgentConversationEntryId,
        destination: ForkedConversationDestination,
    },
    DeleteConversation(AgentConversationEntryId),
    NewConversation(PathBuf),
    OpenTerminal(PathBuf),
}

pub enum ProjectsPanelEvent {
    /// The listed conversations, or which of them are open, changed.
    ConversationsChanged,
    SelectionChanged,
    CloseConversation(AIConversationId),
    NewConversation {
        directory: PathBuf,
        harness: Harness,
    },
    /// An agent that isn't installed was chosen; `command` installs it.
    InstallAgent {
        directory: PathBuf,
        command: &'static str,
    },
    OpenTerminal {
        directory: PathBuf,
    },
    DeleteConversations(DeleteConversationDialogSource),
}

struct ConversationRow {
    entry: ConversationEntry,
    local_id: Option<AIConversationId>,
    is_open: bool,
}

struct Section {
    key: SectionKey,
    label: ProjectLabel,
    rows: Vec<ConversationRow>,
}

#[derive(Clone, Default)]
struct ConversationMouseStates {
    row: MouseStateHandle,
    menu_button: MouseStateHandle,
    delete_button: MouseStateHandle,
}

#[derive(Clone, Default)]
struct SectionMouseStates {
    header: MouseStateHandle,
    menu_button: MouseStateHandle,
    add_button: MouseStateHandle,
    show_all: MouseStateHandle,
}

pub struct ProjectsPanelView {
    window_id: WindowId,
    view_model: ModelHandle<ConversationListViewModel>,
    search_query: String,
    sections: Vec<Section>,
    /// The local conversations in `sections`, and whether each is open.
    listed_conversations: HashMap<AIConversationId, bool>,
    /// Absent sections have never been expanded or collapsed.
    section_expansion: HashMap<SectionKey, bool>,
    fully_shown_sections: HashSet<SectionKey>,
    menu: ViewHandle<Menu<ProjectsPanelAction>>,
    menu_open_for: Option<MenuTarget>,
    /// The card asking which agent a new conversation in the given project is for, while open.
    agent_picker: Option<(PathBuf, ViewHandle<LocalAgentPicker>)>,
    rename_editor: ViewHandle<EditorView>,
    renaming: Option<AIConversationId>,
    /// The conversations picked to act on together, while the user is picking.
    selection: Option<HashSet<AgentConversationEntryId>>,
    /// Where a shift-click selects from.
    selection_anchor: Option<AgentConversationEntryId>,
    panel_mouse_state: MouseStateHandle,
    add_project_button: MouseStateHandle,
    section_mouse_states: HashMap<SectionKey, SectionMouseStates>,
    conversation_mouse_states: HashMap<AgentConversationEntryId, ConversationMouseStates>,
}

impl ProjectsPanelView {
    pub fn new(ctx: &mut ViewContext<Self>) -> Self {
        let window_id = ctx.window_id();
        let team_context_resolver = UserWorkspaces::team_context_resolver(ctx.handle());
        let view_model = ctx.add_model(move |ctx| {
            ConversationListViewModel::new(window_id, team_context_resolver, ctx)
        });
        ctx.subscribe_to_model(&view_model, |me, _, _, ctx| me.rebuild_sections(ctx));
        ctx.subscribe_to_model(&ActiveAgentViewsModel::handle(ctx), |me, _, _, ctx| {
            me.rebuild_sections(ctx)
        });
        ctx.subscribe_to_model(&ProjectManagementModel::handle(ctx), |me, _, _, ctx| {
            me.rebuild_sections(ctx)
        });
        // A conversation is known to be a local agent's only once its session starts.
        ctx.subscribe_to_model(&AcpSessions::handle(ctx), |_, _, _, ctx| ctx.notify());
        // A new conversation has no recorded directory, so its project is only known once its
        // terminal session reports one.
        ctx.observe(&ActiveSession::handle(ctx), |me, _, ctx| {
            me.rebuild_sections(ctx)
        });

        let menu = ctx.add_typed_action_view(|_| {
            Menu::new()
                .prevent_interaction_with_other_elements()
                .with_width(180.)
        });
        ctx.subscribe_to_view(&menu, |me, _, event, ctx| match event {
            MenuEvent::Close { .. } => {
                me.menu_open_for = None;
                ctx.notify();
            }
            MenuEvent::ItemSelected | MenuEvent::ItemHovered => {}
        });

        let rename_editor = ctx.add_typed_action_view(|ctx| {
            let appearance = Appearance::as_ref(ctx);
            EditorView::single_line(
                SingleLineEditorOptions {
                    text: TextOptions::ui_text(Some(title_font_size(appearance)), appearance),
                    select_all_on_focus: true,
                    clear_selections_on_blur: true,
                    ..Default::default()
                },
                ctx,
            )
        });
        ctx.subscribe_to_view(&rename_editor, |me, _, event, ctx| match event {
            EditorEvent::Blurred | EditorEvent::Enter => me.finish_rename(ctx),
            EditorEvent::Escape => {
                me.renaming = None;
                ctx.notify();
            }
            _ => {}
        });

        let mut view = Self {
            window_id,
            view_model,
            search_query: String::new(),
            sections: Vec::new(),
            listed_conversations: HashMap::new(),
            section_expansion: HashMap::from([(SectionKey::Recent, true)]),
            fully_shown_sections: HashSet::new(),
            menu,
            menu_open_for: None,
            agent_picker: None,
            rename_editor,
            renaming: None,
            selection: None,
            selection_anchor: None,
            panel_mouse_state: MouseStateHandle::default(),
            add_project_button: MouseStateHandle::default(),
            section_mouse_states: HashMap::new(),
            conversation_mouse_states: HashMap::new(),
        };
        view.rebuild_sections(ctx);
        view
    }

    pub fn set_search_query(&mut self, query: String, ctx: &mut ViewContext<Self>) {
        self.search_query = query.trim().to_lowercase();
        self.view_model
            .update(ctx, |model, ctx| model.set_search_query(query, ctx));
        self.rebuild_sections(ctx);
    }

    pub fn lists_conversation(&self, id: AIConversationId) -> bool {
        self.listed_conversations.contains_key(&id)
    }

    fn is_searching(&self) -> bool {
        !self.search_query.is_empty()
    }

    fn is_expanded(&self, key: &SectionKey) -> bool {
        self.is_searching() || self.section_expansion.get(key).copied().unwrap_or(false)
    }

    fn rebuild_sections(&mut self, ctx: &mut ViewContext<Self>) {
        let projects: Vec<PathBuf> = ProjectManagementModel::as_ref(ctx)
            .all_projects()
            .sorted_by(|a, b| {
                b.added_ts
                    .cmp(&a.added_ts)
                    .then_with(|| a.path.cmp(&b.path))
            })
            .map(|project| PathBuf::from(&project.path))
            .collect();

        let mut rows_by_section: HashMap<SectionKey, Vec<ConversationRow>> = HashMap::new();
        for (row, directory) in self.conversation_rows(ctx) {
            let key = directory
                .and_then(|directory| enclosing_project(&directory, &projects).cloned())
                .map_or(SectionKey::Recent, SectionKey::Project);
            rows_by_section.entry(key).or_default().push(row);
        }

        let labels = project_labels(&projects, dirs::home_dir().as_deref());
        let mut sections: Vec<Section> = projects
            .into_iter()
            .zip(labels)
            .map(|(project, label)| (SectionKey::Project(project), label))
            .chain([(
                SectionKey::Recent,
                ProjectLabel {
                    name: "Recent".to_string(),
                    location: None,
                },
            )])
            .map(|(key, label)| {
                let rows = rows_by_section.remove(&key).unwrap_or_default();
                Section { key, label, rows }
            })
            .collect();
        sections.retain(|section| match section.key {
            SectionKey::Project(_) => {
                !self.is_searching()
                    || !section.rows.is_empty()
                    || section
                        .label
                        .name
                        .to_lowercase()
                        .contains(&self.search_query)
            }
            SectionKey::Recent => !section.rows.is_empty(),
        });

        for section in &sections {
            if section.rows.iter().any(|row| row.is_open) {
                self.section_expansion
                    .entry(section.key.clone())
                    .or_insert(true);
            }
            self.section_mouse_states
                .entry(section.key.clone())
                .or_default();
            for row in &section.rows {
                self.conversation_mouse_states
                    .entry(row.entry.id)
                    .or_default();
            }
        }
        let listed_conversations = sections
            .iter()
            .flat_map(|section| &section.rows)
            .filter_map(|row| Some((row.local_id?, row.is_open)))
            .collect();
        if self.listed_conversations != listed_conversations {
            self.listed_conversations = listed_conversations;
            ctx.emit(ProjectsPanelEvent::ConversationsChanged);
        }
        self.sections = sections;
        self.drop_unlisted_from_selection(ctx);
        ctx.notify();
    }

    /// Ends selecting once everything selected is gone, as after deleting it.
    fn drop_unlisted_from_selection(&mut self, ctx: &mut ViewContext<Self>) {
        let Some(selection) = &self.selection else {
            return;
        };
        let listed: HashSet<_> = self
            .sections
            .iter()
            .flat_map(|section| &section.rows)
            .map(|row| row.entry.id)
            .collect();
        let remaining: HashSet<_> = selection.intersection(&listed).copied().collect();
        if remaining.len() != selection.len() {
            let selection = (!remaining.is_empty()).then_some(remaining);
            self.set_selection(selection, ctx);
        }
    }

    /// Returns every matching conversation, most recent first, with the directory it ran in.
    fn conversation_rows(&self, ctx: &AppContext) -> Vec<(ConversationRow, Option<PathBuf>)> {
        let active_views = ActiveAgentViewsModel::as_ref(ctx);
        let open_ids: HashSet<AgentConversationEntryId> = active_views
            .get_all_open_conversation_ids(ctx)
            .into_iter()
            .map(AgentConversationEntryId::from)
            .collect();
        let model = self.view_model.as_ref(ctx);

        // An empty conversation is missing from the model until its first prompt is sent.
        let new_conversation = active_views
            .maybe_get_focused_new_conversation(self.window_id, ctx)
            .filter(|_| !self.is_searching())
            .map(AgentConversationEntryId::Conversation)
            .filter(|id| !model.current_ids().contains(id))
            .map(|id| ConversationEntry {
                id,
                highlight_indices: vec![],
            });

        new_conversation
            .into_iter()
            .chain(model.filtered_items().iter().cloned())
            .filter_map(|entry| {
                let conversation = model.get_item_by_id(&entry.id, ctx)?;
                let is_open = open_ids.contains(&entry.id)
                    || local_entry_id(&conversation).is_some_and(|id| open_ids.contains(&id));
                let directory = conversation_directory(&conversation, ctx);
                let row = ConversationRow {
                    entry,
                    local_id: conversation.identity.local_conversation_id,
                    is_open,
                };
                Some((row, directory))
            })
            .collect()
    }

    fn add_project(&mut self, ctx: &mut ViewContext<Self>) {
        ctx.open_file_picker(
            |result, ctx| {
                let path = match result {
                    Ok(paths) => paths.into_iter().next(),
                    Err(err) => {
                        show_error_toast(format!("{err}"), ctx);
                        return;
                    }
                };
                let (Some(path), Some(handle)) = (path, ctx.handle().upgrade(ctx)) else {
                    return;
                };
                handle.update(ctx, |me, ctx| {
                    let path = PathBuf::from(path);
                    me.section_expansion
                        .insert(SectionKey::Project(path.clone()), true);
                    ProjectManagementModel::handle(ctx).update(ctx, |projects, ctx| {
                        projects.upsert_project(path, ctx);
                    });
                });
            },
            FilePickerConfiguration::new().folders_only(),
        );
    }

    fn toggle_menu(&mut self, target: &MenuTarget, ctx: &mut ViewContext<Self>) {
        if self.menu_open_for.as_ref() == Some(target) {
            self.menu_open_for = None;
        } else {
            let items = match target {
                MenuTarget::Project(project) => {
                    let key = SectionKey::Project(project.clone());
                    let mut items = project_menu_items(project);
                    let clear_items = self.clear_section_menu_items(&key, ctx);
                    if !clear_items.is_empty() {
                        items.push(MenuItem::Separator);
                        items.extend(clear_items);
                    }
                    items.push(MenuItem::Separator);
                    items.push(
                        MenuItemFields::new("Remove from projects")
                            .with_on_select_action(ProjectsPanelAction::RemoveProject(
                                project.clone(),
                            ))
                            .into_item(),
                    );
                    items
                }
                MenuTarget::Recent => self.clear_section_menu_items(&SectionKey::Recent, ctx),
                MenuTarget::Conversation(_) if self.selection.is_some() => {
                    self.selection_menu_items(ctx)
                }
                MenuTarget::Conversation(id) => self.conversation_menu_items(*id, ctx),
            };
            self.menu
                .update(ctx, |menu, ctx| menu.set_items(items, ctx));
            self.menu_open_for = Some(target.clone());
        }
        ctx.notify();
    }

    fn selection_menu_items(&self, ctx: &AppContext) -> Vec<MenuItem<ProjectsPanelAction>> {
        let count = self.selected_count().unwrap_or_default();
        vec![
            MenuItemFields::new(format!("Delete {count} selected"))
                .with_override_text_color(Appearance::as_ref(ctx).theme().ansi_fg_red())
                .with_on_select_action(ProjectsPanelAction::DeleteSelected)
                .with_disabled(count == 0)
                .into_item(),
            MenuItemFields::new("Cancel selection")
                .with_on_select_action(ProjectsPanelAction::CancelSelection)
                .into_item(),
        ]
    }

    fn conversation_menu_items(
        &self,
        id: AgentConversationEntryId,
        ctx: &AppContext,
    ) -> Vec<MenuItem<ProjectsPanelAction>> {
        let capabilities = self
            .view_model
            .as_ref(ctx)
            .get_item_by_id(&id, ctx)
            .map(|conversation| conversation.capabilities);
        let can_fork = capabilities
            .as_ref()
            .is_some_and(|capabilities| capabilities.can_fork_locally);
        let can_delete = capabilities.is_some_and(|capabilities| capabilities.can_delete);
        let row = self
            .sections
            .iter()
            .flat_map(|section| &section.rows)
            .find(|row| row.entry.id == id);
        let mut items = Vec::new();
        if let Some(row) = row
            && let Some(local_id) = row.local_id
        {
            items.push(
                MenuItemFields::new("Rename")
                    .with_on_select_action(ProjectsPanelAction::StartRename(local_id))
                    .into_item(),
            );
            if row.is_open {
                items.push(
                    MenuItemFields::new("Close tab")
                        .with_on_select_action(ProjectsPanelAction::CloseConversation(local_id))
                        .into_item(),
                );
            }
            items.push(MenuItem::Separator);
        }
        let fork_item = |label: &str, destination| {
            MenuItemFields::new(label)
                .with_on_select_action(ProjectsPanelAction::ForkConversation { id, destination })
                .with_disabled(!can_fork)
                .into_item()
        };
        items.extend([
            fork_item("Fork in new pane", ForkedConversationDestination::SplitPane),
            fork_item("Fork in new tab", ForkedConversationDestination::NewTab),
            MenuItem::Separator,
            MenuItemFields::new("Select")
                .with_on_select_action(ProjectsPanelAction::ToggleSelected(id))
                .into_item(),
            MenuItemFields::new("Delete")
                .with_override_text_color(Appearance::as_ref(ctx).theme().ansi_fg_red())
                .with_on_select_action(ProjectsPanelAction::DeleteConversation(id))
                .with_disabled(!can_delete)
                .into_item(),
        ]);
        items
    }

    fn start_rename(&mut self, id: AIConversationId, ctx: &mut ViewContext<Self>) {
        let Some(conversation) = self
            .view_model
            .as_ref(ctx)
            .get_item_by_id(&AgentConversationEntryId::Conversation(id), ctx)
        else {
            return;
        };
        self.renaming = Some(id);
        self.rename_editor.update(ctx, |editor, ctx| {
            editor.clear_buffer_and_reset_undo_stack(ctx);
            editor.insert_selected_text(&conversation.display.title, ctx);
        });
        // The menu this was chosen from settles focus as it closes, which would end the rename.
        ctx.spawn(async {}, |me, (), ctx| ctx.focus(&me.rename_editor));
        ctx.notify();
    }

    fn finish_rename(&mut self, ctx: &mut ViewContext<Self>) {
        let Some(id) = self.renaming.take() else {
            return;
        };
        let title = self.rename_editor.as_ref(ctx).buffer_text(ctx);
        // Clearing the name is a way out of renaming rather than a mistake to report.
        if !title.trim().is_empty() {
            rename_conversation(id, title, ctx);
        }
        ctx.notify();
    }

    /// Asks which local agent should hold a new conversation in `project`.
    fn show_agent_picker(&mut self, project: &Path, ctx: &mut ViewContext<Self>) {
        let last = last_local_agent(ctx);
        let picker = ctx.add_typed_action_view(|_| LocalAgentPicker::new(String::new(), last));
        let project = project.to_path_buf();
        let directory = project.clone();
        ctx.subscribe_to_view(&picker, move |me, _, event, ctx| {
            me.agent_picker = None;
            me.handle_agent_picker_event(&directory, event, ctx);
            ctx.notify();
        });
        // The click or menu that opened the card settles focus after this event, which would
        // close the card if it were focused now.
        let to_focus = picker.clone();
        ctx.spawn(async {}, move |_, (), ctx| ctx.focus(&to_focus));
        self.agent_picker = Some((project, picker));
        ctx.notify();
    }

    fn handle_agent_picker_event(
        &mut self,
        directory: &Path,
        event: &LocalAgentPickerEvent,
        ctx: &mut ViewContext<Self>,
    ) {
        let directory = directory.to_path_buf();
        match event {
            LocalAgentPickerEvent::Chosen { harness, .. } => {
                remember_local_agent(*harness, ctx);
                if let Some(id) = self.unused_conversation(&directory, *harness, ctx) {
                    Self::open_conversation(id, ctx);
                    return;
                }
                self.section_expansion
                    .insert(SectionKey::Project(directory.clone()), true);
                ctx.emit(ProjectsPanelEvent::NewConversation {
                    directory,
                    harness: *harness,
                });
            }
            LocalAgentPickerEvent::Install { command } => {
                ctx.emit(ProjectsPanelEvent::InstallAgent { directory, command });
            }
            LocalAgentPickerEvent::Dismissed { .. } => {}
        }
    }

    /// An open conversation with `harness` in `project` that was never asked anything, which
    /// serves as well as a new one.
    fn unused_conversation(
        &self,
        project: &Path,
        harness: Harness,
        app: &AppContext,
    ) -> Option<AgentConversationEntryId> {
        let model = self.view_model.as_ref(app);
        self.sections
            .iter()
            .find(|section| matches!(&section.key, SectionKey::Project(path) if path == project))?
            .rows
            .iter()
            .filter(|row| row.is_open)
            .filter(|row| {
                row.local_id.and_then(|id| conversation_harness(&id, app)) == Some(harness)
            })
            .map(|row| row.entry.id)
            .find(|id| {
                model.get_item_by_id(id, app).is_some_and(|conversation| {
                    !has_known_last_update(&conversation)
                        && conversation_directory(&conversation, app).as_deref() == Some(project)
                })
            })
    }

    fn open_conversation(id: AgentConversationEntryId, ctx: &mut ViewContext<Self>) {
        if let Some(action) = AgentConversationsModel::resolve_open_action(
            AgentConversationNavigationSubject::Entry(id),
            None,
            ctx,
        ) {
            ctx.dispatch_typed_action(&action);
        }
    }

    /// The number of conversations selected, or `None` when not selecting.
    pub fn selected_count(&self) -> Option<usize> {
        self.selection.as_ref().map(HashSet::len)
    }

    pub fn cancel_selection(&mut self, ctx: &mut ViewContext<Self>) {
        self.set_selection(None, ctx);
    }

    pub fn delete_selected(&mut self, ctx: &mut ViewContext<Self>) {
        let ids: Vec<_> = self.selection.iter().flatten().copied().collect();
        self.request_deletion(&ids, ctx);
    }

    fn set_selection(
        &mut self,
        selection: Option<HashSet<AgentConversationEntryId>>,
        ctx: &mut ViewContext<Self>,
    ) {
        if selection.is_none() {
            self.selection_anchor = None;
        }
        self.selection = selection;
        ctx.emit(ProjectsPanelEvent::SelectionChanged);
        ctx.notify();
    }

    fn toggle_selected(&mut self, id: AgentConversationEntryId, ctx: &mut ViewContext<Self>) {
        let mut selection = self.selection.take().unwrap_or_default();
        if !selection.remove(&id) {
            selection.insert(id);
        }
        self.selection_anchor = Some(id);
        self.set_selection(Some(selection), ctx);
    }

    /// Selects everything listed between the conversation last clicked and `id`.
    fn select_through(&mut self, id: AgentConversationEntryId, ctx: &mut ViewContext<Self>) {
        let listed: Vec<_> = self
            .sections
            .iter()
            .flat_map(|section| &section.rows)
            .map(|row| row.entry.id)
            .collect();
        let position = |id| listed.iter().position(|listed_id| *listed_id == id);
        let Some(end) = position(id) else {
            return;
        };
        let start = self.selection_anchor.and_then(position).unwrap_or(end);
        let mut selection = self.selection.take().unwrap_or_default();
        selection.extend(&listed[start.min(end)..=start.max(end)]);
        self.selection_anchor.get_or_insert(id);
        self.set_selection(Some(selection), ctx);
    }

    fn click_conversation(
        &mut self,
        id: AgentConversationEntryId,
        extends_selection: bool,
        toggles_selection: bool,
        ctx: &mut ViewContext<Self>,
    ) {
        if extends_selection {
            self.select_through(id, ctx);
        } else if toggles_selection || self.selection.is_some() {
            self.toggle_selected(id, ctx);
        } else {
            Self::open_conversation(id, ctx);
        }
    }

    /// Asks to delete `ids`, leaving out those an agent is still working in.
    fn request_deletion(&mut self, ids: &[AgentConversationEntryId], ctx: &mut ViewContext<Self>) {
        let model = self.view_model.as_ref(ctx);
        let history = BlocklistAIHistoryModel::as_ref(ctx);
        let active_views = ActiveAgentViewsModel::as_ref(ctx);
        let (in_progress, conversations): (Vec<_>, Vec<_>) = ids
            .iter()
            .filter_map(|id| model.get_item_by_id(id, ctx))
            .filter(|conversation| conversation.capabilities.can_delete)
            .filter_map(|conversation| {
                let conversation_id = conversation.identity.local_conversation_id?;
                Some(ConversationToDelete {
                    conversation_id,
                    conversation_title: conversation.display.title,
                    terminal_view_id: active_views
                        .get_terminal_view_id_for_conversation(conversation_id, ctx),
                })
            })
            .partition(|conversation| {
                history
                    .conversation(&conversation.conversation_id)
                    .is_some_and(|conversation| {
                        !conversation.status().is_done() && !conversation.is_empty()
                    })
            });
        if !conversations.is_empty() {
            ctx.emit(ProjectsPanelEvent::DeleteConversations(
                DeleteConversationDialogSource {
                    conversations,
                    in_progress_count: in_progress.len(),
                },
            ));
        } else if !in_progress.is_empty() {
            show_error_toast(
                "Conversations cannot be deleted while in progress.".to_string(),
                ctx,
            );
        }
    }

    /// The conversations of a section, limited to those last used before `cutoff` if given.
    fn conversations_in(
        &self,
        key: &SectionKey,
        cutoff: Option<DateTime<Utc>>,
        app: &AppContext,
    ) -> Vec<AgentConversationEntryId> {
        let model = self.view_model.as_ref(app);
        self.sections
            .iter()
            .filter(|section| section.key == *key)
            .flat_map(|section| &section.rows)
            .map(|row| row.entry.id)
            .filter(|id| {
                cutoff.is_none_or(|cutoff| {
                    model.get_item_by_id(id, app).is_some_and(|conversation| {
                        has_known_last_update(&conversation)
                            && conversation.display.last_updated < cutoff
                    })
                })
            })
            .collect()
    }

    fn clear_section_menu_items(
        &self,
        key: &SectionKey,
        ctx: &AppContext,
    ) -> Vec<MenuItem<ProjectsPanelAction>> {
        let count = self.conversations_in(key, None, ctx).len();
        if count == 0 {
            return vec![];
        }
        let delete_item = |label: String, is_stale_only| {
            MenuItemFields::new(label)
                .with_override_text_color(Appearance::as_ref(ctx).theme().ansi_fg_red())
                .with_on_select_action(ProjectsPanelAction::DeleteSection {
                    key: key.clone(),
                    is_stale_only,
                })
                .into_item()
        };
        let mut items = vec![
            MenuItemFields::new("Select conversations")
                .with_on_select_action(ProjectsPanelAction::SelectInSection(key.clone()))
                .into_item(),
        ];
        let stale_count = self.conversations_in(key, Some(stale_cutoff()), ctx).len();
        if (1..count).contains(&stale_count) {
            items.push(delete_item(
                format!("Delete {stale_count} older than a week"),
                true,
            ));
        }
        items.push(delete_item(format!("Delete all {count}"), false));
        items
    }

    fn render_menu_button(
        &self,
        target: MenuTarget,
        mouse_state: MouseStateHandle,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        let is_open = self.menu_open_for.as_ref() == Some(&target);
        icon_button_with_context_menu(
            Icon::DotsVertical,
            move |ctx, _, _| {
                ctx.dispatch_typed_action(ProjectsPanelAction::ToggleMenu(target.clone()));
            },
            mouse_state,
            &self.menu,
            is_open,
            MenuDirection::Right,
            Some(Cursor::PointingHand),
            None,
            appearance,
        )
        .finish()
    }

    /// Shows an error and returns false if the project's folder was moved or deleted.
    fn ensure_directory_exists(directory: &Path, ctx: &mut ViewContext<Self>) -> bool {
        let exists = directory.is_dir();
        if !exists {
            let path = display_path(directory, dirs::home_dir().as_deref());
            show_error_toast(format!("Folder not found: {path}"), ctx);
        }
        exists
    }

    fn render_projects_header(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let add_button = icon_button(
            appearance,
            Icon::Plus,
            false,
            self.add_project_button.clone(),
        )
        .with_tooltip({
            let ui_builder = appearance.ui_builder().clone();
            move || {
                ui_builder
                    .tool_tip("Add project".to_string())
                    .build()
                    .finish()
            }
        })
        .build()
        .on_click(|ctx, _, _| ctx.dispatch_typed_action(ProjectsPanelAction::AddProject))
        .finish();

        row_container(
            Flex::row()
                .with_main_axis_size(MainAxisSize::Max)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_child(
                    Expanded::new(1., secondary_text("Projects".to_string(), appearance)).finish(),
                )
                .with_child(add_button)
                .finish(),
        )
        .finish()
    }

    fn render_project_header(
        &self,
        project: &Path,
        section: &Section,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let mouse_states = self.mouse_states(&section.key);
        let is_expanded = self.is_expanded(&section.key);
        let menu_target = MenuTarget::Project(project.to_path_buf());
        let is_menu_open = self.menu_open_for.as_ref() == Some(&menu_target);
        let agent_picker = self
            .agent_picker
            .as_ref()
            .filter(|(picker_project, _)| picker_project == project)
            .map(|(_, picker)| ChildView::new(picker).finish());
        let is_agent_picker_open = agent_picker.is_some();

        let icon = if is_expanded {
            Icon::FolderOpen
        } else {
            Icon::Folder
        };
        let icon = ConstrainedBox::new(
            icon.to_warpui_icon(theme.sub_text_color(theme.background()))
                .finish(),
        )
        .with_width(FOLDER_ICON_SIZE)
        .with_height(FOLDER_ICON_SIZE)
        .finish();

        let mut label = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(ROW_SPACING)
            .with_child(
                Shrinkable::new(
                    1.,
                    Text::new_inline(
                        section.label.name.clone(),
                        appearance.ui_font_family(),
                        title_font_size(appearance),
                    )
                    .with_color(theme.main_text_color(theme.background()).into())
                    .finish(),
                )
                .finish(),
            );
        if let Some(location) = section.label.location.clone() {
            label = label
                .with_child(Shrinkable::new(1., secondary_text(location, appearance)).finish());
        }

        let conversation_count = section.rows.len();
        let hides_running_agent = self.hides_running_agent(section, app);
        let tooltip_text = display_path(project, dirs::home_dir().as_deref());
        let project = project.to_path_buf();
        let key = section.key.clone();
        let right_click_target = menu_target.clone();
        let header = Hoverable::new(mouse_states.header.clone(), move |state| {
            let is_overlay_open = is_menu_open || is_agent_picker_open;
            let show_buttons = state.is_hovered() || is_overlay_open;
            let mut row = Flex::row()
                .with_main_axis_size(MainAxisSize::Max)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_spacing(ROW_SPACING)
                .with_child(icon)
                .with_child(Expanded::new(1., label.finish()).finish());
            if show_buttons {
                row.add_child(self.render_menu_button(
                    menu_target,
                    mouse_states.menu_button.clone(),
                    appearance,
                ));
                row.add_child(
                    icon_button(
                        appearance,
                        Icon::Plus,
                        false,
                        mouse_states.add_button.clone(),
                    )
                    .build()
                    .on_click(move |ctx, _, _| {
                        ctx.dispatch_typed_action(ProjectsPanelAction::NewConversation(
                            project.clone(),
                        ));
                    })
                    .finish(),
                );
            } else if !is_expanded && conversation_count > 0 {
                row.add_child(secondary_text(conversation_count.to_string(), appearance));
            }

            let mut container = agent_row_container(row.finish(), hides_running_agent);
            if show_buttons {
                container = container.with_background(internal_colors::fg_overlay_1(theme));
            }
            if state.is_hovered() && !is_overlay_open {
                with_tooltip(container.finish(), tooltip_text, appearance)
            } else {
                container.finish()
            }
        })
        .with_cursor(Cursor::PointingHand)
        .with_defer_events_to_children()
        .on_click(move |ctx, _, _| {
            ctx.dispatch_typed_action(ProjectsPanelAction::ToggleSection(key.clone()));
        })
        .on_right_click(toggle_menu_on_right_click(right_click_target))
        .finish();

        let Some(agent_picker) = agent_picker else {
            return header;
        };
        with_overlay_on_right(header, agent_picker)
    }

    fn render_recent_header(&self, section: &Section, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let chevron = if self.is_expanded(&section.key) {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        let label = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(ROW_SPACING)
            .with_child(secondary_text(section.label.name.clone(), appearance))
            .with_child(
                ConstrainedBox::new(
                    chevron
                        .to_warpui_icon(theme.sub_text_color(theme.background()))
                        .finish(),
                )
                .with_width(14.)
                .with_height(14.)
                .finish(),
            )
            .finish();
        let mouse_states = self.mouse_states(&section.key);
        let is_menu_open = self.menu_open_for == Some(MenuTarget::Recent);
        let hides_running_agent = self.hides_running_agent(section, app);
        let key = section.key.clone();
        Hoverable::new(mouse_states.header, move |state| {
            let mut row = Flex::row()
                .with_main_axis_size(MainAxisSize::Max)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_child(Expanded::new(1., label).finish());
            let show_menu_button = state.is_hovered() || is_menu_open;
            if show_menu_button {
                row.add_child(self.render_menu_button(
                    MenuTarget::Recent,
                    mouse_states.menu_button,
                    appearance,
                ));
            }
            let mut container = agent_row_container(row.finish(), hides_running_agent);
            if show_menu_button {
                container = container.with_background(internal_colors::fg_overlay_1(theme));
            }
            container.finish()
        })
        .with_cursor(Cursor::PointingHand)
        .with_defer_events_to_children()
        .on_click(move |ctx, _, _| {
            ctx.dispatch_typed_action(ProjectsPanelAction::ToggleSection(key.clone()));
        })
        .on_right_click(toggle_menu_on_right_click(MenuTarget::Recent))
        .finish()
    }

    fn render_text_row(
        &self,
        row: Box<dyn Element>,
        mouse_state: MouseStateHandle,
        action: ProjectsPanelAction,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let theme = Appearance::as_ref(app).theme();
        Hoverable::new(mouse_state, move |state| {
            let mut container = row_container(row);
            if state.is_hovered() {
                container = container.with_background(internal_colors::fg_overlay_1(theme));
            }
            container.finish()
        })
        .with_cursor(Cursor::PointingHand)
        .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
        .finish()
    }

    fn render_section_rows(&self, section: &Section, app: &AppContext) -> Vec<Box<dyn Element>> {
        let indent = section.key.indent();
        let is_fully_shown = self.fully_shown_sections.contains(&section.key);
        let (collapsed_rows, hideable_rows): (Vec<_>, Vec<_>) = section
            .rows
            .iter()
            .enumerate()
            .partition(|(index, row)| *index < COLLAPSED_CONVERSATION_COUNT || row.is_open);
        let visible_rows: Vec<_> = if self.is_searching() || is_fully_shown {
            section.rows.iter().collect()
        } else {
            collapsed_rows.into_iter().map(|(_, row)| row).collect()
        };

        let mut elements: Vec<_> = visible_rows
            .into_iter()
            .filter_map(|row| self.render_conversation(row, indent, app))
            .collect();
        if !hideable_rows.is_empty() && !self.is_searching() {
            let label = if is_fully_shown {
                "Show less".to_string()
            } else {
                format!("Show {} more", hideable_rows.len())
            };
            let text = Container::new(secondary_text(label, Appearance::as_ref(app)))
                .with_padding_left(indent)
                .finish();
            elements.push(
                self.render_text_row(
                    Flex::row()
                        .with_main_axis_size(MainAxisSize::Max)
                        .with_cross_axis_alignment(CrossAxisAlignment::Center)
                        .with_child(text)
                        .finish(),
                    self.mouse_states(&section.key).show_all,
                    ProjectsPanelAction::ToggleShowAll(section.key.clone()),
                    app,
                ),
            );
        }
        elements
    }

    fn render_conversation(
        &self,
        row: &ConversationRow,
        indent: f32,
        app: &AppContext,
    ) -> Option<Box<dyn Element>> {
        let id = row.entry.id;
        let conversation = self.view_model.as_ref(app).get_item_by_id(&id, app)?;
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();

        let is_focused = self.is_focused(row, app);
        let mut title = Text::new_inline(
            conversation.display.title.clone(),
            appearance.ui_font_family(),
            title_font_size(appearance),
        )
        .with_color(theme.main_text_color(theme.background()).into());
        if !row.entry.highlight_indices.is_empty() {
            title = title.with_single_highlight(
                Highlight::new().with_properties(Properties::default().weight(Weight::Bold)),
                row.entry.highlight_indices.clone(),
            );
        }

        let is_renaming = row.local_id.is_some() && self.renaming == row.local_id;
        let title = if is_renaming {
            TextInput::new(
                self.rename_editor.clone(),
                UiComponentStyles::default()
                    .set_background(Fill::None)
                    .set_border_width(0.)
                    .set_font_size(title_font_size(appearance)),
            )
            .build()
            .finish()
        } else {
            title.finish()
        };

        let mut content = Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(ROW_SPACING);
        let is_selected = self
            .selection
            .as_ref()
            .is_some_and(|selection| selection.contains(&id));
        let is_selecting = self.selection.is_some();
        let icon = conversation_icon(&conversation, app);
        let is_agent_running = icon.is_running();
        if is_selecting {
            content.add_child(render_checkbox(is_selected, theme));
        }
        let mut content = content
            .with_child(render_icon_with_status(
                icon,
                AGENT_ICON_SIZE,
                AGENT_ICON_OVERLAY_OVERHANG,
                theme,
                theme.background(),
            ))
            .with_child(Expanded::new(1., title).finish());
        let timestamp = has_known_last_update(&conversation).then(|| {
            secondary_text(
                format_compact_duration_from_now_utc(conversation.display.last_updated),
                appearance,
            )
        });

        let tooltip_text = truncate_from_end(&conversation.display.title, MAX_TOOLTIP_LENGTH);
        let mouse_states = self.conversation_mouse_states.get(&id)?.clone();
        let menu_target = MenuTarget::Conversation(id);
        let is_menu_open = self.menu_open_for.as_ref() == Some(&menu_target);
        let can_delete = conversation.capabilities.can_delete && !is_selecting;
        let right_click_target = menu_target.clone();
        let hoverable = Hoverable::new(mouse_states.row, move |state| {
            let show_menu_button = !is_renaming && (state.is_hovered() || is_menu_open);
            if show_menu_button {
                content.add_child(self.render_menu_button(
                    menu_target,
                    mouse_states.menu_button,
                    appearance,
                ));
                if can_delete {
                    content.add_child(
                        icon_button(appearance, Icon::Trash, false, mouse_states.delete_button)
                            .build()
                            .on_click(move |ctx, _, _| {
                                ctx.dispatch_typed_action(ProjectsPanelAction::DeleteConversation(
                                    id,
                                ));
                            })
                            .finish(),
                    );
                }
            } else if let Some(timestamp) = timestamp {
                content.add_child(timestamp);
            }
            let mut container = agent_row_container(
                Container::new(content.finish())
                    .with_padding_left(indent)
                    .finish(),
                is_agent_running,
            );
            if is_focused || is_selected {
                container = container.with_background(internal_colors::fg_overlay_2(theme));
            } else if show_menu_button {
                container = container.with_background(internal_colors::fg_overlay_1(theme));
            }
            if state.is_hovered() && !is_menu_open && !is_renaming {
                with_tooltip(container.finish(), tooltip_text, appearance)
            } else {
                container.finish()
            }
        })
        .with_defer_events_to_children();
        if is_renaming {
            return Some(hoverable.finish());
        }
        let hoverable = hoverable
            .with_cursor(Cursor::PointingHand)
            .on_click_with_modifiers(move |ctx, _, _, modifiers| {
                ctx.dispatch_typed_action(ProjectsPanelAction::ClickConversation {
                    id,
                    extends_selection: modifiers.shift,
                    toggles_selection: modifiers.cmd
                        || (!cfg!(target_os = "macos") && modifiers.ctrl),
                });
            })
            .on_right_click(toggle_menu_on_right_click(right_click_target));
        Some(hoverable.finish())
    }

    /// Whether an agent is working in a conversation that the section, being collapsed, doesn't
    /// show.
    fn hides_running_agent(&self, section: &Section, app: &AppContext) -> bool {
        let model = self.view_model.as_ref(app);
        !self.is_expanded(&section.key)
            && section
                .rows
                .iter()
                .filter(|row| row.is_open && !self.is_focused(row, app))
                .filter_map(|row| model.get_item_by_id(&row.entry.id, app))
                .any(|conversation| conversation_icon(&conversation, app).is_running())
    }

    fn is_focused(&self, row: &ConversationRow, app: &AppContext) -> bool {
        ActiveAgentViewsModel::as_ref(app)
            .get_focused_conversation(self.window_id)
            .map(AgentConversationEntryId::from)
            .is_some_and(|focused| {
                focused == row.entry.id
                    || row.local_id.map(AgentConversationEntryId::Conversation) == Some(focused)
            })
    }

    fn mouse_states(&self, key: &SectionKey) -> SectionMouseStates {
        self.section_mouse_states
            .get(key)
            .cloned()
            .unwrap_or_default()
    }
}

/// The id of the local conversation backing an entry, which may itself be keyed by a cloud run.
fn local_entry_id(conversation: &AgentConversationEntry) -> Option<AgentConversationEntryId> {
    conversation
        .identity
        .local_conversation_id
        .map(AgentConversationEntryId::Conversation)
}

/// False for an open conversation that was never asked anything. Its last update is reported as the
/// current time, which would make every unused conversation look like it just started.
fn has_known_last_update(conversation: &AgentConversationEntry) -> bool {
    !conversation.backing.has_loaded_conversation
        || conversation
            .display
            .initial_query
            .as_ref()
            .is_some_and(|query| !query.is_empty())
}

fn conversation_icon(
    conversation: &AgentConversationEntry,
    app: &AppContext,
) -> IconWithStatusVariant {
    conversation
        .identity
        .local_conversation_id
        .and_then(|id| conversation_harness(&id, app))
        .and_then(|harness| {
            let status = conversation.display.status.to_conversation_status();
            local_agent_icon_variant(harness, Some(status))
        })
        .unwrap_or_else(|| agent_conversation_entry_icon_variant(conversation))
}

fn conversation_directory(
    conversation: &AgentConversationEntry,
    app: &AppContext,
) -> Option<PathBuf> {
    let local_id = conversation.identity.local_conversation_id;
    // A local agent keeps working where it was started, whatever the terminal around it does.
    local_id
        .and_then(|id| acp_session_store::working_directory(&id))
        .or_else(|| {
            conversation
                .display
                .working_directory
                .as_ref()
                .map(PathBuf::from)
        })
        .or_else(|| {
            ActiveAgentViewsModel::as_ref(app)
                .get_active_session_for_conversation(local_id?, app)?
                .as_ref(app)
                .current_working_directory()
                .map(PathBuf::from)
        })
}

fn show_error_toast(message: String, ctx: &mut ViewContext<ProjectsPanelView>) {
    let window_id = ctx.window_id();
    ToastStack::handle(ctx).update(ctx, |toast_stack, ctx| {
        toast_stack.add_ephemeral_toast(DismissibleToast::error(message), window_id, ctx);
    });
}

fn title_font_size(appearance: &Appearance) -> f32 {
    appearance.ui_font_size() + 2.
}

fn secondary_text(text: String, appearance: &Appearance) -> Box<dyn Element> {
    let theme = appearance.theme();
    Text::new_inline(text, appearance.ui_font_family(), appearance.ui_font_size())
        .with_color(theme.sub_text_color(theme.background()).into())
        .finish()
}

fn row_container(content: Box<dyn Element>) -> Container {
    agent_row_container(content, false)
}

/// A row that glows while an agent it stands for is working.
fn agent_row_container(content: Box<dyn Element>, is_agent_running: bool) -> Container {
    let content = Container::new(
        ConstrainedBox::new(content)
            .with_height(ROW_HEIGHT)
            .finish(),
    )
    .with_horizontal_padding(ROW_HORIZONTAL_PADDING)
    .finish();
    let content = if is_agent_running {
        RunningGlow::new(content, GlowPath::BottomEdge, ROW_CORNER_RADIUS).finish()
    } else {
        content
    };
    Container::new(content)
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(ROW_CORNER_RADIUS)))
}

fn stale_cutoff() -> DateTime<Utc> {
    Utc::now() - STALE_AFTER
}

fn toggle_menu_on_right_click(
    target: MenuTarget,
) -> impl FnMut(&mut EventContext, &AppContext, Vector2F) + 'static {
    move |ctx, _, _| ctx.dispatch_typed_action(ProjectsPanelAction::ToggleMenu(target.clone()))
}

fn render_checkbox(is_checked: bool, theme: &WarpTheme) -> Box<dyn Element> {
    let mark = if is_checked {
        Icon::Check
            .to_warpui_icon(theme.main_text_color(theme.accent()))
            .finish()
    } else {
        Empty::new().finish()
    };
    let mut container = Container::new(
        ConstrainedBox::new(mark)
            .with_width(CHECKBOX_SIZE - 2.)
            .with_height(CHECKBOX_SIZE - 2.)
            .finish(),
    )
    .with_border(Border::all(1.).with_border_fill(theme.sub_text_color(theme.background())))
    .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)));
    if is_checked {
        container = container.with_background(theme.accent());
    }
    container.finish()
}

fn project_menu_items(project: &Path) -> Vec<MenuItem<ProjectsPanelAction>> {
    let item = |label: &str, action| {
        MenuItemFields::new(label)
            .with_on_select_action(action)
            .into_item()
    };
    vec![
        item(
            "New conversation",
            ProjectsPanelAction::NewConversation(project.to_path_buf()),
        ),
        item(
            "Open terminal here",
            ProjectsPanelAction::OpenTerminal(project.to_path_buf()),
        ),
    ]
}

fn with_tooltip(
    element: Box<dyn Element>,
    text: String,
    appearance: &Appearance,
) -> Box<dyn Element> {
    let tooltip = appearance.ui_builder().tool_tip(text).build().finish();
    with_overlay_on_right(element, tooltip)
}

fn with_overlay_on_right(element: Box<dyn Element>, overlay: Box<dyn Element>) -> Box<dyn Element> {
    let mut stack = Stack::new().with_child(element);
    stack.add_positioned_overlay_child(
        overlay,
        OffsetPositioning::offset_from_parent(
            vec2f(4., 0.),
            ParentOffsetBounds::WindowByPosition,
            ParentAnchor::MiddleRight,
            ChildAnchor::MiddleLeft,
        ),
    );
    stack.finish()
}

impl Entity for ProjectsPanelView {
    type Event = ProjectsPanelEvent;
}

impl TypedActionView for ProjectsPanelView {
    type Action = ProjectsPanelAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        match action {
            ProjectsPanelAction::AddProject => self.add_project(ctx),
            ProjectsPanelAction::RemoveProject(project) => {
                ProjectManagementModel::handle(ctx).update(ctx, |projects, ctx| {
                    projects.remove_project(project, ctx);
                });
            }
            ProjectsPanelAction::ToggleSection(key) => {
                let is_expanded = self.is_expanded(key);
                self.section_expansion.insert(key.clone(), !is_expanded);
                ctx.notify();
            }
            ProjectsPanelAction::ToggleShowAll(key) => {
                if !self.fully_shown_sections.remove(key) {
                    self.fully_shown_sections.insert(key.clone());
                }
                ctx.notify();
            }
            ProjectsPanelAction::ToggleMenu(target) => self.toggle_menu(target, ctx),
            ProjectsPanelAction::ClickConversation {
                id,
                extends_selection,
                toggles_selection,
            } => self.click_conversation(*id, *extends_selection, *toggles_selection, ctx),
            ProjectsPanelAction::SelectInSection(key) => {
                self.section_expansion.insert(key.clone(), true);
                self.fully_shown_sections.insert(key.clone());
                self.set_selection(Some(HashSet::new()), ctx);
            }
            ProjectsPanelAction::ToggleSelected(id) => self.toggle_selected(*id, ctx),
            ProjectsPanelAction::CancelSelection => self.cancel_selection(ctx),
            ProjectsPanelAction::DeleteSelected => self.delete_selected(ctx),
            ProjectsPanelAction::DeleteSection { key, is_stale_only } => {
                let ids = self.conversations_in(key, is_stale_only.then(stale_cutoff), ctx);
                self.request_deletion(&ids, ctx);
            }
            ProjectsPanelAction::CloseConversation(id) => {
                ctx.emit(ProjectsPanelEvent::CloseConversation(*id));
            }
            ProjectsPanelAction::StartRename(id) => self.start_rename(*id, ctx),
            ProjectsPanelAction::ForkConversation { id, destination } => {
                let conversation_id = self
                    .view_model
                    .as_ref(ctx)
                    .get_item_by_id(id, ctx)
                    .filter(|conversation| conversation.capabilities.can_fork_locally)
                    .and_then(|conversation| conversation.identity.local_conversation_id);
                if let Some(conversation_id) = conversation_id {
                    ctx.dispatch_typed_action(&WorkspaceAction::ForkAIConversation {
                        conversation_id,
                        fork_from_exchange: None,
                        summarize_after_fork: false,
                        summarization_prompt: None,
                        initial_prompt: None,
                        initial_attachments: vec![],
                        destination: *destination,
                        acp_harness: None,
                    });
                }
            }
            ProjectsPanelAction::DeleteConversation(id) => self.request_deletion(&[*id], ctx),
            ProjectsPanelAction::NewConversation(project) => {
                if Self::ensure_directory_exists(project, ctx) {
                    self.show_agent_picker(project, ctx);
                }
            }
            ProjectsPanelAction::OpenTerminal(project) => {
                if Self::ensure_directory_exists(project, ctx) {
                    ctx.emit(ProjectsPanelEvent::OpenTerminal {
                        directory: project.clone(),
                    });
                }
            }
        }
    }
}

impl View for ProjectsPanelView {
    fn ui_name() -> &'static str {
        "ProjectsPanelView"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let mut column = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(self.render_projects_header(app));

        let has_projects = self
            .sections
            .iter()
            .any(|section| matches!(section.key, SectionKey::Project(_)));
        if !has_projects && !self.is_searching() {
            column.add_child(
                row_container(
                    Flex::row()
                        .with_cross_axis_alignment(CrossAxisAlignment::Center)
                        .with_child(secondary_text(
                            "Add a folder to get started".to_string(),
                            appearance,
                        ))
                        .finish(),
                )
                .finish(),
            );
        }

        for section in &self.sections {
            column.add_child(match &section.key {
                SectionKey::Project(project) => self.render_project_header(project, section, app),
                SectionKey::Recent => Container::new(self.render_recent_header(section, app))
                    .with_padding_top(PANEL_PADDING)
                    .finish(),
            });
            if self.is_expanded(&section.key) {
                column.extend(self.render_section_rows(section, app));
            } else if let Some(row) = section.rows.iter().find(|row| self.is_focused(row, app)) {
                // Its tab isn't in the tab list, so nothing else shows where the user is.
                column.extend(self.render_conversation(row, section.key.indent(), app));
            }
        }

        let panel = Container::new(column.finish())
            .with_uniform_padding(PANEL_PADDING)
            .with_border(Border::top(1.).with_border_fill(appearance.theme().surface_3()))
            .finish();
        // The panel around this one opens terminals on these, which has no place here.
        Hoverable::new(self.panel_mouse_state.clone(), |_| panel)
            .with_defer_events_to_children()
            .on_right_click(|_, _, _| {})
            .on_double_click(|_, _, _| {})
            .finish()
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
