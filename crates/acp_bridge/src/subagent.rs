//! Follows the subagents an agent delegates to.
//!
//! Claude Code runs a subagent as one tool call of its own, `Agent`, and
//! streams everything the subagent does — its tool calls and its prose — as
//! ordinary session updates tagged with `_meta.claudeCode.parentToolUseId`,
//! the id of that call. Rendered as they arrive, a subagent's work would be
//! interleaved with its parent's, and several running at once with each
//! other, with nothing to say which call belongs to whom.
//!
//! Instead, each subagent's work is folded into the arguments of the call that
//! started it, under [`PROGRESS_KEY`], and the UI draws that call as a card
//! showing the subagent's progress. Keeping the progress in the call's
//! arguments means it is saved and restored with the conversation like any
//! other part of it.

use std::collections::HashMap;

use agent_client_protocol::schema::v1::{Meta, ToolCall, ToolCallStatus, ToolCallUpdate};
use serde_json::{Map, Value, json};

/// The argument a subagent call's progress is kept under.
pub const PROGRESS_KEY: &str = "anvil_subagent";

/// How much of a subagent's latest sentence is kept to show what it is doing.
const ACTIVITY_LIMIT: usize = 240;

/// How many characters of new prose are worth redrawing the card for. Prose
/// arrives a few characters at a time, and redrawing on each would be wasted.
const ACTIVITY_REDRAW_STEP: usize = 48;

/// The subagents seen in one session, by the tool call that started each.
#[derive(Default)]
pub(crate) struct Subagents {
    progress: HashMap<String, Progress>,
    /// Codex subagents by the thread each runs in, mapped to the call shown for them.
    codex_threads: HashMap<String, String>,
    /// Tool calls made inside a subagent, mapped to the subagent shown for
    /// them. A subagent started by another subagent is shown as a step of the
    /// outermost one, so its own calls map there too.
    owners: HashMap<String, String>,
}

#[derive(Default)]
struct Progress {
    input: Map<String, Value>,
    started_at_ms: u64,
    steps: Vec<Step>,
    /// The subagent's prose since its last tool call.
    activity: String,
    /// How long `activity` was when the card was last redrawn.
    drawn_activity_len: usize,
    /// What the agent reported about the subagent once it finished.
    summary: Option<Value>,
    /// When the subagent was seen to finish, for one that ran in the background and so was
    /// never reported on.
    finished_at_ms: Option<u64>,
    /// Whether the subagent has written anything since its last tool call: its last words
    /// before it hands back.
    wrote_since_last_step: bool,
    /// Where Claude Code writes the transcript of a subagent run in the background, with the
    /// tokens of every request it makes.
    transcript: Option<String>,
    /// The model the agent said the subagent runs on.
    launched_model: Option<String>,
    /// The thread Codex runs the subagent in, which names the file it records it in.
    codex_thread: Option<String>,
}

struct Step {
    id: String,
    tool: String,
    title: String,
    status: &'static str,
    started_at_ms: u64,
    finished_at_ms: Option<u64>,
}

impl Subagents {
    /// Whether `call` starts a subagent.
    pub(crate) fn is_subagent_call(call: &ToolCall) -> bool {
        claude_meta(call.meta.as_ref())
            .and_then(|meta| meta.get("subagent"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || call.name.as_deref() == Some("Agent")
    }

    /// The subagent shown for output tagged with `meta`, if it was made inside one.
    pub(crate) fn owner_of_meta(&self, meta: Option<&Meta>) -> Option<String> {
        let parent = claude_meta(meta)?.get("parentToolUseId")?.as_str()?;
        self.owner_of(parent)
    }

    /// The subagent shown for the tool call `id`: the call itself if it started
    /// one, or the subagent it was made inside.
    pub(crate) fn owner_of(&self, id: &str) -> Option<String> {
        if self.progress.contains_key(id) {
            return Some(id.to_owned());
        }
        self.owners.get(id).cloned()
    }

    /// Whether `id` started a subagent shown as a card of its own.
    pub(crate) fn is_shown(&self, id: &str) -> bool {
        self.progress.contains_key(id)
    }

    /// What a Codex event about one of its subagents says: the thread it runs in, its name,
    /// and what happened — `started`, `completed` and so on.
    pub(crate) fn codex_activity(call: &ToolCall) -> Option<(String, String, String)> {
        let subagent = call.meta.as_ref()?.get("codex")?.get("subagent")?;
        let field = |key: &str| subagent.get(key).and_then(Value::as_str).map(str::to_owned);
        let name = field("path")?
            .rsplit('/')
            .find(|part| !part.is_empty())?
            .to_owned();
        Some((field("threadId")?, name, field("activity")?))
    }

    /// Whether `call` is Codex waiting on its subagents, which their own rows already show.
    pub(crate) fn is_codex_wait(call: &ToolCall) -> bool {
        call.meta
            .as_ref()
            .and_then(|meta| meta.get("codex"))
            .and_then(|codex| codex.get("collaboration"))
            .and_then(|collaboration| collaboration.get("tool"))
            .and_then(Value::as_str)
            == Some("wait")
    }

    /// Starts following a Codex subagent, which Codex announces with a call of its own.
    pub(crate) fn start_codex(&mut self, call: &ToolCall, thread: &str, name: &str) {
        let mut progress = Progress {
            started_at_ms: now_ms(),
            codex_thread: Some(thread.to_owned()),
            ..Default::default()
        };
        progress.input.insert("description".to_owned(), json!(name));
        progress.input.insert("subagent_type".to_owned(), json!("Codex"));
        let id = call.tool_call_id.to_string();
        self.codex_threads.insert(thread.to_owned(), id.clone());
        self.progress.insert(id, progress);
    }

    /// Marks the Codex subagent in `thread` finished, returning the call shown for it.
    ///
    /// One already finished is left as it is: Codex announces a subagent's end once, and a
    /// second announcement would be a correction, not a later end.
    pub(crate) fn finish_codex(&mut self, thread: &str) -> Option<String> {
        let id = self.codex_threads.get(thread)?.clone();
        let progress = self.progress.get_mut(&id)?;
        if progress.finished_at_ms.is_none() {
            progress.finished_at_ms = Some(now_ms());
            progress.wrote_since_last_step = false;
        }
        Some(id)
    }

    /// Marks the Codex subagent in `thread` at work again, as Codex does when it hands it
    /// another instruction, returning the call shown for it.
    pub(crate) fn resume_codex(&mut self, thread: &str) -> Option<String> {
        let id = self.codex_threads.get(thread)?.clone();
        let progress = self.progress.get_mut(&id)?;
        progress.finished_at_ms = None;
        progress.wrote_since_last_step = false;
        Some(id)
    }

    /// The call shown for the Codex subagent in `thread`, if it has a row.
    pub(crate) fn codex_row(&self, thread: &str) -> Option<String> {
        self.codex_threads.get(thread).cloned()
    }

    /// Starts following the subagent `call` begins.
    pub(crate) fn start(&mut self, call: &ToolCall) {
        let mut progress = Progress {
            started_at_ms: now_ms(),
            ..Default::default()
        };
        merge_input(&mut progress.input, call.raw_input.as_ref());
        self.progress.insert(call.tool_call_id.to_string(), progress);
    }

    /// Records a tool call the subagent `owner` made.
    pub(crate) fn record_call(&mut self, owner: &str, call: &ToolCall) {
        let id = call.tool_call_id.to_string();
        self.owners.insert(id.clone(), owner.to_owned());
        let Some(progress) = self.progress.get_mut(owner) else {
            return;
        };
        // What the subagent said led up to this call; the call is now what it is doing.
        progress.activity.clear();
        progress.drawn_activity_len = 0;
        progress.wrote_since_last_step = false;
        progress.steps.push(Step {
            id,
            tool: call.name.clone().unwrap_or_else(|| call.title.clone()),
            title: call.title.clone(),
            status: status_name(call.status),
            started_at_ms: now_ms(),
            finished_at_ms: None,
        });
    }

    /// Records news about a tool call the subagent `owner` made. Returns
    /// whether it changed what the card shows.
    pub(crate) fn record_update(&mut self, owner: &str, update: &ToolCallUpdate) -> bool {
        let Some(progress) = self.progress.get_mut(owner) else {
            return false;
        };
        let id = update.tool_call_id.to_string();
        let Some(step) = progress.steps.iter_mut().find(|step| step.id == id) else {
            return false;
        };
        let mut changed = false;
        if let Some(title) = update.fields.title.as_ref().filter(|title| **title != step.title) {
            step.title = title.clone();
            changed = true;
        }
        if let Some(status) = update.fields.status.map(status_name)
            && status != step.status
        {
            step.status = status;
            if matches!(status, "completed" | "failed") {
                step.finished_at_ms = Some(now_ms());
            }
            changed = true;
        }
        changed
    }

    /// Records prose the subagent `owner` wrote. Returns whether enough has
    /// arrived to be worth redrawing for.
    pub(crate) fn record_text(&mut self, owner: &str, text: &str) -> bool {
        let Some(progress) = self.progress.get_mut(owner) else {
            return false;
        };
        progress.activity.push_str(text);
        if !text.trim().is_empty() {
            progress.wrote_since_last_step = true;
        }
        let grown = progress.activity.len() - progress.drawn_activity_len;
        if text.contains('\n') || grown >= ACTIVITY_REDRAW_STEP {
            progress.drawn_activity_len = progress.activity.len();
            return true;
        }
        false
    }

    /// Records news about the call that started the subagent `id`.
    pub(crate) fn record_own_update(&mut self, id: &str, update: &ToolCallUpdate) {
        let Some(progress) = self.progress.get_mut(id) else {
            return;
        };
        merge_input(&mut progress.input, update.fields.raw_input.as_ref());
        if let Some(response) = claude_meta(update.meta.as_ref())
            .and_then(|meta| meta.get("toolResponse"))
            .and_then(Value::as_object)
        {
            if response.contains_key("totalDurationMs") {
                progress.summary = Some(summary_of(response));
            }
            let text = |key: &str| response.get(key).and_then(Value::as_str).map(str::to_owned);
            if let Some(model) = text("resolvedModel") {
                progress.launched_model = Some(model);
            }
            if let Some(transcript) = text("outputFile") {
                progress.transcript = Some(transcript);
            }
        }
        if matches!(
            update.fields.status,
            Some(ToolCallStatus::Completed | ToolCallStatus::Failed)
        ) {
            // Whatever the subagent was doing has finished with it.
            let now = now_ms();
            for step in &mut progress.steps {
                if matches!(step.status, "pending" | "in_progress") {
                    step.status = "completed";
                    step.finished_at_ms = Some(now);
                }
            }
        }
    }

    /// Marks finished the background subagents that have had their last word, returning them.
    ///
    /// Claude Code reports nothing on a subagent run in the background when it finishes; it
    /// wakes the agent that started it with a notification instead. A subagent that wrote
    /// after its last tool call and has no tool call still open is the one that just handed
    /// back.
    pub(crate) fn finish_handed_back(&mut self) -> Vec<String> {
        let now = now_ms();
        let mut finished = Vec::new();
        for (id, progress) in &mut self.progress {
            let has_open_step = progress
                .steps
                .iter()
                .any(|step| matches!(step.status, "pending" | "in_progress"));
            if progress.summary.is_none()
                && progress.finished_at_ms.is_none()
                && progress.wrote_since_last_step
                && !has_open_step
            {
                progress.finished_at_ms = Some(now);
                finished.push(id.clone());
            }
        }
        finished
    }

    /// The arguments to show for the call that started the subagent `id`: its
    /// own input, with the subagent's progress alongside.
    pub(crate) fn arguments(&self, id: &str) -> Option<Value> {
        let progress = self.progress.get(id)?;
        let mut args = progress.input.clone();
        let steps: Vec<Value> = progress
            .steps
            .iter()
            .map(|step| {
                json!({
                    "tool": step.tool,
                    "title": step.title,
                    "status": step.status,
                    "started_at_ms": step.started_at_ms,
                    "finished_at_ms": step.finished_at_ms,
                })
            })
            .collect();
        let mut state = json!({
            "started_at_ms": progress.started_at_ms,
            "steps": steps,
            "activity": latest_sentence(&progress.activity),
        });
        if let Some(summary) = &progress.summary {
            state["summary"] = summary.clone();
        }
        if let Some(finished_at_ms) = progress.finished_at_ms {
            state["finished_at_ms"] = json!(finished_at_ms);
        }
        if let Some(transcript) = &progress.transcript {
            state["transcript"] = json!(transcript);
        }
        if let Some(model) = &progress.launched_model {
            state["launched_model"] = json!(model);
        }
        if let Some(thread) = &progress.codex_thread {
            state["codex_thread"] = json!(thread);
        }
        args.insert(PROGRESS_KEY.to_owned(), state);
        Some(Value::Object(args))
    }
}

/// Claude Code's own part of an update's `_meta`.
fn claude_meta(meta: Option<&Meta>) -> Option<&Map<String, Value>> {
    meta?.get("claudeCode")?.as_object()
}

/// Folds an update's input into what is known of the call's input. Inputs
/// arrive piecemeal while the model writes them, each a fuller copy.
fn merge_input(input: &mut Map<String, Value>, update: Option<&Value>) {
    if let Some(Value::Object(fields)) = update {
        for (key, value) in fields {
            input.insert(key.clone(), value.clone());
        }
    }
}

/// The figures worth showing from the agent's report on a finished subagent.
fn summary_of(response: &Map<String, Value>) -> Value {
    let mut summary = Map::new();
    for key in [
        "agentType",
        "resolvedModel",
        "totalDurationMs",
        "totalTokens",
        "totalToolUseCount",
        "toolStats",
        "usage",
    ] {
        if let Some(value) = response.get(key) {
            summary.insert(key.to_owned(), value.clone());
        }
    }
    Value::Object(summary)
}

fn status_name(status: ToolCallStatus) -> &'static str {
    match status {
        ToolCallStatus::Pending => "pending",
        ToolCallStatus::InProgress => "in_progress",
        ToolCallStatus::Completed => "completed",
        ToolCallStatus::Failed => "failed",
        _ => "pending",
    }
}

/// The last line of `text` with something on it, shortened to fit a card.
fn latest_sentence(text: &str) -> String {
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    if line.chars().count() <= ACTIVITY_LIMIT {
        return line.to_owned();
    }
    let kept: String = line.chars().take(ACTIVITY_LIMIT).collect();
    format!("{kept}…")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}
