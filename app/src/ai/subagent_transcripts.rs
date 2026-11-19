//! Reads what a subagent has done and used from the record its agent keeps of it.
//!
//! Claude Code reports nothing on such a subagent while it runs, or when it finishes, but it
//! writes the subagent's transcript to a file it names when the subagent is launched. Every
//! model request there carries the request's model and tokens, and a metadata file beside it
//! says when the subagent has finished. Reading those gives the subagent's cost, context and
//! end as they happen.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde_json::Value;

/// What a subagent has used so far, as its transcript records it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct TranscriptUsage {
    /// The model of its latest request.
    pub(crate) model: Option<String>,
    /// The reasoning effort of its latest reply, such as `medium`.
    pub(crate) effort: Option<String>,
    /// What its requests cost at list prices.
    pub(crate) cost: f64,
    /// The tokens in its context at its latest request.
    pub(crate) context_tokens: u64,
    /// Whether the agent has marked it finished.
    pub(crate) is_finished: bool,
    /// The latest run's boundaries, when the agent records explicit lifecycle events.
    pub(crate) started_at_ms: Option<u64>,
    pub(crate) finished_at_ms: Option<u64>,
    /// When its transcript was last written to, in milliseconds since the epoch.
    pub(crate) last_activity_ms: Option<u64>,
    /// The size of its model's context window, when the record says.
    pub(crate) context_window: Option<u64>,
    /// The tools it has used, when its steps are not reported as they happen.
    pub(crate) steps: Vec<TranscriptStep>,
    /// The tokens of its latest request — input, cached input, cache writes, output — as
    /// Codex reports them per request.
    pub(crate) last_request: Option<[f64; 4]>,
    /// Everything it has written in output across the run.
    pub(crate) total_output_tokens: f64,
    /// Everything it has read from cache across the run.
    pub(crate) cached_input_tokens: f64,
}

/// One tool a subagent used, as its record has it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TranscriptStep {
    pub(crate) tool: String,
    pub(crate) title: String,
    pub(crate) started_at_ms: u64,
    pub(crate) finished_at_ms: Option<u64>,
}

/// Transcripts already read, with the size each had, so one is only read again once it grew.
static CACHE: LazyLock<Mutex<HashMap<PathBuf, (u64, bool, TranscriptUsage)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// What the subagent whose transcript is at `path` has used so far.
pub(crate) fn read(path: &str) -> Option<TranscriptUsage> {
    let path = PathBuf::from(path);
    let length = std::fs::metadata(&path).ok()?.len();
    let is_finished = is_marked_finished(&path);
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((cached_length, cached_finished, usage)) = cache.get(&path)
        && *cached_length == length
        && *cached_finished == is_finished
    {
        return Some(usage.clone());
    }
    let mut usage = parse(&std::fs::read_to_string(&path).ok()?);
    usage.is_finished = is_finished;
    cache.insert(path, (length, is_finished, usage.clone()));
    Some(usage)
}

/// Whether the metadata beside the transcript at `path` says the subagent finished. The
/// transcript is reached through a link to `agent-<id>.jsonl`; its metadata is
/// `agent-<id>.meta.json` beside the file linked to.
fn is_marked_finished(path: &Path) -> bool {
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let meta = target.with_extension("meta.json");
    std::fs::read_to_string(meta)
        .ok()
        .and_then(|contents| serde_json::from_str::<Value>(&contents).ok())
        .and_then(|meta| meta.get("finished").and_then(Value::as_bool))
        .unwrap_or(false)
}

/// Totals the requests in a transcript. A request is written once per part of its reply,
/// each with the same usage, so each is counted once, by its message id.
fn parse(transcript: &str) -> TranscriptUsage {
    let mut requests: Vec<(String, String, [f64; 4])> = Vec::new();
    let mut last_activity_ms = None;
    let mut effort = None;
    for line in transcript.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(level) = entry.get("effort").and_then(Value::as_str) {
            effort = Some(level.to_owned());
        }
        if let Some(at) = entry
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        {
            last_activity_ms = Some(at.timestamp_millis().max(0) as u64);
        }
        let Some(message) = entry.get("message") else {
            continue;
        };
        let Some(usage) = message.get("usage") else {
            continue;
        };
        let count = |key: &str| usage.get(key).and_then(Value::as_f64).unwrap_or(0.);
        let tokens = [
            count("input_tokens"),
            count("output_tokens"),
            count("cache_read_input_tokens"),
            count("cache_creation_input_tokens"),
        ];
        let id = message
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let model = message
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        match requests
            .iter_mut()
            .find(|(known, _, _)| !id.is_empty() && *known == id)
        {
            Some(request) => request.2 = tokens,
            None => requests.push((id, model, tokens)),
        }
    }

    let cost = requests
        .iter()
        .map(|(_, model, tokens)| request_cost(model, tokens))
        .sum();
    let latest = requests.last();
    TranscriptUsage {
        model: latest
            .map(|(_, model, _)| model.clone())
            .filter(|model| !model.is_empty()),
        effort,
        cost,
        context_tokens: latest
            .map(|(_, _, [input, _, read, write])| (input + read + write) as u64)
            .unwrap_or(0),
        is_finished: false,
        last_activity_ms,
        ..Default::default()
    }
}

/// Codex session files found, by thread, so the sessions directory is searched only once.
static CODEX_FILES: LazyLock<Mutex<HashMap<String, PathBuf>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// What the Codex subagent running in `thread` has done and used so far.
///
/// Codex records every thread, a subagent's included, in a session file named after it under
/// `~/.codex/sessions/<year>/<month>/<day>/`. Unlike Claude Code's, its subagents' tool calls
/// are not reported as they happen, so the file is also where its steps come from. Codex is
/// not priced: its models' prices are not known here, so it has no cost.
pub(crate) fn read_codex(thread: &str) -> Option<TranscriptUsage> {
    let path = codex_file(thread)?;
    let length = std::fs::metadata(&path).ok()?.len();
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((cached_length, _, usage)) = cache.get(&path)
        && *cached_length == length
    {
        return Some(usage.clone());
    }
    let usage = parse_codex(&std::fs::read_to_string(&path).ok()?);
    cache.insert(path, (length, usage.is_finished, usage.clone()));
    Some(usage)
}

fn codex_file(thread: &str) -> Option<PathBuf> {
    let mut known = CODEX_FILES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(path) = known.get(thread) {
        return Some(path.clone());
    }
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".codex")))?;
    let suffix = format!("-{thread}.jsonl");
    // A subagent's file is under the day it started, so the latest days are searched first.
    let newest_first = |dir: &Path| -> Vec<PathBuf> {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        entries.sort();
        entries.reverse();
        entries
    };
    let days = newest_first(&home.join("sessions"))
        .into_iter()
        .flat_map(|year| newest_first(&year))
        .flat_map(|month| newest_first(&month))
        .take(3);
    for day in days {
        if let Some(path) = newest_first(&day).into_iter().find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(&suffix))
        }) {
            known.insert(thread.to_owned(), path.clone());
            return Some(path);
        }
    }
    None
}

fn parse_codex(record: &str) -> TranscriptUsage {
    let mut usage = TranscriptUsage::default();
    // The call id of each step, in step order, to find the step a call's output ends.
    let mut call_ids: Vec<Option<String>> = Vec::new();
    for line in record.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let at = entry
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.timestamp_millis().max(0) as u64);
        if at.is_some() {
            usage.last_activity_ms = at;
        }
        let Some(payload) = entry.get("payload") else {
            continue;
        };
        let text = |key: &str| payload.get(key).and_then(Value::as_str).map(str::to_owned);
        match (
            entry.get("type").and_then(Value::as_str),
            payload.get("type").and_then(Value::as_str),
        ) {
            (Some("turn_context"), _) => {
                usage.model = text("model").or(usage.model.take());
                usage.effort = text("effort").or(usage.effort.take());
            }
            (_, Some("token_count")) => {
                let info = payload.get("info");
                let count = |key: &str| {
                    info.and_then(|info| info.get("last_token_usage"))
                        .and_then(|last| last.get(key))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.)
                };
                let last = [
                    count("input_tokens"),
                    count("cached_input_tokens"),
                    count("cache_write_input_tokens"),
                    count("output_tokens"),
                ];
                usage.last_request = Some(last);
                usage.total_output_tokens += last[3];
                usage.cached_input_tokens += last[1];
                usage.context_tokens = last[0] as u64;
                if let Some(window) = info
                    .and_then(|info| info.get("model_context_window"))
                    .and_then(Value::as_u64)
                {
                    usage.context_window = Some(window);
                }
            }
            // Codex records every turn a reused subagent is given in the same file; only the
            // latest is the run being shown, so a new turn starts the tally over.
            (_, Some("task_started")) => {
                usage.is_finished = false;
                usage.started_at_ms = at;
                usage.finished_at_ms = None;
                usage.steps.clear();
                call_ids.clear();
                usage.total_output_tokens = 0.;
                usage.cached_input_tokens = 0.;
                usage.last_request = None;
            }
            (_, Some("task_complete")) => {
                usage.is_finished = true;
                usage.finished_at_ms = at;
            }
            (_, Some("custom_tool_call" | "function_call")) => {
                let input = text("input")
                    .or_else(|| text("arguments"))
                    .unwrap_or_default();
                usage.steps.push(TranscriptStep {
                    tool: text("name").unwrap_or_else(|| "tool".to_owned()),
                    title: command_of(&input),
                    started_at_ms: at.unwrap_or_default(),
                    finished_at_ms: None,
                });
                call_ids.push(text("call_id"));
            }
            (_, Some("custom_tool_call_output" | "function_call_output")) => {
                let call_id = text("call_id");
                let index = call_ids
                    .iter()
                    .position(|id| id.is_some() && *id == call_id);
                if let Some(step) = index.and_then(|index| usage.steps.get_mut(index)) {
                    step.finished_at_ms = at;
                }
            }
            _ => {}
        }
    }
    usage
}

/// What a tool call ran: its `cmd` when it names one, otherwise the start of its input.
fn command_of(input: &str) -> String {
    for marker in ["\"cmd\":\"", "cmd:\""] {
        if let Some(start) = input.find(marker) {
            let rest = &input[start + marker.len()..];
            let mut command = String::new();
            let mut chars = rest.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => command.extend(chars.next()),
                    '"' => return command,
                    c => command.push(c),
                }
            }
        }
    }
    input
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(120)
        .collect()
}

fn request_cost(model: &str, [input, output, read, write]: &[f64; 4]) -> f64 {
    let [input_price, output_price, read_price, write_price] =
        crate::ai::blocklist::inline_action::subagent_card::price_per_million(model);
    (input * input_price + output * output_price + read * read_price + write * write_price) / 1e6
}

#[cfg(test)]
#[path = "subagent_transcripts_tests.rs"]
mod tests;
