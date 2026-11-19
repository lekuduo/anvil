//! The side panel listing a conversation's subagents.
//!
//! It shows the latest set of subagents the agent started: totals across them, then one row
//! per subagent, running ones first, each with a pixel crab in a costume and colour of its
//! own so the rows tell apart at a glance. The layout follows savvy-progress's agents pane. Opening a row shows the task it was given and a
//! timeline of its steps.
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use pathfinder_color::ColorU;
use warp_core::ui::appearance::Appearance;
use warp_core::ui::theme::color::internal_colors;
use warp_core::ui::theme::{AnsiColorIdentifier, WarpTheme};
use warpui::elements::new_scrollable::{NewScrollable, ScrollableAppearance, SingleAxisConfig};
use warpui::elements::{
    Border, ClippedScrollStateHandle, ConstrainedBox, Container, CornerRadius, CrossAxisAlignment,
    Empty, Expanded, Flex, Hoverable, MainAxisSize, MouseStateHandle, ParentElement, Radius,
    ScrollbarWidth, Text,
};
use warpui::fonts::{Properties, Weight};
use warpui::platform::Cursor;
use warpui::{AppContext, Element, Entity, SingletonEntity, TypedActionView, View, ViewContext};

use crate::ai::agent::conversation::{AIConversation, AIConversationId};
use crate::ai::agent::todos::AIAgentTodoList;
use crate::ai::agent::{AIAgentActionType, AIAgentOutputMessageType, AIAgentOutputStatus};
use crate::ai::blocklist::BlocklistAIHistoryModel;
use crate::ai::blocklist::crab::{Costume, crab_width, render_crab};
use crate::ai::blocklist::inline_action::subagent_card::{
    GroupMember, SubagentProgress, SubagentState, group_elapsed, render_details,
};
use crate::ui_components::blended_colors;

const PADDING: f32 = 18.;
const TILE_SPACING: f32 = 8.;
const TILE_RADIUS: f32 = 8.;
const ROW_VERTICAL_PADDING: f32 = 12.;
const CRAB_UNIT: f32 = 1.2;
const CRAB_COLUMN_WIDTH: f32 = 48.;
/// How often a running subagent's row redraws, which is also its crab's walking pace.
const TICK: Duration = Duration::from_millis(250);
const PROGRESS_HEIGHT: f32 = 4.;
const STATUS_DOT_SIZE: f32 = 8.;

/// One subagent as the panel shows it.
struct Entry {
    id: String,
    /// Picked by its place among the subagents started together, so they look different.
    costume: Costume,
    member: GroupMember,
}

/// The latest set of subagents a conversation started.
struct Fanout {
    /// The question that led to them.
    title: Option<String>,
    entries: Vec<Entry>,
}

#[derive(Clone, Debug)]
pub enum SubagentsPanelAction {
    ToggleRow(String),
    ToggleFinished,
}

pub struct SubagentsPanel {
    conversation_id: Option<AIConversationId>,
    /// The call of the subagent opened from, whose set of subagents is shown.
    shown_action_id: Option<String>,
    expanded: HashSet<String>,
    finished_collapsed: bool,
    row_mouse_states: RefCell<HashMap<String, MouseStateHandle>>,
    finished_header_mouse_state: MouseStateHandle,
    scroll_state: ClippedScrollStateHandle,
    clock_scheduled: bool,
}

impl SubagentsPanel {
    pub fn new(ctx: &mut ViewContext<Self>) -> Self {
        ctx.subscribe_to_model(&BlocklistAIHistoryModel::handle(ctx), |panel, _, _, ctx| {
            if panel.conversation_id.is_some() {
                ctx.notify();
                panel.keep_clock_running(ctx);
            }
        });
        Self {
            conversation_id: None,
            shown_action_id: None,
            expanded: HashSet::new(),
            finished_collapsed: false,
            row_mouse_states: RefCell::default(),
            finished_header_mouse_state: MouseStateHandle::default(),
            scroll_state: ClippedScrollStateHandle::default(),
            clock_scheduled: false,
        }
    }

    pub fn show(
        &mut self,
        conversation_id: AIConversationId,
        action_id: String,
        ctx: &mut ViewContext<Self>,
    ) {
        if self.conversation_id != Some(conversation_id) {
            self.expanded.clear();
        }
        self.conversation_id = Some(conversation_id);
        self.shown_action_id = Some(action_id);
        self.keep_clock_running(ctx);
        ctx.notify();
    }

    /// Redraws while a subagent runs, so its clock moves and its crab walks between updates.
    fn keep_clock_running(&mut self, ctx: &mut ViewContext<Self>) {
        if self.clock_scheduled {
            return;
        }
        let is_running = self.fanout(ctx).is_some_and(|fanout| {
            fanout
                .entries
                .iter()
                .any(|entry| entry.member.state == SubagentState::Running)
        });
        if !is_running {
            return;
        }
        self.clock_scheduled = true;
        ctx.spawn(
            async { warpui::r#async::Timer::after(TICK).await },
            |panel, _, ctx| {
                panel.clock_scheduled = false;
                ctx.notify();
                panel.keep_clock_running(ctx);
            },
        );
    }

    fn fanout(&self, app: &AppContext) -> Option<Fanout> {
        let conversation =
            BlocklistAIHistoryModel::as_ref(app).conversation(&self.conversation_id?)?;
        // The set the subagent opened from belongs to; failing that, the latest.
        self.shown_action_id
            .as_deref()
            .and_then(|action_id| fanout_with(conversation, Some(action_id)))
            .or_else(|| fanout_with(conversation, None))
    }

    /// The agent's todo list, if it has one with anything on it.
    fn todo_list(&self, app: &AppContext) -> Option<AIAgentTodoList> {
        let conversation =
            BlocklistAIHistoryModel::as_ref(app).conversation(&self.conversation_id?)?;
        conversation
            .todo_lists()
            .last()
            .filter(|list| !list.is_empty())
            .cloned()
    }

    /// Adds what the agent still plans to do, after `started`'s worth of costumes.
    ///
    /// A todo a subagent is already working on is shown by that subagent, so it is left out
    /// here, as savvy-progress does, matching a subagent to a todo by what each is called.
    fn add_planned(
        &self,
        column: &mut Flex,
        todos: &AIAgentTodoList,
        started: &[&str],
        app: &AppContext,
    ) {
        let started: HashSet<String> = started.iter().map(|name| normalized(name)).collect();
        let first_number = todos.completed_items().len() + 1;
        let planned: Vec<(usize, &str)> = todos
            .pending_items()
            .iter()
            .enumerate()
            .filter(|(_, todo)| !started.contains(&normalized(&todo.title)))
            .map(|(position, todo)| (position, todo.title.as_str()))
            .collect();
        if planned.is_empty() {
            return;
        }
        column.add_child(self.render_section_header("Planned", planned.len(), false, app));
        let theme = Appearance::as_ref(app).theme();
        for (shown, (position, title)) in planned.iter().enumerate() {
            if shown > 0 {
                column.add_child(divider(theme));
            }
            column.add_child(render_planned_row(
                first_number + position,
                title,
                // Warp counts the first pending todo as the one being worked on.
                *position == 0,
                Costume::for_index(started.len() + shown),
                app,
            ));
        }
    }

    fn row_mouse_state(&self, id: &str) -> MouseStateHandle {
        self.row_mouse_states
            .borrow_mut()
            .entry(id.to_owned())
            .or_default()
            .clone()
    }

    fn render_row(&self, entry: &Entry, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let surface = theme.background();
        let progress = &entry.member.progress;
        let state = entry.member.state;
        let color = entry.costume.color();
        let font = appearance.ui_font_family();
        let size = appearance.ui_font_size() + 1.;
        let small = appearance.ui_font_size();
        let muted = blended_colors::text_sub(theme, surface);

        let title = Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(
                Expanded::new(
                    1.,
                    Text::new_inline(progress.description().to_owned(), font, size + 1.)
                        .with_style(Properties::default().weight(Weight::Bold))
                        .with_color(blended_colors::text_main(theme, surface))
                        .finish(),
                )
                .finish(),
            )
            .with_child(status_mark(state, color, walk_step(), theme, font, size))
            .finish();

        let mut kind = Flex::row().with_cross_axis_alignment(CrossAxisAlignment::Center);
        if let Some(name) = progress.kind() {
            kind.add_child(
                Text::new_inline(name.to_owned(), font, small)
                    .with_color(color)
                    .finish(),
            );
        }
        if let Some(model) = progress.model_name() {
            let model = match progress.effort() {
                Some(effort) => format!("{model} · {effort}"),
                None => model,
            };
            kind.add_child(
                Container::new(
                    Text::new_inline(model, font, small)
                        .with_color(muted)
                        .finish(),
                )
                .with_margin_left(6.)
                .finish(),
            );
        }

        let mut doing = format!(
            "{}/{} steps",
            progress.finished_step_count(),
            progress.step_count()
        );
        if state == SubagentState::Running {
            doing.push_str(" · ");
            doing.push_str(
                progress
                    .current_tool()
                    .unwrap_or(if progress.step_count() == 0 {
                        "Starting"
                    } else {
                        "Thinking"
                    }),
            );
        }
        let mut figures = Vec::new();
        if let Some(percent) = progress.context_percent() {
            figures.push(format!("ctx {percent}%"));
        }
        if let Some(tokens) = progress.tokens() {
            figures.push(format_count(tokens));
        }
        if let Some(cost) = progress.estimated_cost() {
            figures.push(format!("≈{}", format_cost(cost)));
        }
        if let Some(elapsed) = progress.elapsed(state) {
            figures.push(format_clock(elapsed));
        }
        let facts = Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(
                Expanded::new(
                    1.,
                    Text::new_inline(doing, font, small)
                        .with_color(blended_colors::text_main(theme, surface))
                        .finish(),
                )
                .finish(),
            )
            .with_child(
                Text::new_inline(figures.join(" · "), font, small)
                    .with_color(muted)
                    .finish(),
            )
            .finish();

        let mut body = Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(title)
            .with_child(Container::new(kind.finish()).with_margin_top(3.).finish())
            .with_child(Container::new(facts).with_margin_top(5.).finish())
            .with_child(
                Container::new(progress_bar(entry.member.share_done(), color, theme))
                    .with_margin_top(7.)
                    .finish(),
            );
        if self.expanded.contains(&entry.id) {
            body.add_child(
                Container::new(render_details(progress, state, app))
                    .with_margin_top(8.)
                    .finish(),
            );
        }

        let row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Start)
            .with_child(
                ConstrainedBox::new(
                    Container::new(render_crab(
                        entry.costume,
                        CRAB_UNIT,
                        (state == SubagentState::Running).then(animation_frame),
                        state == SubagentState::Interrupted,
                    ))
                    .with_margin_top(2.)
                    .finish(),
                )
                .with_width(CRAB_COLUMN_WIDTH.max(crab_width(CRAB_UNIT) + 8.))
                .finish(),
            )
            .with_child(Expanded::new(1., body.finish()).finish())
            .finish();

        let id = entry.id.clone();
        Hoverable::new(self.row_mouse_state(&entry.id), move |hover| {
            let mut container = Container::new(row)
                .with_vertical_padding(ROW_VERTICAL_PADDING)
                .with_horizontal_padding(6.)
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)));
            if hover.is_hovered() {
                container = container.with_background(internal_colors::fg_overlay_1(theme));
            }
            container.finish()
        })
        .on_click(move |ctx, _, _| {
            ctx.dispatch_typed_action(SubagentsPanelAction::ToggleRow(id.clone()))
        })
        .with_cursor(Cursor::PointingHand)
        .finish()
    }

    fn render_section_header(
        &self,
        label: &str,
        count: usize,
        collapsible: bool,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let text = match (collapsible, self.finished_collapsed) {
            (true, true) => format!("▸ {label} · {count}"),
            (true, false) => format!("▾ {label} · {count}"),
            (false, _) => format!("{label} · {count}"),
        };
        let header = Container::new(
            Text::new_inline(
                text,
                appearance.ui_font_family(),
                appearance.ui_font_size() + 1.,
            )
            .with_color(blended_colors::text_sub(theme, theme.background()))
            .finish(),
        )
        .with_margin_top(18.)
        .with_margin_bottom(4.)
        .finish();
        if !collapsible {
            return header;
        }
        Hoverable::new(self.finished_header_mouse_state.clone(), |_| header)
            .on_click(|ctx, _, _| ctx.dispatch_typed_action(SubagentsPanelAction::ToggleFinished))
            .with_cursor(Cursor::PointingHand)
            .finish()
    }
}

impl Entity for SubagentsPanel {
    type Event = ();
}

impl TypedActionView for SubagentsPanel {
    type Action = SubagentsPanelAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        match action {
            SubagentsPanelAction::ToggleRow(id) => {
                if !self.expanded.remove(id) {
                    self.expanded.insert(id.clone());
                }
            }
            SubagentsPanelAction::ToggleFinished => {
                self.finished_collapsed = !self.finished_collapsed;
            }
        }
        ctx.notify();
    }
}

impl View for SubagentsPanel {
    fn ui_name() -> &'static str {
        "SubagentsPanel"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let surface = theme.background();
        let font = appearance.ui_font_family();
        let size = appearance.ui_font_size();

        let mut column = Flex::column().with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        column.add_child(
            Text::new_inline("Agents", font, size + 5.)
                .with_style(Properties::default().weight(Weight::Bold))
                .with_color(blended_colors::text_main(theme, surface))
                .finish(),
        );

        let todos = self.todo_list(app);
        let Some(fanout) = self.fanout(app) else {
            if let Some(todos) = &todos {
                column.add_child(render_task_count(todos, app));
                self.add_planned(&mut column, todos, &[], app);
                return self.scrollable(column.finish(), app);
            }
            column.add_child(
                Container::new(
                    Text::new("No subagents in this conversation yet.", font, size)
                        .with_color(blended_colors::text_sub(theme, surface))
                        .finish(),
                )
                .with_margin_top(12.)
                .finish(),
            );
            return Container::new(column.finish())
                .with_uniform_padding(PADDING)
                .finish();
        };

        if let Some(todos) = &todos {
            column.add_child(render_task_count(todos, app));
        }
        if let Some(title) = &fanout.title {
            column.add_child(
                Container::new(
                    Text::new(first_line(title), font, size + 1.)
                        .with_color(blended_colors::text_sub(theme, surface))
                        .finish(),
                )
                .with_margin_top(4.)
                .finish(),
            );
        }

        let members: Vec<&GroupMember> = fanout.entries.iter().map(|entry| &entry.member).collect();
        let tokens: u64 = members.iter().filter_map(|m| m.progress.tokens()).sum();
        let costs: Vec<f64> = members
            .iter()
            .filter_map(|m| m.progress.estimated_cost())
            .collect();
        let elapsed = group_elapsed(members.iter().copied());
        column.add_child(
            Container::new(
                Flex::row()
                    .with_child(tile(
                        "Cost",
                        if costs.is_empty() {
                            "—".to_owned()
                        } else {
                            format!("≈{}", format_cost(costs.iter().sum()))
                        },
                        app,
                    ))
                    .with_child(spacer(TILE_SPACING))
                    .with_child(tile(
                        "Tokens",
                        if tokens > 0 {
                            format_count(tokens)
                        } else {
                            "—".to_owned()
                        },
                        app,
                    ))
                    .with_child(spacer(TILE_SPACING))
                    .with_child(tile(
                        "Time",
                        elapsed.map(format_clock).unwrap_or_else(|| "—".to_owned()),
                        app,
                    ))
                    .finish(),
            )
            .with_margin_top(14.)
            .finish(),
        );

        let (running, finished): (Vec<&Entry>, Vec<&Entry>) = fanout
            .entries
            .iter()
            .partition(|entry| entry.member.state == SubagentState::Running);
        if !running.is_empty() {
            column.add_child(self.render_section_header("Running", running.len(), false, app));
            add_rows(&mut column, &running, self, app);
        }
        if !finished.is_empty() {
            column.add_child(self.render_section_header("Finished", finished.len(), true, app));
            if !self.finished_collapsed {
                add_rows(&mut column, &finished, self, app);
            }
        }
        if let Some(todos) = &todos {
            let started: Vec<&str> = fanout
                .entries
                .iter()
                .map(|entry| entry.member.progress.description())
                .collect();
            self.add_planned(&mut column, todos, &started, app);
        }

        self.scrollable(column.finish(), app)
    }
}

impl SubagentsPanel {
    fn scrollable(&self, content: Box<dyn Element>, app: &AppContext) -> Box<dyn Element> {
        let theme = Appearance::as_ref(app).theme();
        NewScrollable::vertical(
            SingleAxisConfig::Clipped {
                handle: self.scroll_state.clone(),
                child: Container::new(content)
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

/// Adds `entries` as rows with a hairline between each.
fn add_rows(column: &mut Flex, entries: &[&Entry], panel: &SubagentsPanel, app: &AppContext) {
    let theme = Appearance::as_ref(app).theme();
    for (position, entry) in entries.iter().enumerate() {
        if position > 0 {
            column.add_child(divider(theme));
        }
        column.add_child(panel.render_row(entry, app));
    }
}

/// The subagents of the latest reply that started any — or, given `action_id`, of the reply
/// that started that subagent — in the order they were started.
fn fanout_with(conversation: &AIConversation, action_id: Option<&str>) -> Option<Fanout> {
    let is_agent_working = conversation.status().is_in_progress();
    conversation.exchanges_reversed().find_map(|exchange| {
        let output = exchange.output_status.output()?;
        let output = output.get();
        let is_agent_working = is_agent_working
            || matches!(
                exchange.output_status,
                AIAgentOutputStatus::Streaming { .. }
            );
        let mut entries = Vec::new();
        for message in &output.messages {
            let AIAgentOutputMessageType::Action(action) = &message.message else {
                continue;
            };
            let AIAgentActionType::CallMCPTool { input, .. } = &action.action else {
                continue;
            };
            let Some(progress) = SubagentProgress::from_args(input) else {
                continue;
            };
            let state = SubagentState::from_parts(&progress, None, is_agent_working);
            let usual_duration = progress
                .kind()
                .and_then(crate::ai::subagent_durations::estimate);
            entries.push(Entry {
                id: action.id.to_string(),
                costume: Costume::for_index(entries.len()),
                member: GroupMember {
                    progress,
                    state,
                    usual_duration,
                },
            });
        }
        let is_wanted = match action_id {
            Some(action_id) => entries.iter().any(|entry| entry.id == action_id),
            None => !entries.is_empty(),
        };
        is_wanted.then(|| Fanout {
            title: exchange
                .input
                .iter()
                .find_map(|input| input.display_query()),
            entries,
        })
    })
}

/// How far through its todo list the agent is.
fn render_task_count(todos: &AIAgentTodoList, app: &AppContext) -> Box<dyn Element> {
    let appearance = Appearance::as_ref(app);
    let theme = appearance.theme();
    Container::new(
        Text::new_inline(
            format!("Tasks {}/{}", todos.completed_items().len(), todos.len()),
            appearance.ui_font_family(),
            appearance.ui_font_size(),
        )
        .with_color(theme.accent().into_solid())
        .finish(),
    )
    .with_margin_top(4.)
    .finish()
}

/// A todo the agent has yet to finish: a faded crab, its number and title, and whether it is
/// the one being worked on.
fn render_planned_row(
    number: usize,
    title: &str,
    is_current: bool,
    costume: Costume,
    app: &AppContext,
) -> Box<dyn Element> {
    let appearance = Appearance::as_ref(app);
    let theme = appearance.theme();
    let surface = theme.background();
    let font = appearance.ui_font_family();
    let size = appearance.ui_font_size() + 1.;
    let color = costume.color();

    let heading = Flex::row()
        .with_main_axis_size(MainAxisSize::Max)
        .with_cross_axis_alignment(CrossAxisAlignment::Center)
        .with_child(
            Expanded::new(
                1.,
                Text::new_inline(format!("{number}. {}", first_line(title)), font, size + 1.)
                    .with_style(Properties::default().weight(Weight::Bold))
                    .with_color(if is_current {
                        blended_colors::text_main(theme, surface)
                    } else {
                        blended_colors::text_sub(theme, surface)
                    })
                    .finish(),
            )
            .finish(),
        )
        .with_child(if is_current {
            status_mark(
                SubagentState::Running,
                color,
                walk_step(),
                theme,
                font,
                size,
            )
        } else {
            Text::new_inline("◷", font, size + 2.)
                .with_color(blended_colors::text_disabled(theme, surface))
                .finish()
        })
        .finish();
    let state = Text::new_inline(
        if is_current { "in progress" } else { "planned" },
        font,
        appearance.ui_font_size(),
    )
    .with_color(if is_current {
        color
    } else {
        blended_colors::text_disabled(theme, surface)
    })
    .finish();

    let row = Flex::row()
        .with_cross_axis_alignment(CrossAxisAlignment::Start)
        .with_child(
            ConstrainedBox::new(
                Container::new(render_crab(costume, CRAB_UNIT, None, !is_current))
                    .with_margin_top(2.)
                    .finish(),
            )
            .with_width(CRAB_COLUMN_WIDTH.max(crab_width(CRAB_UNIT) + 8.))
            .finish(),
        )
        .with_child(
            Expanded::new(
                1.,
                Flex::column()
                    .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
                    .with_child(heading)
                    .with_child(Container::new(state).with_margin_top(3.).finish())
                    .finish(),
            )
            .finish(),
        )
        .finish();
    Container::new(row)
        .with_vertical_padding(ROW_VERTICAL_PADDING)
        .with_horizontal_padding(6.)
        .finish()
}

fn tile(label: &str, value: String, app: &AppContext) -> Box<dyn Element> {
    let appearance = Appearance::as_ref(app);
    let theme = appearance.theme();
    let surface = theme.background();
    Expanded::new(
        1.,
        Container::new(
            Flex::column()
                .with_child(
                    Text::new_inline(
                        label.to_owned(),
                        appearance.ui_font_family(),
                        appearance.ui_font_size() - 1.,
                    )
                    .with_color(blended_colors::text_sub(theme, surface))
                    .finish(),
                )
                .with_child(
                    Container::new(
                        Text::new_inline(
                            value,
                            appearance.ui_font_family(),
                            appearance.ui_font_size() + 4.,
                        )
                        .with_style(Properties::default().weight(Weight::Bold))
                        .with_color(blended_colors::text_main(theme, surface))
                        .finish(),
                    )
                    .with_margin_top(4.)
                    .finish(),
                )
                .finish(),
        )
        .with_horizontal_padding(12.)
        .with_vertical_padding(10.)
        .with_background(internal_colors::fg_overlay_1(theme))
        .with_border(Border::all(1.).with_border_fill(internal_colors::fg_overlay_2(theme)))
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(TILE_RADIUS)))
        .finish(),
    )
    .finish()
}

/// A dot in the subagent's colour while it runs, a tick or cross once done.
fn status_mark(
    state: SubagentState,
    color: ColorU,
    pulse: bool,
    theme: &WarpTheme,
    font: warpui::fonts::FamilyId,
    size: f32,
) -> Box<dyn Element> {
    let ansi = |id: AnsiColorIdentifier| -> ColorU {
        id.to_ansi_color(&theme.terminal_colors().normal).into()
    };
    match state {
        SubagentState::Running => Container::new(
            ConstrainedBox::new(Empty::new().finish())
                .with_width(STATUS_DOT_SIZE)
                .with_height(STATUS_DOT_SIZE)
                .finish(),
        )
        .with_background_color(if pulse {
            ColorU { a: 90, ..color }
        } else {
            color
        })
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(STATUS_DOT_SIZE / 2.)))
        .finish(),
        SubagentState::Succeeded => Text::new_inline("✓", font, size + 2.)
            .with_color(ansi(AnsiColorIdentifier::Green))
            .finish(),
        SubagentState::Failed => Text::new_inline("✕", font, size + 2.)
            .with_color(ansi(AnsiColorIdentifier::Red))
            .finish(),
        SubagentState::Interrupted => Text::new_inline("–", font, size + 2.)
            .with_color(blended_colors::text_disabled(theme, theme.background()))
            .finish(),
    }
}

fn progress_bar(share: f32, color: ColorU, theme: &WarpTheme) -> Box<dyn Element> {
    let radius = CornerRadius::with_all(Radius::Pixels(PROGRESS_HEIGHT / 2.));
    let segment = |weight: f32, fill: Option<ColorU>| {
        let bar = ConstrainedBox::new(Empty::new().finish())
            .with_height(PROGRESS_HEIGHT)
            .finish();
        let bar = match fill {
            Some(fill) => Container::new(bar)
                .with_background_color(fill)
                .with_corner_radius(radius)
                .finish(),
            None => bar,
        };
        Expanded::new(weight.max(f32::EPSILON), bar).finish()
    };
    Container::new(
        Flex::row()
            .with_child(segment(share, Some(color)))
            .with_child(segment(1. - share, None))
            .finish(),
    )
    .with_background(internal_colors::fg_overlay_2(theme))
    .with_corner_radius(radius)
    .finish()
}

fn divider(theme: &WarpTheme) -> Box<dyn Element> {
    Container::new(
        ConstrainedBox::new(Empty::new().finish())
            .with_height(1.)
            .finish(),
    )
    .with_background(internal_colors::fg_overlay_2(theme))
    .finish()
}

fn spacer(width: f32) -> Box<dyn Element> {
    ConstrainedBox::new(Empty::new().finish())
        .with_width(width)
        .finish()
}

/// Which of the four animation frames working crabs are on, moving on every tick.
fn animation_frame() -> u8 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    ((now.as_millis() / TICK.as_millis()) % 4) as u8
}

/// Whether a pulsing mark is in its faint half, flipping every two ticks.
fn walk_step() -> bool {
    animation_frame() >= 2
}

fn format_cost(usd: f64) -> String {
    if usd < 10. {
        format!("${usd:.2}")
    } else {
        format!("${usd:.1}")
    }
}

/// `text` with case, punctuation and spacing evened out, for telling whether two names are
/// the same.
fn normalized(text: &str) -> String {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_owned()
}

fn format_clock(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    match seconds {
        0..3600 => format!("{}:{:02}", seconds / 60, seconds % 60),
        _ => format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds % 3600 / 60,
            seconds % 60
        ),
    }
}

fn format_count(count: u64) -> String {
    match count {
        0..1000 => count.to_string(),
        1000..1_000_000 => format!("{:.1}k", count as f64 / 1000.),
        _ => format!("{:.1}M", count as f64 / 1_000_000.),
    }
}
