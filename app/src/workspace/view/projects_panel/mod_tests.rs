use std::cell::RefCell;
use std::rc::Rc;

use chrono::Utc;
use persistence::model::ConversationUsageMetadata;
use settings::Setting as _;
use warpui::{App, EntityIdSet, Presenter, WindowInvalidation};

use super::*;
use crate::ai::agent::api::ServerConversationToken;
use crate::ai::agent::conversation::{
    AIAgentHarness, AIConversation, ServerAIConversationMetadata,
};
use crate::ai::blocklist::BlocklistAIHistoryModel;
use crate::ai::blocklist::agent_view::AgentViewEntryOrigin;
use crate::cloud_object::{Owner, Revision, ServerMetadata, ServerPermissions};
use crate::features::FeatureFlag;
use crate::server::ids::ServerId;
use crate::test_util::ai_agent_tasks::{create_api_task, create_message};
use crate::workspace::Workspace;
use crate::workspace::tab_settings::TabSettings;
use crate::workspace::view::left_panel::ToolPanelView;
use crate::workspace::view::tests::{initialize_app, mock_workspace};

/// A harness with no adapter, so that choosing it opens a tab without running a process.
const UNSTARTABLE_HARNESS: Harness = Harness::OpenCode;

fn conversation(title: &str, directory: Option<&str>) -> ServerAIConversationMetadata {
    ServerAIConversationMetadata {
        title: title.to_string(),
        working_directory: directory.map(ToString::to_string),
        harness: AIAgentHarness::Oz,
        usage: ConversationUsageMetadata {
            was_summarized: false,
            context_window_usage: 0.0,
            credits_spent: 0.0,
            platform_credits_spent: 0.0,
            total_billed_cost_in_cents: None,
            credits_spent_for_last_block: None,
            charged_usage_for_last_block: None,
            total_charged_usage: None,
            token_usage: vec![],
            tool_usage_metadata: Default::default(),
            context_window_segments: Vec::new(),
        },
        metadata: ServerMetadata {
            uid: ServerId::default(),
            revision: Revision::now(),
            metadata_last_updated_ts: Utc::now().into(),
            trashed_ts: None,
            folder_id: None,
            is_welcome_object: false,
            creator_uid: None,
            last_editor_uid: None,
            current_editor_uid: None,
        },
        creator: None,
        permissions: ServerPermissions {
            space: Owner::mock_current_user(),
            guests: Vec::new(),
            anyone_link_sharing: None,
            permissions_last_updated_ts: Utc::now().into(),
        },
        ambient_agent_task_id: None,
        server_conversation_token: ServerConversationToken::new(format!("token-{title}")),
        artifacts: Vec::new(),
    }
}

fn workspace_with_conversations(
    app: &mut App,
    conversations: Vec<ServerAIConversationMetadata>,
) -> (ViewHandle<Workspace>, ViewHandle<ProjectsPanelView>) {
    initialize_app(app);
    BlocklistAIHistoryModel::handle(app).update(app, |history, _| {
        history.merge_cloud_conversation_metadata(conversations);
    });
    let workspace = mock_workspace(app);
    let panel = workspace.read(app, |workspace, _| workspace.projects_panel_view.clone());
    (workspace, panel)
}

fn add_project(app: &mut App, path: impl Into<PathBuf>) {
    ProjectManagementModel::handle(app).update(app, |projects, ctx| {
        projects.upsert_project(path.into(), ctx);
    });
}

/// The panel's sections as `(section name, sorted conversation titles)`.
fn sections(app: &App, panel: &ViewHandle<ProjectsPanelView>) -> Vec<(String, Vec<String>)> {
    panel.read(app, |panel, ctx| {
        panel
            .sections
            .iter()
            .map(|section| {
                let titles = section
                    .rows
                    .iter()
                    .filter_map(|row| {
                        panel
                            .view_model
                            .as_ref(ctx)
                            .get_item_by_id(&row.entry.id, ctx)
                    })
                    .map(|conversation| conversation.display.title)
                    .sorted()
                    .collect();
                (section.label.name.clone(), titles)
            })
            .collect()
    })
}

fn section(name: &str, titles: &[&str]) -> (String, Vec<String>) {
    (
        name.to_string(),
        titles.iter().map(ToString::to_string).collect(),
    )
}

#[test]
fn conversations_move_between_projects_and_recent() {
    App::test((), |mut app| async move {
        let (_, panel) = workspace_with_conversations(
            &mut app,
            vec![
                conversation("nested", Some("/work/code/tools/server")),
                conversation("outer", Some("/work/code")),
                conversation("elsewhere", Some("/work/code-old")),
                conversation("nowhere", None),
            ],
        );
        assert_eq!(
            sections(&app, &panel),
            vec![section(
                "Recent",
                &["elsewhere", "nested", "nowhere", "outer"]
            )]
        );

        add_project(&mut app, "/work/code");
        add_project(&mut app, "/work/code/tools");
        assert_eq!(
            sections(&app, &panel),
            vec![
                section("tools", &["nested"]),
                section("code", &["outer"]),
                section("Recent", &["elsewhere", "nowhere"]),
            ]
        );

        panel.update(&mut app, |panel, ctx| {
            panel.handle_action(
                &ProjectsPanelAction::RemoveProject(PathBuf::from("/work/code/tools")),
                ctx,
            );
        });
        assert_eq!(
            sections(&app, &panel),
            vec![
                section("code", &["nested", "outer"]),
                section("Recent", &["elsewhere", "nowhere"]),
            ]
        );
    });
}

#[test]
fn search_keeps_projects_that_match_by_name_or_conversation() {
    App::test((), |mut app| async move {
        let (_, panel) = workspace_with_conversations(
            &mut app,
            vec![
                conversation("fix login", Some("/work/api")),
                conversation("write docs", Some("/work/web")),
            ],
        );
        for project in ["/work/api", "/work/web", "/work/login-page"] {
            add_project(&mut app, project);
        }

        panel.update(&mut app, |panel, ctx| {
            panel.set_search_query("login".to_string(), ctx);
        });

        assert_eq!(
            sections(&app, &panel),
            vec![section("login-page", &[]), section("api", &["fix login"])]
        );
    });
}

#[test]
fn new_conversation_opens_a_tab_once_an_agent_is_chosen() {
    App::test((), |mut app| async move {
        let (workspace, panel) = workspace_with_conversations(&mut app, vec![]);
        let folder = tempfile::tempdir().unwrap();
        let project = folder.path().to_path_buf();
        let tab_count =
            |app: &App| workspace.read(app, |workspace: &Workspace, _| workspace.tab_count());
        let new_conversation = |app: &mut App, project: PathBuf| {
            panel.update(app, |panel, ctx| {
                panel.handle_action(&ProjectsPanelAction::NewConversation(project), ctx);
            });
        };
        let is_picker_open = |app: &App| panel.read(app, |panel, _| panel.agent_picker.is_some());

        new_conversation(&mut app, project.join("missing"));
        assert!(!is_picker_open(&app));

        new_conversation(&mut app, project.clone());
        assert!(is_picker_open(&app));
        assert_eq!(tab_count(&app), 1);

        panel.update(&mut app, |panel, ctx| {
            let (_, picker) = panel.agent_picker.clone().unwrap();
            picker.update(ctx, |_, ctx| {
                ctx.emit(LocalAgentPickerEvent::Chosen {
                    harness: UNSTARTABLE_HARNESS,
                    prompt: String::new(),
                });
            });
        });

        assert!(!is_picker_open(&app));
        assert_eq!(tab_count(&app), 2);
    });
}

#[test]
fn projects_replace_the_conversation_list_only_with_vertical_tabs() {
    let _conversation_list = FeatureFlag::AgentViewConversationListView.override_enabled(true);
    let _vertical_tabs = FeatureFlag::VerticalTabs.override_enabled(true);
    App::test((), |mut app| async move {
        let (workspace, _) = workspace_with_conversations(&mut app, vec![]);
        for use_vertical_tabs in [false, true] {
            app.update(|ctx| {
                TabSettings::handle(ctx).update(ctx, |settings, ctx| {
                    settings
                        .use_vertical_tabs
                        .set_value(use_vertical_tabs, ctx)
                        .unwrap();
                });
            });
            workspace.read(&app, |workspace, ctx| {
                assert_eq!(Workspace::shows_projects_panel(ctx), use_vertical_tabs);
                assert_eq!(
                    workspace
                        .left_panel_views
                        .contains(&ToolPanelView::ConversationListView),
                    !use_vertical_tabs
                );
            });
        }
    });
}

fn enable_projects_panel() -> impl Drop {
    struct Guards(#[expect(dead_code)] Vec<Box<dyn std::any::Any>>);
    impl Drop for Guards {
        fn drop(&mut self) {}
    }
    Guards(
        [
            FeatureFlag::InteractiveConversationManagementView,
            FeatureFlag::AgentView,
            FeatureFlag::AgentViewConversationListView,
            FeatureFlag::VerticalTabs,
        ]
        .map(|flag| Box::new(flag.override_enabled(true)) as Box<dyn std::any::Any>)
        .into(),
    )
}

/// Shows a new conversation in the active tab.
fn start_conversation(app: &mut App, workspace: &ViewHandle<Workspace>) -> AIConversationId {
    let terminal = workspace.update(app, |workspace, ctx| {
        workspace.active_session_view(ctx).unwrap()
    });
    terminal.update(app, |terminal, ctx| {
        terminal.enter_agent_view_for_new_conversation(
            None,
            AgentViewEntryOrigin::ConversationListView,
            ctx,
        );
    });
    // Entering the view starts the conversation while its terminal is being updated, when the
    // model can't read it. An agent's first exchange triggers this sync in practice.
    AgentConversationsModel::handle(app).update(app, |model, ctx| {
        model.sync_conversations(ctx);
    });
    terminal
        .read(app, |terminal, ctx| terminal.active_conversation_id(ctx))
        .unwrap()
}

#[test]
fn an_open_conversation_is_listed_in_place_of_its_tab() {
    let _flags = enable_projects_panel();
    App::test((), |mut app| async move {
        let (workspace, _) = workspace_with_conversations(&mut app, vec![]);
        workspace.update(&mut app, |workspace, ctx| {
            workspace.add_terminal_tab(false, ctx);
        });
        let is_listed = |app: &App| {
            workspace.read(app, |workspace, ctx| {
                (0..workspace.tab_count())
                    .map(|index| workspace.is_tab_listed_as_conversation(index, ctx))
                    .collect::<Vec<_>>()
            })
        };
        let active_index = workspace.read(&app, |workspace, _| workspace.active_tab_index());
        assert_eq!(is_listed(&app), vec![false, false]);

        let conversation_id = start_conversation(&mut app, &workspace);
        assert_eq!(is_listed(&app), vec![active_index == 0, active_index == 1]);

        workspace.update(&mut app, |workspace, ctx| {
            workspace.close_conversation(conversation_id, ctx);
        });
        assert_eq!(is_listed(&app), vec![false]);
    });
}

#[test]
fn deleting_a_conversation_closes_the_tab_that_only_held_it() {
    let _flags = enable_projects_panel();
    App::test((), |mut app| async move {
        let (workspace, _) = workspace_with_conversations(&mut app, vec![]);
        workspace.update(&mut app, |workspace, ctx| {
            workspace.add_terminal_tab(false, ctx);
        });
        let conversation_id = start_conversation(&mut app, &workspace);

        workspace.update(&mut app, |workspace, ctx| {
            assert_eq!(workspace.tab_count(), 2);
            workspace.handle_action(
                &WorkspaceAction::ExecuteDeleteConversation {
                    conversation_id,
                    terminal_view_id: None,
                },
                ctx,
            );
            assert_eq!(workspace.tab_count(), 1);
        });
    });
}

#[test]
fn a_local_conversation_can_be_retitled() {
    let _flags = enable_projects_panel();
    App::test((), |mut app| async move {
        let (workspace, panel) = workspace_with_conversations(&mut app, vec![]);
        let terminal_id = workspace.update(&mut app, |workspace, ctx| {
            workspace.active_session_view(ctx).unwrap().id()
        });
        let conversation_id = AIConversationId::new();
        let task = create_api_task("root", vec![create_message("message", "root")]);
        let conversation = AIConversation::new_restored(conversation_id, vec![task], None).unwrap();
        BlocklistAIHistoryModel::handle(&app).update(&mut app, |history, ctx| {
            history.restore_conversations(terminal_id, vec![conversation], ctx);
        });

        BlocklistAIHistoryModel::handle(&app).update(&mut app, |history, ctx| {
            assert!(history.rename_local_conversation(
                conversation_id,
                "New title".to_string(),
                ctx
            ));
            assert_eq!(
                history
                    .conversation(&conversation_id)
                    .and_then(AIConversation::title),
                Some("New title".to_string())
            );
            assert!(!history.rename_local_conversation(
                AIConversationId::new(),
                "New title".to_string(),
                ctx
            ));
        });

        // Clearing the name leaves the conversation as it was.
        panel.update(&mut app, |panel, ctx| {
            panel.renaming = Some(conversation_id);
            panel.finish_rename(ctx);
            assert_eq!(panel.renaming, None);
        });
        BlocklistAIHistoryModel::handle(&app).read(&app, |history, _| {
            assert_eq!(
                history
                    .conversation(&conversation_id)
                    .and_then(AIConversation::title),
                Some("New title".to_string())
            );
        });
    });
}

#[test]
fn clicks_with_modifiers_select_conversations() {
    App::test((), |mut app| async move {
        let conversations = ["a", "b", "c", "d"]
            .map(|title| conversation(title, None))
            .into();
        let (_, panel) = workspace_with_conversations(&mut app, conversations);
        let ids = panel.read(&app, |panel, _| {
            panel.sections[0]
                .rows
                .iter()
                .map(|row| row.entry.id)
                .collect::<Vec<_>>()
        });
        let click = |app: &mut App, index: usize, extends_selection, toggles_selection| {
            let id = ids[index];
            panel.update(app, |panel, ctx| {
                panel.handle_action(
                    &ProjectsPanelAction::ClickConversation {
                        id,
                        extends_selection,
                        toggles_selection,
                    },
                    ctx,
                );
                panel.selection.clone()
            })
        };
        let selected = |indices: &[usize]| Some(indices.iter().map(|index| ids[*index]).collect());

        assert_eq!(click(&mut app, 2, false, true), selected(&[2]));
        assert_eq!(click(&mut app, 0, true, false), selected(&[0, 1, 2]));
        // Once selecting, a plain click picks rather than opens.
        assert_eq!(click(&mut app, 1, false, false), selected(&[0, 2]));
        assert_eq!(click(&mut app, 3, false, false), selected(&[0, 2, 3]));

        panel.update(&mut app, |panel, ctx| {
            panel.cancel_selection(ctx);
            assert_eq!(panel.selected_count(), None);
            panel.handle_action(
                &ProjectsPanelAction::SelectInSection(SectionKey::Recent),
                ctx,
            );
            assert_eq!(panel.selected_count(), Some(0));
        });
    });
}

#[test]
fn selecting_ends_once_everything_selected_is_gone() {
    App::test((), |mut app| async move {
        let (_, panel) =
            workspace_with_conversations(&mut app, vec![conversation("only", Some("/work/api"))]);
        panel.update(&mut app, |panel, ctx| {
            let id = panel.sections[0].rows[0].entry.id;
            panel.toggle_selected(id, ctx);
            assert_eq!(panel.selected_count(), Some(1));

            panel.set_search_query("nothing matches".to_string(), ctx);
            assert_eq!(panel.selected_count(), None);
        });
    });
}

#[test]
fn deletes_several_conversations_at_once() {
    let _flags = enable_projects_panel();
    App::test((), |mut app| async move {
        let (workspace, _) = workspace_with_conversations(&mut app, vec![]);
        let mut ids = Vec::new();
        for _ in 0..2 {
            workspace.update(&mut app, |workspace, ctx| {
                workspace.add_terminal_tab(false, ctx);
            });
            ids.push(start_conversation(&mut app, &workspace));
        }

        workspace.update(&mut app, |workspace, ctx| {
            assert_eq!(workspace.tab_count(), 3);
            workspace.delete_conversations(ids.iter().map(|id| (*id, None)), ctx);
            assert_eq!(workspace.tab_count(), 1);
        });
        BlocklistAIHistoryModel::handle(&app).read(&app, |history, _| {
            assert!(ids.iter().all(|id| history.conversation(id).is_none()));
        });
    });
}

#[test]
fn renders_every_section_state() {
    let _conversation_list = FeatureFlag::AgentViewConversationListView.override_enabled(true);
    App::test((), |mut app| async move {
        let conversations = (0..COLLAPSED_CONVERSATION_COUNT + 2)
            .map(|index| conversation(&format!("conversation {index}"), Some("/work/api")))
            .chain([conversation("elsewhere", None)])
            .collect();
        let (workspace, panel) = workspace_with_conversations(&mut app, conversations);
        workspace.update(&mut app, |workspace, ctx| {
            workspace.vertical_tabs_panel_open = true;
            ctx.notify();
        });

        let window_id = panel.read(&app, |panel, _| panel.window_id);
        let presenter = Rc::new(RefCell::new(Presenter::new(window_id)));
        let render = |app: &mut App| {
            let mut updated = EntityIdSet::default();
            updated.insert(app.root_view_id(window_id).unwrap());
            updated.insert(panel.id());
            let presenter = presenter.clone();
            app.update(move |ctx| {
                let invalidation = WindowInvalidation {
                    updated,
                    ..Default::default()
                };
                presenter.borrow_mut().invalidate(invalidation, ctx);
                presenter
                    .borrow_mut()
                    .build_scene(vec2f(1200., 800.), 1., None, ctx);
            });
        };

        render(&mut app);

        add_project(&mut app, "/work/api");
        add_project(&mut app, "/other/api");
        render(&mut app);

        let folder = tempfile::tempdir().unwrap();
        add_project(&mut app, folder.path());
        let conversation_id = panel.read(&app, |panel, _| {
            panel
                .sections
                .iter()
                .find_map(|section| section.rows.first())
                .map(|row| row.entry.id)
                .unwrap()
        });
        let api = PathBuf::from("/work/api");
        for action in [
            ProjectsPanelAction::ToggleSection(SectionKey::Project(api.clone())),
            ProjectsPanelAction::ToggleShowAll(SectionKey::Project(api.clone())),
            ProjectsPanelAction::ToggleMenu(MenuTarget::Project(api)),
            ProjectsPanelAction::ToggleMenu(MenuTarget::Conversation(conversation_id)),
            ProjectsPanelAction::NewConversation(folder.path().to_path_buf()),
            ProjectsPanelAction::ToggleMenu(MenuTarget::Recent),
            ProjectsPanelAction::SelectInSection(SectionKey::Recent),
            ProjectsPanelAction::ToggleSelected(conversation_id),
            ProjectsPanelAction::ToggleMenu(MenuTarget::Conversation(conversation_id)),
            ProjectsPanelAction::ToggleSection(SectionKey::Recent),
        ] {
            panel.update(&mut app, |panel, ctx| panel.handle_action(&action, ctx));
            render(&mut app);
        }
    });
}
