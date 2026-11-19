//! The panel a local agent's subagents are drawn in.
//!
//! Subagents started together share one panel: a header with how many are running and a
//! textured bar of their overall progress, then one tinted row per subagent with what it is
//! doing and how long it has taken against how long its kind usually takes. Opening a row
//! shows the task it was given and a timeline of its steps.
//!
//! Everything shown comes from the arguments of the call that started the
//! subagent, where the ACP bridge folds the subagent's work in as it arrives.
#[path = "subagent_timing.rs"]
mod timing;

use std::ops::Range;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use acp_bridge::SUBAGENT_PROGRESS_KEY;
use pathfinder_color::ColorU;
use serde::Deserialize;
use warp_core::ui::Icon;
use warp_core::ui::appearance::Appearance;
use warp_core::ui::theme::color::internal_colors;
use warp_core::ui::theme::{AnsiColorIdentifier, Fill, WarpTheme};
use warpui::elements::{
    Align, Clipped, ConstrainedBox, Container, CornerRadius, CrossAxisAlignment, Empty, Expanded,
    Flex, Hoverable, MainAxisSize, MouseStateHandle, ParentElement, Radius, Shrinkable, Text,
};
use warpui::platform::Cursor;
use warpui::{AppContext, Element, SingletonEntity};

use crate::ai::agent::conversation::AIConversationId;
use crate::ai::blocklist::action_model::AIActionStatus;
use crate::ai::subagent_transcripts::TranscriptUsage;
use crate::ui_components::blended_colors;
use crate::view_components::compactible_action_button::render_expansion_icon;
use crate::workspace::WorkspaceAction;

const PANEL_RADIUS: f32 = 10.;
const PANEL_PADDING: f32 = 12.;
const PANEL_HEADER_SPACING: f32 = 10.;
const HEADER_TITLE_MIN_WIDTH: f32 = 150.;
const PERCENT_WIDTH: f32 = 36.;
const TRACK_RADIUS: f32 = 9.;
const ROW_RADIUS: f32 = 7.;
const ROW_HORIZONTAL_PADDING: f32 = 10.;
const ROW_VERTICAL_PADDING: f32 = 4.;
const ROW_SPACING: f32 = 4.;
const STATUS_DOT_SIZE: f32 = 7.;
const ROW_DOT_SIZE: f32 = 6.;
const GUTTER_WIDTH: f32 = 40.;
const TIME_COLUMN_WIDTH: f32 = 46.;
/// Characters of texture drawn into a fill; enough to cover any width, clipped to fit.
const TEXTURE_LENGTH: usize = 240;
/// How many seconds a run of unknown length takes to read as half done.
const UNKNOWN_DURATION_SCALE: f32 = 30.;
const TIMELINE_INDENT: f32 = 15.;
const TIMELINE_ROW_SPACING: f32 = 3.;
const TIMELINE_TOOL_WIDTH: f32 = 56.;
const TIMELINE_BAR_WIDTH: f32 = 140.;
const TIMELINE_BAR_HEIGHT: f32 = 4.;
const TIMELINE_DURATION_WIDTH: f32 = 48.;
/// The share of the row a run past its usual time fills, so it still reads as unfinished.
const OVERDUE_PROGRESS: f32 = 0.96;

/// What a subagent has done so far, as recorded in its call's arguments.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct SubagentProgress {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    subagent_type: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default, deserialize_with = "millis")]
    started_at_ms: u64,
    #[serde(default)]
    steps: Vec<SubagentStep>,
    #[serde(default)]
    activity: String,
    #[serde(default)]
    summary: Option<SubagentSummary>,
    /// When it was seen to finish, for one run in the background that was never reported on.
    #[serde(default, deserialize_with = "optional_millis")]
    finished_at_ms: Option<u64>,
    /// Where Claude Code writes the transcript of one run in the background.
    #[serde(default)]
    transcript: Option<String>,
    /// The model the agent said it runs on.
    #[serde(default)]
    launched_model: Option<String>,
    /// The thread Codex runs it in, which names the file Codex records it in.
    #[serde(default)]
    codex_thread: Option<String>,
    /// What its transcript records it has used so far.
    #[serde(skip)]
    transcript_usage: Option<TranscriptUsage>,
    /// Started to run on after the turn that started it ends.
    #[serde(skip)]
    background: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct SubagentStep {
    tool: String,
    title: String,
    status: String,
    #[serde(default, deserialize_with = "millis")]
    started_at_ms: u64,
    #[serde(default, deserialize_with = "optional_millis")]
    finished_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubagentSummary {
    agent_type: Option<String>,
    resolved_model: Option<String>,
    total_duration_ms: Option<f64>,
    total_tokens: Option<f64>,
    total_tool_use_count: Option<f64>,
    #[serde(default)]
    usage: Option<SubagentUsage>,
}

/// The tokens of a subagent's last request, as the agent reported them.
#[derive(Debug, Clone, Default, Deserialize)]
struct SubagentUsage {
    #[serde(default)]
    input_tokens: f64,
    #[serde(default)]
    output_tokens: f64,
    #[serde(default)]
    cache_read_input_tokens: f64,
    #[serde(default)]
    cache_creation_input_tokens: f64,
}

/// List prices in USD per million tokens — input, output, cache read, cache write — by
/// model, the first matching row winning. Taken from savvy-progress (prices as of
/// 2026-10-10); cache writes are priced at the 1-hour rate a subscription writes at.
const PRICES: [(&str, [f64; 4]); 14] = [
    ("fable-5-1", [10., 50., 0.25, 20.]),
    ("fable", [10., 50., 1., 20.]),
    ("opus-5-5", [4., 20., 0.2, 8.]),
    ("opus", [5., 25., 0.5, 10.]),
    ("sonnet-5-5", [2., 10., 0.1, 4.]),
    ("sonnet-5", [2., 10., 0.2, 4.]),
    ("sonnet", [3., 15., 0.3, 6.]),
    ("haiku-5-5", [0.1, 0.5, 0.01, 0.2]),
    ("haiku", [1., 5., 0.1, 2.]),
    // OpenAI's, standard tier (gpt-6.1-sol $2/$10, gpt-6-sol $2/$10, gpt-5.5 $5/$30):
    // the first row that matches wins, so a specific model sits above its family.
    ("gpt-6.1-sol", [2., 10., 0.1, 5.]),
    ("gpt-6.1-terra", [1., 5., 0.05, 2.5]),
    ("gpt-6-sol", [2., 10., 0.2, 5.]),
    ("gpt-5.5", [5., 30., 0.5, 10.]),
    ("gpt", [2.5, 10., 0.25, 5.]),
];

/// What a Codex subagent has cost at list prices: its latest request priced at input and
/// output, plus everything it has written in output across the run, plus its cached input.
/// Codex reports its tokens as totals per run rather than per request, so this is nearer than
/// summing every request, whose input would count its cache again.
pub(crate) fn codex_request_cost(
    model: Option<&str>,
    last: Option<[f64; 4]>,
    total_output: f64,
    cached_input: f64,
) -> f64 {
    let [input, output, read, _] = price_per_million(model.unwrap_or_default());
    let last = last.unwrap_or_default();
    (last[0] * input + total_output * output + cached_input * read) / 1e6
}

/// List prices in USD per million tokens — input, output, cache read, cache write — for
/// `model`.
pub(crate) fn price_per_million(model: &str) -> [f64; 4] {
    let model = model.to_lowercase();
    PRICES
        .iter()
        .find(|(family, _)| model.contains(family))
        .map(|(_, price)| *price)
        .unwrap_or([4., 20., 0.2, 8.])
}

/// A time in milliseconds. The arguments it is read from pass through a format that keeps
/// every number as a float, so a whole number comes back as `1.7e12` rather than an integer.
fn millis<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    Ok(f64::deserialize(deserializer)? as u64)
}

fn optional_millis<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    Ok(Option::<f64>::deserialize(deserializer)?.map(|ms| ms as u64))
}

/// Where a subagent's run stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubagentState {
    Running,
    Succeeded,
    Failed,
    /// Stopped before it reported an outcome, such as by the turn being cancelled.
    Interrupted,
}

impl SubagentProgress {
    /// The progress recorded in a call's arguments, if the call started a subagent.
    pub(crate) fn from_args(args: &serde_json::Value) -> Option<Self> {
        let state = args.get(SUBAGENT_PROGRESS_KEY)?;
        let mut progress: Self = serde_json::from_value(state.clone()).ok()?;
        let field = |name: &str| {
            args.get(name)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .filter(|value| !value.trim().is_empty())
        };
        progress.description = field("description");
        progress.subagent_type = field("subagent_type");
        progress.prompt = field("prompt");
        progress.model = field("model");
        progress.transcript_usage = match (&progress.transcript, &progress.codex_thread) {
            (Some(transcript), _) => crate::ai::subagent_transcripts::read(transcript),
            (None, Some(thread)) => crate::ai::subagent_transcripts::read_codex(thread),
            (None, None) => None,
        };
        // Steps not reported as they happened are taken from the record.
        if progress.steps.is_empty()
            && let Some(usage) = &progress.transcript_usage
        {
            progress.steps = usage
                .steps
                .iter()
                .map(|step| SubagentStep {
                    tool: step.tool.clone(),
                    title: step.title.clone(),
                    status: if step.finished_at_ms.is_some() {
                        "completed"
                    } else {
                        "in_progress"
                    }
                    .to_owned(),
                    started_at_ms: step.started_at_ms,
                    finished_at_ms: step.finished_at_ms,
                })
                .collect();
        }
        progress.background = args
            .get("run_in_background")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        Some(progress)
    }

    /// The kind of subagent, which runs of are compared to estimate how long it takes.
    pub(crate) fn kind(&self) -> Option<&str> {
        self.subagent_type
            .as_deref()
            .or(self.summary.as_ref().and_then(|s| s.agent_type.as_deref()))
    }

    /// Whether the subagent is known to have finished.
    pub(crate) fn has_summary(&self) -> bool {
        self.summary.is_some()
            || self.finished_at_ms.is_some()
            || self
                .transcript_usage
                .as_ref()
                .is_some_and(|usage| usage.is_finished)
    }

    /// How long the subagent ran, as the agent reported it.
    pub(crate) fn reported_duration(&self) -> Option<Duration> {
        let ms = self.summary.as_ref()?.total_duration_ms?;
        Some(Duration::from_millis(ms as u64))
    }

    /// How long the subagent ran, or has been running.
    ///
    /// One that stopped without the agent reporting its duration — a background subagent
    /// whose report came after the turn — ran until its last step finished.
    pub(crate) fn elapsed(&self, state: SubagentState) -> Option<Duration> {
        if let Some(duration) = self.reported_duration() {
            return Some(duration);
        }
        let span = self.time_span(state)?;
        Some(Duration::from_millis(span.end.saturating_sub(span.start)))
    }

    fn time_span(&self, state: SubagentState) -> Option<Range<u64>> {
        let start = self
            .transcript_usage
            .as_ref()
            .and_then(|usage| usage.started_at_ms)
            .or_else(|| (self.started_at_ms > 0).then_some(self.started_at_ms))?;
        let recorded_end = self
            .transcript_usage
            .as_ref()
            .filter(|usage| usage.is_finished)
            .and_then(|usage| usage.finished_at_ms.or(usage.last_activity_ms))
            .or(self.finished_at_ms);
        let end = if let Some(duration) = self.reported_duration() {
            start.saturating_add(duration.as_millis() as u64)
        } else if let Some(end) = recorded_end {
            end
        } else {
            match state {
                SubagentState::Running => now_ms(),
                SubagentState::Succeeded | SubagentState::Failed | SubagentState::Interrupted => {
                    self.steps
                        .iter()
                        .filter_map(|step| step.finished_at_ms)
                        .max()?
                }
            }
        };
        Some(start..end.max(start))
    }

    fn timeline_steps(&self, state: SubagentState, span: &Range<u64>) -> Vec<SubagentStep> {
        let spans: Vec<_> = self
            .steps
            .iter()
            .map(|step| step.started_at_ms..step.finished_at_ms.unwrap_or(span.end))
            .collect();
        let spans = timing::step_spans(&spans, span.start);
        let previous_end = spans
            .iter()
            .map(|step| step.end)
            .max()
            .unwrap_or(span.start);
        let mut result: Vec<_> = self
            .steps
            .iter()
            .zip(spans)
            .map(|(step, span)| {
                let mut step = step.clone();
                step.started_at_ms = span.start;
                step
            })
            .collect();

        if previous_end < span.end && self.steps.iter().all(|step| step.finished_at_ms.is_some()) {
            let running = state == SubagentState::Running;
            let (tool, title, status) = match state {
                SubagentState::Running => {
                    ("think", "Thinking / preparing next step", "in_progress")
                }
                SubagentState::Succeeded => ("reply", "Final response", "completed"),
                SubagentState::Failed => ("error", "Agent failed", "failed"),
                SubagentState::Interrupted => ("stop", "Agent stopped", "cancelled"),
            };
            result.push(SubagentStep {
                tool: tool.to_owned(),
                title: title.to_owned(),
                status: status.to_owned(),
                started_at_ms: previous_end,
                finished_at_ms: (!running).then_some(span.end),
            });
        }
        result
    }

    pub(crate) fn description(&self) -> &str {
        self.description.as_deref().unwrap_or("Subagent")
    }

    pub(crate) fn step_count(&self) -> usize {
        self.steps.len()
    }

    pub(crate) fn finished_step_count(&self) -> usize {
        self.steps
            .iter()
            .filter(|step| !matches!(step.status.as_str(), "pending" | "in_progress"))
            .count()
    }

    /// The tokens in the subagent's context: as the agent reported them once it finished, or
    /// as its transcript records them while it runs in the background.
    pub(crate) fn tokens(&self) -> Option<u64> {
        if let Some(tokens) = self
            .summary
            .as_ref()
            .and_then(|summary| summary.total_tokens)
        {
            return Some(tokens as u64);
        }
        let usage = self.transcript_usage.as_ref()?;
        (usage.context_tokens > 0).then_some(usage.context_tokens)
    }

    /// What the subagent cost at list prices: an estimate from its reported tokens.
    pub(crate) fn estimated_cost(&self) -> Option<f64> {
        if let Some(usage) = self
            .transcript_usage
            .as_ref()
            .filter(|usage| usage.cost > 0.)
        {
            return Some(usage.cost);
        }
        // Codex records its tokens but is not priced here, so its cost is worked out here too.
        if self.codex_thread.is_some()
            && let Some(usage) = self.transcript_usage.as_ref()
        {
            return Some(codex_request_cost(
                self.model(),
                usage.last_request,
                usage.total_output_tokens,
                usage.cached_input_tokens,
            ));
        }
        let usage = self.summary.as_ref()?.usage.as_ref()?;
        let [input, output, read, write] = price_per_million(self.model()?);
        Some(
            (usage.input_tokens * input
                + usage.output_tokens * output
                + usage.cache_read_input_tokens * read
                + usage.cache_creation_input_tokens * write)
                / 1e6,
        )
    }

    /// How full the subagent's context window got, as a percentage.
    pub(crate) fn context_percent(&self) -> Option<u32> {
        let reported = self
            .summary
            .as_ref()
            .and_then(|summary| summary.usage.as_ref());
        let context = match (reported, &self.transcript_usage) {
            (Some(usage), _) => {
                usage.input_tokens
                    + usage.cache_read_input_tokens
                    + usage.cache_creation_input_tokens
            }
            (None, Some(usage)) if usage.context_tokens > 0 => usage.context_tokens as f64,
            _ => return None,
        };
        let model = self.model()?.to_lowercase();
        let window = match self
            .transcript_usage
            .as_ref()
            .and_then(|usage| usage.context_window)
        {
            Some(window) => window as f64,
            None if model.contains("haiku-4") || model.contains("claude-3") => 200_000.,
            None => 1_000_000.,
        };
        Some(((context / window) * 100.).round().clamp(1., 100.) as u32)
    }

    /// The reasoning effort the subagent runs at, such as `medium`, once its transcript says.
    pub(crate) fn effort(&self) -> Option<&str> {
        self.transcript_usage.as_ref()?.effort.as_deref()
    }

    /// The model as people name it: `claude-opus-5-5` reads `Opus 5.5`.
    pub(crate) fn model_name(&self) -> Option<String> {
        let id = self.model()?;
        let lower = id.to_lowercase();
        for family in ["fable", "mythos", "opus", "sonnet", "haiku"] {
            let Some(start) = lower.find(family) else {
                continue;
            };
            let version: Vec<&str> = lower[start + family.len()..]
                .split('-')
                .filter(|part| {
                    !part.is_empty() && part.len() <= 2 && part.chars().all(|c| c.is_ascii_digit())
                })
                .take(2)
                .collect();
            let mut name = family[..1].to_uppercase() + &family[1..];
            if !version.is_empty() {
                name.push(' ');
                name.push_str(&version.join("."));
            }
            return Some(name);
        }
        Some(id.trim_start_matches("claude-").to_owned())
    }

    /// The tool the subagent is using now, if it is in the middle of one.
    pub(crate) fn current_tool(&self) -> Option<&str> {
        self.steps
            .iter()
            .rev()
            .find(|step| matches!(step.status.as_str(), "pending" | "in_progress"))
            .map(|step| step.tool.as_str())
    }

    pub(crate) fn model(&self) -> Option<&str> {
        self.summary
            .as_ref()
            .and_then(|summary| summary.resolved_model.as_deref())
            .or(self
                .transcript_usage
                .as_ref()
                .and_then(|usage| usage.model.as_deref()))
            .or(self.launched_model.as_deref())
            .or(self.model.as_deref())
    }
}

/// One subagent among those started together, with what is needed to draw it.
pub(crate) struct GroupMember {
    pub(crate) progress: SubagentProgress,
    pub(crate) state: SubagentState,
    /// How long subagents of its kind usually take, once any has finished.
    pub(crate) usual_duration: Option<Duration>,
}

impl SubagentState {
    /// Where a subagent stands, from its call's status and whether the agent that started
    /// it is still at work.
    ///
    /// A subagent is done when the agent reports on it, not when its call finishes: the call
    /// of one run in the background finishes as soon as it is launched.
    pub(crate) fn from_parts(
        progress: &SubagentProgress,
        status: Option<&AIActionStatus>,
        is_agent_working: bool,
    ) -> Self {
        match status {
            Some(status) if status.is_failed() => Self::Failed,
            Some(status) if status.is_cancelled() => Self::Interrupted,
            _ if progress.has_summary() => Self::Succeeded,
            _ if is_agent_working => Self::Running,
            // A subagent whose steps all finished got to the end, even when the agent's
            // report on it never came, as with one run in the background.
            _ if progress.step_count() > 0 && progress.current_tool().is_none() => Self::Succeeded,
            _ => Self::Interrupted,
        }
    }
}

impl GroupMember {
    /// How far along the subagent is, from nothing to done.
    ///
    /// A running one is judged against how long its kind usually takes; with no history it
    /// creeps towards done, so the bar still moves without claiming to know.
    pub(crate) fn share_done(&self) -> f32 {
        match self.state {
            SubagentState::Succeeded | SubagentState::Failed | SubagentState::Interrupted => 1.,
            SubagentState::Running => {
                let elapsed = self
                    .progress
                    .elapsed(self.state)
                    .unwrap_or_default()
                    .as_secs_f32();
                match self.usual_duration {
                    Some(usual) => (elapsed / usual.as_secs_f32().max(1.)).min(OVERDUE_PROGRESS),
                    None => {
                        (1. - 1. / (1. + elapsed / UNKNOWN_DURATION_SCALE)).min(OVERDUE_PROGRESS)
                    }
                }
            }
        }
    }
}

pub(crate) fn group_elapsed<'a>(
    members: impl Iterator<Item = &'a GroupMember>,
) -> Option<Duration> {
    timing::group_elapsed(members.filter_map(|member| member.progress.time_span(member.state)))
}

/// Draws the subagent at `index` of `group`, as its slice of the panel the group shares.
///
/// Each subagent's call is a view of its own, so the panel is drawn in slices: the first
/// carries the group's header, and only the first and last round their outer corners.
pub(crate) fn render_subagent_segment(
    group: &[GroupMember],
    index: usize,
    target: Option<(AIConversationId, String)>,
    mouse_state: MouseStateHandle,
    app: &AppContext,
) -> Box<dyn Element> {
    let appearance = Appearance::as_ref(app);
    let theme = appearance.theme();
    let member = &group[index];
    let is_first = index == 0;
    let is_last = index + 1 == group.len();

    let mut column = Flex::column().with_cross_axis_alignment(CrossAxisAlignment::Stretch);
    if is_first {
        column.add_child(
            Container::new(render_group_header(group, app))
                .with_margin_bottom(PANEL_HEADER_SPACING)
                .finish(),
        );
    }
    column.add_child(render_member_row(member, index, target, mouse_state, app));

    let radius = Radius::Pixels(PANEL_RADIUS);
    let corners = match (is_first, is_last) {
        (true, true) => CornerRadius::with_all(radius),
        (true, false) => CornerRadius::with_top(radius),
        (false, true) => CornerRadius::with_bottom(radius),
        (false, false) => CornerRadius::default(),
    };
    Container::new(column.finish())
        .with_horizontal_padding(PANEL_PADDING)
        .with_padding_top(if is_first { PANEL_PADDING } else { 0. })
        .with_padding_bottom(if is_last { PANEL_PADDING } else { ROW_SPACING })
        .with_background_color(panel_color(theme))
        .with_corner_radius(corners)
        .finish()
}

/// The group's state at a glance: how many are running and done, and a bar of overall progress.
fn render_group_header(group: &[GroupMember], app: &AppContext) -> Box<dyn Element> {
    let appearance = Appearance::as_ref(app);
    let theme = appearance.theme();
    let surface = panel_color(theme);
    let font_size = appearance.monospace_font_size() - 1.;

    let running = group
        .iter()
        .filter(|member| member.state == SubagentState::Running)
        .count();
    let failed = group
        .iter()
        .filter(|member| member.state == SubagentState::Failed)
        .count();
    let finished = group.len() - running;
    let share = group.iter().map(GroupMember::share_done).sum::<f32>() / group.len().max(1) as f32;
    let group_state = if running > 0 {
        SubagentState::Running
    } else if failed > 0 {
        SubagentState::Failed
    } else if group
        .iter()
        .all(|member| member.state == SubagentState::Succeeded)
    {
        SubagentState::Succeeded
    } else {
        SubagentState::Interrupted
    };
    let elapsed = group_elapsed(group.iter()).unwrap_or_default();

    let mut counts = Vec::new();
    if running > 0 {
        counts.push(format!("{running} running"));
    }
    if finished > 0 {
        counts.push(format!("{finished} done"));
    }

    let title = Flex::row()
        .with_cross_axis_alignment(CrossAxisAlignment::Center)
        .with_child(
            Container::new(dot(state_color(group_state, theme), STATUS_DOT_SIZE))
                .with_margin_right(8.)
                .finish(),
        )
        .with_child(
            Text::new_inline(
                match group.len() {
                    1 => "Agent".to_owned(),
                    count => format!("{count} agents"),
                },
                appearance.ui_font_family(),
                appearance.monospace_font_size(),
            )
            .with_color(blended_colors::text_main(theme, surface))
            .finish(),
        )
        .with_child(
            Container::new(
                Text::new_inline(counts.join(" · "), appearance.ui_font_family(), font_size)
                    .with_color(blended_colors::text_disabled(theme, surface))
                    .finish(),
            )
            .with_margin_left(8.)
            .finish(),
        )
        .finish();

    Flex::row()
        .with_main_axis_size(MainAxisSize::Max)
        .with_cross_axis_alignment(CrossAxisAlignment::Center)
        .with_child(
            ConstrainedBox::new(title)
                .with_min_width(HEADER_TITLE_MIN_WIDTH)
                .finish(),
        )
        .with_child(
            Expanded::new(
                1.,
                Container::new(render_progress_track(share, group_state, elapsed, app))
                    .with_horizontal_margin(12.)
                    .finish(),
            )
            .finish(),
        )
        .with_child(
            ConstrainedBox::new(
                Text::new_inline(
                    // With no history for a running subagent the bar only creeps, so a
                    // number would claim more than is known.
                    if group.iter().any(|member| {
                        member.state == SubagentState::Running && member.usual_duration.is_none()
                    }) {
                        String::new()
                    } else {
                        format!("{}%", (share * 100.).round() as u32)
                    },
                    appearance.monospace_font_family(),
                    font_size,
                )
                .with_color(blended_colors::text_disabled(theme, surface))
                .finish(),
            )
            .with_width(PERCENT_WIDTH)
            .finish(),
        )
        .finish()
}

/// A thick rounded track: the done share textured in the group's colour, a capsule with the
/// time where the fill ends, and a sparse dotted remainder.
fn render_progress_track(
    share: f32,
    state: SubagentState,
    elapsed: Duration,
    app: &AppContext,
) -> Box<dyn Element> {
    let appearance = Appearance::as_ref(app);
    let theme = appearance.theme();
    let tone = state_color(state, theme);
    let font_size = appearance.monospace_font_size() - 2.;
    // A new pattern each second makes the fill shimmer while the clock redraws it.
    let seed = now_ms() / 1000;

    let label = match state {
        SubagentState::Running => format_clock(elapsed),
        SubagentState::Succeeded => format!("✓ {}", format_clock(elapsed)),
        SubagentState::Failed => format!("✕ {}", format_clock(elapsed)),
        SubagentState::Interrupted => format!("– {}", format_clock(elapsed)),
    };
    let capsule = Container::new(
        Text::new_inline(label, appearance.monospace_font_family(), font_size)
            .with_color(blended_colors::text_main(theme, Fill::from(tone)))
            .finish(),
    )
    .with_horizontal_padding(10.)
    .with_vertical_padding(1.)
    .with_background_color(tone)
    .with_corner_radius(CornerRadius::with_all(Radius::Pixels(TRACK_RADIUS)))
    .finish();

    let texture = |weight: f32, text: String, color: ColorU| {
        Expanded::new(
            weight.max(f32::EPSILON),
            Clipped::new(
                Text::new_inline(text, appearance.monospace_font_family(), font_size)
                    .soft_wrap(false)
                    .with_color(color)
                    .finish(),
            )
            .finish(),
        )
        .finish()
    };
    let filled = Fill::from(tone).with_opacity(55).into_solid();
    let remaining = blended_colors::text_disabled(theme, panel_color(theme));

    let row = Flex::row()
        .with_cross_axis_alignment(CrossAxisAlignment::Center)
        .with_child(texture(share, dither(TEXTURE_LENGTH, seed), filled))
        .with_child(capsule)
        .with_child(texture(
            1. - share,
            sparse_dots(TEXTURE_LENGTH, seed),
            remaining,
        ))
        .finish();

    Container::new(row)
        .with_background_color(track_color(theme))
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(TRACK_RADIUS)))
        .finish()
}

/// One subagent: its number, then a capsule tinted by its state with what it is doing and
/// how long it has taken.
fn render_member_row(
    member: &GroupMember,
    index: usize,
    target: Option<(AIConversationId, String)>,
    mouse_state: MouseStateHandle,
    app: &AppContext,
) -> Box<dyn Element> {
    let appearance = Appearance::as_ref(app);
    let theme = appearance.theme();
    let surface = panel_color(theme);
    let font_size = appearance.monospace_font_size() - 1.;
    let progress = &member.progress;
    let state = member.state;
    let tone = state_color(state, theme);
    let elapsed = progress.elapsed(state);

    let gutter = ConstrainedBox::new(
        Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(
                ConstrainedBox::new(
                    warpui::elements::Icon::new(
                        Icon::AgentMode.into(),
                        blended_colors::text_disabled(theme, surface),
                    )
                    .finish(),
                )
                .with_width(font_size)
                .with_height(font_size)
                .finish(),
            )
            .with_child(
                Container::new(
                    Text::new_inline(
                        (index + 1).to_string(),
                        appearance.monospace_font_family(),
                        font_size,
                    )
                    .with_color(blended_colors::text_sub(theme, surface))
                    .finish(),
                )
                .with_margin_left(5.)
                .finish(),
            )
            .finish(),
    )
    .with_width(GUTTER_WIDTH)
    .finish();

    let mut line = Flex::row()
        .with_main_axis_size(MainAxisSize::Max)
        .with_cross_axis_alignment(CrossAxisAlignment::Center)
        .with_child(
            Container::new(dot(tone, ROW_DOT_SIZE))
                .with_margin_right(8.)
                .finish(),
        )
        .with_child(
            Shrinkable::new(
                1.,
                Text::new_inline(
                    progress
                        .description
                        .clone()
                        .unwrap_or_else(|| "Subagent".to_owned()),
                    appearance.ui_font_family(),
                    appearance.monospace_font_size(),
                )
                .with_color(blended_colors::text_main(theme, surface))
                .finish(),
            )
            .finish(),
        );
    let details: Vec<&str> = [progress.kind(), progress.model()]
        .into_iter()
        .flatten()
        .collect();
    if !details.is_empty() {
        line.add_child(
            Container::new(
                Text::new_inline(
                    format!("({})", details.join(" · ")),
                    appearance.ui_font_family(),
                    font_size,
                )
                .with_color(blended_colors::text_disabled(theme, surface))
                .finish(),
            )
            .with_margin_left(6.)
            .finish(),
        );
    }

    match state {
        SubagentState::Running => {
            line.add_child(
                Expanded::new(
                    1.,
                    Container::new(
                        Clipped::new(
                            Text::new_inline(
                                dither(TEXTURE_LENGTH, now_ms() / 1000 + index as u64),
                                appearance.monospace_font_family(),
                                font_size - 1.,
                            )
                            .soft_wrap(false)
                            .with_color(Fill::from(tone).with_opacity(22).into_solid())
                            .finish(),
                        )
                        .finish(),
                    )
                    .with_horizontal_margin(10.)
                    .finish(),
                )
                .finish(),
            );
            let doing = progress
                .current_tool()
                .map(str::to_owned)
                .or_else(|| progress.steps.is_empty().then(|| "Starting".to_owned()));
            if let Some(doing) = doing {
                line.add_child(
                    Text::new_inline(doing, appearance.ui_font_family(), font_size)
                        .with_color(tone)
                        .finish(),
                );
            }
            if let (Some(elapsed), Some(usual)) = (elapsed, member.usual_duration) {
                line.add_child(
                    Container::new(
                        Text::new_inline(
                            time_left(elapsed, usual),
                            appearance.ui_font_family(),
                            font_size,
                        )
                        .with_color(blended_colors::text_disabled(theme, surface))
                        .finish(),
                    )
                    .with_margin_left(10.)
                    .finish(),
                );
            }
        }
        SubagentState::Succeeded | SubagentState::Failed | SubagentState::Interrupted => {
            line.add_child(Expanded::new(1., Empty::new().finish()).finish());
            if let Some(summary) = progress.summary.as_ref().map(summary_line)
                && !summary.is_empty()
            {
                line.add_child(
                    Text::new_inline(summary, appearance.ui_font_family(), font_size)
                        .with_color(blended_colors::text_disabled(theme, surface))
                        .finish(),
                );
            }
        }
    }
    line.add_child(
        ConstrainedBox::new(
            Align::new(
                Text::new_inline(
                    elapsed.map(format_clock).unwrap_or_default(),
                    appearance.monospace_font_family(),
                    font_size,
                )
                .with_color(blended_colors::text_sub(theme, surface))
                .finish(),
            )
            .right()
            .finish(),
        )
        .with_width(TIME_COLUMN_WIDTH)
        .finish(),
    );
    line.add_child(
        Container::new(
            ConstrainedBox::new(render_expansion_icon(false, false, appearance, app))
                .with_width(font_size + 2.)
                .with_height(font_size + 2.)
                .finish(),
        )
        .with_margin_left(6.)
        .finish(),
    );

    let line = line.finish();
    let capsule = Hoverable::new(mouse_state, move |hover| {
        let opacity = if hover.is_hovered() { 24 } else { 15 };
        Container::new(line)
            .with_horizontal_padding(10.)
            .with_vertical_padding(ROW_VERTICAL_PADDING)
            .with_background_color(Fill::from(tone).with_opacity(opacity).into_solid())
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(ROW_RADIUS)))
            .finish()
    })
    .on_click(move |ctx, _, _| {
        if let Some((conversation_id, action_id)) = &target {
            ctx.dispatch_typed_action(WorkspaceAction::ShowSubagents {
                conversation_id: *conversation_id,
                action_id: action_id.clone(),
            });
        }
    })
    .with_cursor(Cursor::PointingHand)
    .finish();

    Flex::row()
        .with_cross_axis_alignment(CrossAxisAlignment::Center)
        .with_child(gutter)
        .with_child(Expanded::new(1., capsule).finish())
        .finish()
}

/// The task the subagent was given, a timeline of its steps, and what it last said.
pub(crate) fn render_details(
    progress: &SubagentProgress,
    state: SubagentState,
    app: &AppContext,
) -> Box<dyn Element> {
    let appearance = Appearance::as_ref(app);
    let theme = appearance.theme();
    let surface = theme.background();
    let font_size = appearance.monospace_font_size() - 1.;
    let mut column = Flex::column().with_cross_axis_alignment(CrossAxisAlignment::Stretch);

    if let Some(prompt) = &progress.prompt {
        column.add_child(
            Container::new(
                Text::new(prompt.clone(), appearance.ui_font_family(), font_size)
                    .with_color(blended_colors::text_sub(theme, surface))
                    .with_selectable(true)
                    .finish(),
            )
            .with_margin_bottom(8.)
            .finish(),
        );
    }

    let span = progress.time_span(state).unwrap_or_else(|| {
        let start = progress
            .steps
            .first()
            .map(|step| step.started_at_ms)
            .unwrap_or_default();
        let end = progress
            .steps
            .iter()
            .filter_map(|step| step.finished_at_ms)
            .max()
            .unwrap_or(start);
        start..end
    });
    let span_end = span.end.max(span.start.saturating_add(1));
    for step in progress.timeline_steps(state, &span) {
        column.add_child(render_timeline_step(
            &step, state, span.start, span_end, app,
        ));
    }

    if state == SubagentState::Running && !progress.activity.is_empty() {
        column.add_child(
            Container::new(
                Text::new(
                    progress.activity.clone(),
                    appearance.ui_font_family(),
                    font_size,
                )
                .with_color(blended_colors::text_sub(theme, surface))
                .finish(),
            )
            .with_margin_top(6.)
            .finish(),
        );
    }

    Container::new(column.finish())
        .with_padding_left(TIMELINE_INDENT + ROW_HORIZONTAL_PADDING)
        .with_padding_right(ROW_HORIZONTAL_PADDING)
        .with_padding_top(8.)
        .with_padding_bottom(4.)
        .finish()
}

/// One step: its tool, what it worked on, when it ran within the subagent's run, and for how long.
fn render_timeline_step(
    step: &SubagentStep,
    state: SubagentState,
    span_start: u64,
    span_end: u64,
    app: &AppContext,
) -> Box<dyn Element> {
    let appearance = Appearance::as_ref(app);
    let theme = appearance.theme();
    let surface = theme.background();
    let font_size = appearance.monospace_font_size() - 1.;

    let is_open = matches!(step.status.as_str(), "pending" | "in_progress");
    let tone = match step.status.as_str() {
        "failed" => ansi(AnsiColorIdentifier::Red, theme),
        _ if is_open && state == SubagentState::Running => accent(theme),
        _ => blended_colors::text_disabled(theme, surface),
    };
    let finished = step
        .finished_at_ms
        .unwrap_or(if is_open && state == SubagentState::Running {
            now_ms()
        } else {
            step.started_at_ms
        });
    let span = (span_end - span_start) as f32;
    let offset = step.started_at_ms.saturating_sub(span_start) as f32 / span;
    let width = (finished.saturating_sub(step.started_at_ms) as f32 / span).max(0.02);

    let bar = Flex::row()
        .with_cross_axis_alignment(CrossAxisAlignment::Center)
        .with_child(spacer(offset))
        .with_child(
            Expanded::new(
                width.max(f32::EPSILON),
                Container::new(
                    ConstrainedBox::new(Empty::new().finish())
                        .with_height(TIMELINE_BAR_HEIGHT)
                        .finish(),
                )
                .with_background_color(tone)
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(
                    TIMELINE_BAR_HEIGHT / 2.,
                )))
                .finish(),
            )
            .finish(),
        )
        .with_child(spacer(1. - offset - width))
        .finish();

    let duration = if step.finished_at_ms.is_some() || (is_open && state == SubagentState::Running)
    {
        format_seconds(Duration::from_millis(
            finished.saturating_sub(step.started_at_ms),
        ))
    } else {
        "—".to_owned()
    };

    let row = Flex::row()
        .with_main_axis_size(MainAxisSize::Max)
        .with_cross_axis_alignment(CrossAxisAlignment::Center)
        .with_child(
            ConstrainedBox::new(
                Text::new_inline(
                    step.tool.clone(),
                    appearance.monospace_font_family(),
                    font_size,
                )
                .with_color(if is_open && state == SubagentState::Running {
                    accent(theme)
                } else {
                    blended_colors::text_sub(theme, surface)
                })
                .finish(),
            )
            .with_width(TIMELINE_TOOL_WIDTH)
            .finish(),
        )
        .with_child(
            Expanded::new(
                1.,
                Container::new(
                    Text::new_inline(
                        single_line(&step.title),
                        appearance.monospace_font_family(),
                        font_size,
                    )
                    .with_color(blended_colors::text_main(theme, surface))
                    .finish(),
                )
                .with_margin_right(12.)
                .finish(),
            )
            .finish(),
        )
        .with_child(
            ConstrainedBox::new(bar)
                .with_width(TIMELINE_BAR_WIDTH)
                .finish(),
        )
        .with_child(
            ConstrainedBox::new(
                Container::new(
                    Text::new_inline(duration, appearance.monospace_font_family(), font_size)
                        .with_color(blended_colors::text_disabled(theme, surface))
                        .finish(),
                )
                .with_margin_left(10.)
                .finish(),
            )
            .with_width(TIMELINE_DURATION_WIDTH)
            .finish(),
        )
        .finish();

    Container::new(row)
        .with_margin_bottom(TIMELINE_ROW_SPACING)
        .finish()
}

fn spacer(weight: f32) -> Box<dyn Element> {
    Expanded::new(weight.max(f32::EPSILON), Empty::new().finish()).finish()
}

fn dot(color: ColorU, size: f32) -> Box<dyn Element> {
    Container::new(
        ConstrainedBox::new(Empty::new().finish())
            .with_width(size)
            .with_height(size)
            .finish(),
    )
    .with_background_color(color)
    .with_corner_radius(CornerRadius::with_all(Radius::Pixels(size / 2.)))
    .finish()
}

/// Braille cells with most dots set, scattered to read as a dithered fill.
fn dither(length: usize, seed: u64) -> String {
    const CELLS: [char; 12] = ['⣿', '⣷', '⣯', '⣟', '⡿', '⢿', '⣻', '⣽', '⣾', '⣶', '⣧', '⣼'];
    pseudo_random(length, seed)
        .map(|value| CELLS[value as usize % CELLS.len()])
        .collect()
}

/// Mostly blank space with the odd dot, for the part of a track still to fill.
fn sparse_dots(length: usize, seed: u64) -> String {
    pseudo_random(length, seed / 4)
        .map(|value| if value % 9 == 0 { '·' } else { ' ' })
        .collect()
}

fn pseudo_random(length: usize, seed: u64) -> impl Iterator<Item = u64> {
    let mut state = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (0..length).map(move |_| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state >> 33
    })
}

fn panel_color(theme: &WarpTheme) -> ColorU {
    theme.surface_1().into_solid()
}

fn track_color(theme: &WarpTheme) -> ColorU {
    internal_colors::fg_overlay_1(theme).into_solid()
}

fn state_color(state: SubagentState, theme: &WarpTheme) -> ColorU {
    match state {
        SubagentState::Running => accent(theme),
        SubagentState::Succeeded => ansi(AnsiColorIdentifier::Green, theme),
        SubagentState::Failed => ansi(AnsiColorIdentifier::Red, theme),
        SubagentState::Interrupted => blended_colors::text_disabled(theme, theme.background()),
    }
}

fn accent(theme: &WarpTheme) -> ColorU {
    theme.accent().into_solid()
}

fn ansi(color: AnsiColorIdentifier, theme: &WarpTheme) -> ColorU {
    color.to_ansi_color(&theme.terminal_colors().normal).into()
}

fn summary_line(summary: &SubagentSummary) -> String {
    let mut parts = Vec::new();
    if let Some(count) = summary.total_tool_use_count {
        parts.push(match count as u64 {
            1 => "1 tool".to_owned(),
            count => format!("{count} tools"),
        });
    }
    if let Some(tokens) = summary.total_tokens {
        parts.push(format!("{} tok", format_count(tokens as u64)));
    }
    parts.join(" · ")
}

/// How much longer a run should take, judged by how long runs of its kind usually take.
fn time_left(elapsed: Duration, usual: Duration) -> String {
    match usual.checked_sub(elapsed) {
        Some(left) if left.as_secs() > 0 => format!("~{} left", format_seconds(left)),
        _ => format!("{} over", format_seconds(elapsed.saturating_sub(usual))),
    }
}

fn single_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_owned()
}

/// A duration as a clock: `0:07`, `3:05`, `1:02:00`.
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

/// A short duration in words: `0.8s`, `12s`, `3m 05s`.
fn format_seconds(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs_f32();
    if seconds < 10. {
        return format!("{seconds:.1}s");
    }
    let seconds = elapsed.as_secs();
    match seconds {
        0..60 => format!("{seconds}s"),
        _ => format!("{}m {:02}s", seconds / 60, seconds % 60),
    }
}

fn format_count(count: u64) -> String {
    match count {
        0..1000 => count.to_string(),
        1000..1_000_000 => format!("{:.1}k", count as f64 / 1000.),
        _ => format!("{:.1}M", count as f64 / 1_000_000.),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "subagent_card_tests.rs"]
mod tests;
