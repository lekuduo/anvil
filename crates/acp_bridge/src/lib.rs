//! Translates Agent Client Protocol session updates into Warp conversation actions.
//!
//! Warp renders a conversation by applying [`ClientAction`]s to a task tree.
//! Its own agent produces those actions server-side; an ACP agent produces
//! [`SessionUpdate`] notifications instead. This crate is the adapter between
//! the two, so any harness that speaks ACP — Claude Code, Codex, opencode —
//! drives the same native UI as Warp's own agent.
//!
//! The translation is pure: updates in, actions out, no I/O. That keeps the
//! protocol mapping testable on its own, without a running terminal or a live
//! agent.
//!
//! # Why this needs state
//!
//! The two protocols disagree about how streaming works. ACP streams content
//! as chunks tagged with a message id, leaving the client to accumulate them.
//! Warp expects a message to be created once with [`AddMessagesToTask`], then
//! extended with [`AppendToMessageContent`]. A [`Translator`] remembers which
//! ACP messages it has already opened so it can pick the right action.

use std::collections::{HashMap, HashSet, VecDeque};

use agent_client_protocol::schema::v1::{
    ContentBlock, PermissionOptionKind, Plan, PlanEntryStatus, RequestPermissionOutcome,
    RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome, SessionUpdate,
    ToolCall, ToolCallStatus, ToolCallUpdate,
};
use warp_multi_agent_api::call_mcp_tool_result::success;
use warp_multi_agent_api::client_action::{
    AddMessagesToTask, AppendToMessageContent, CreateTask, UpdateTaskMessage,
};
use warp_multi_agent_api::message::tool_call::CallMcpTool;
use warp_multi_agent_api::message::{
    AgentOutput, AgentReasoning, Message as MessageKind, ToolCall as WarpToolCall,
    ToolCallResult as WarpToolCallResult, UserQuery, tool_call, tool_call_result,
};
use warp_multi_agent_api::{
    AskUserQuestion, CallMcpToolResult, ClientAction, Message, Task, ask_user_question,
    call_mcp_tool_result, client_action,
};

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;

pub mod session;
#[cfg(not(target_family = "wasm"))]
pub mod terminal;
pub mod tool;

mod describe;
mod subagent;
pub use describe::describe_action;
pub use subagent::PROGRESS_KEY as SUBAGENT_PROGRESS_KEY;
use subagent::Subagents;

/// Identifies the current value in persisted ACP setting choices.
pub const CURRENT_SETTING_CHOICE_SUFFIX: &str = " (current)";

/// Rewrites which task an action applies to.
///
/// A conversation can renumber its tasks after a session has started — a copy
/// does it as it is restored into a pane — and an action naming the old one is
/// rejected. Retargeting at the moment of applying keeps output going where
/// the conversation currently expects it.
pub fn retarget_action(action: &mut ClientAction, task_id: &TaskId) {
    let Some(inner) = action.action.as_mut() else {
        return;
    };
    match inner {
        client_action::Action::CreateTask(create) => {
            if let Some(task) = create.task.as_mut() {
                task.id = task_id.0.clone();
            }
        }
        client_action::Action::AddMessagesToTask(add) => {
            add.task_id = task_id.0.clone();
            for message in &mut add.messages {
                message.task_id = task_id.0.clone();
            }
        }
        client_action::Action::AppendToMessageContent(append) => {
            append.task_id = task_id.0.clone();
            if let Some(message) = append.message.as_mut() {
                message.task_id = task_id.0.clone();
            }
        }
        client_action::Action::UpdateTaskMessage(update) => {
            update.task_id = task_id.0.clone();
            if let Some(message) = update.message.as_mut() {
                message.task_id = task_id.0.clone();
            }
        }
        _ => {}
    }
}

/// Marks the messages an action adds as belonging to the turn `request_id`.
///
/// Warp groups a conversation's stored messages into exchanges by request id
/// when it restores them, so each turn's messages need one of their own; left
/// unset, every turn after the first folds into one exchange on the next
/// launch. Messages that already carry an id keep it.
pub fn stamp_request_id(action: &mut ClientAction, request_id: &str) {
    let Some(inner) = action.action.as_mut() else {
        return;
    };
    let messages: Vec<&mut Message> = match inner {
        client_action::Action::AddMessagesToTask(add) => add.messages.iter_mut().collect(),
        client_action::Action::UpdateTaskMessage(update) => update.message.iter_mut().collect(),
        _ => Vec::new(),
    };
    for message in messages {
        if message.request_id.is_empty() {
            message.request_id = request_id.to_owned();
        }
    }
}

/// Marks the messages an action adds with the time they arrived.
///
/// A restored conversation dates each exchange from its messages' times, and
/// one with none is dated to the start of the Unix epoch, so every agent
/// conversation reopened would read as decades old. Messages that already
/// carry a time keep it.
pub fn stamp_time(action: &mut ClientAction, now: std::time::SystemTime) {
    let Some(inner) = action.action.as_mut() else {
        return;
    };
    let messages: Vec<&mut Message> = match inner {
        client_action::Action::AddMessagesToTask(add) => add.messages.iter_mut().collect(),
        client_action::Action::UpdateTaskMessage(update) => update.message.iter_mut().collect(),
        _ => Vec::new(),
    };
    for message in messages {
        if message.timestamp.is_none() {
            message.timestamp = Some(now.into());
        }
    }
}

/// The id a permission request's dialog is shown and answered under.
///
/// It is derived from the tool call the request is about but is not that
/// call's id: the call is already in the conversation under its own id, and a
/// dialog sharing it is found in place of the call — Warp then offers to run
/// the agent's tool itself, and the question can never be answered.
pub fn permission_question_id(request: &RequestPermissionRequest) -> String {
    format!("permission-{}", request.tool_call.tool_call_id)
}

/// Builds the action that makes a conversation's task ready for output.
///
/// A conversation starts with an optimistically created root task, which Warp
/// upgrades when its server confirms the task exists. Messages cannot be added
/// until that happens. An ACP agent has no server behind it, so the session
/// confirms the task itself — the agent is the authority on its own output.
pub fn create_task(task_id: &TaskId, description: &str) -> ClientAction {
    ClientAction {
        action: Some(client_action::Action::CreateTask(CreateTask {
            task: Some(Task {
                id: task_id.0.clone(),
                description: description.to_owned(),
                ..Default::default()
            }),
        })),
    }
}

/// Builds the record of a question the user asked.
///
/// The exchange a turn opens already shows the question, but an exchange's
/// input is not written to disk — only a task's messages are, and a
/// conversation whose root task holds no question is dropped on the next
/// launch as having no initial query. Recording it here is what lets the
/// conversation be found again. On restore Warp reads this back as the
/// exchange's input rather than as output, so it is the same question in the
/// same place rather than a second copy.
pub fn user_query(task_id: &TaskId, text: &str) -> Vec<ClientAction> {
    if text.is_empty() {
        return Vec::new();
    }

    let message = Message {
        id: uuid::Uuid::new_v4().to_string(),
        task_id: task_id.0.clone(),
        message: Some(MessageKind::UserQuery(UserQuery {
            query: text.to_owned(),
            ..Default::default()
        })),
        ..Default::default()
    };

    vec![ClientAction {
        action: Some(client_action::Action::AddMessagesToTask(
            AddMessagesToTask {
                task_id: task_id.0.clone(),
                messages: vec![message],
            },
        )),
    }]
}

/// Builds a choice card for one of the agent's own settings.
///
/// A model picker in an agent's conversation offers that agent's models, as
/// the agent described them, rather than a list belonging to anything else.
/// The current value is marked as such rather than as a recommendation:
/// nothing is being recommended, only chosen between.
pub fn setting_question(
    task_id: &TaskId,
    question_id: &str,
    setting: &session::AgentSetting,
) -> Vec<ClientAction> {
    let options = setting_choice_labels(setting)
        .into_iter()
        .map(|label| ask_user_question::Option { label })
        .collect();

    let message = Message {
        id: uuid::Uuid::new_v4().to_string(),
        task_id: task_id.0.clone(),
        message: Some(MessageKind::ToolCall(WarpToolCall {
            tool_call_id: question_id.to_owned(),
            tool: Some(tool_call::Tool::AskUserQuestion(AskUserQuestion {
                questions: vec![ask_user_question::Question {
                    question_id: question_id.to_owned(),
                    question: setting.name.clone(),
                    question_type: Some(ask_user_question::question::QuestionType::MultipleChoice(
                        ask_user_question::MultipleChoice {
                            options,
                            // -1 is "no recommendation" to the card.
                            recommended_option_index: -1,
                            is_multiselect: false,
                            supports_other: false,
                        },
                    )),
                }],
            })),
        })),
        ..Default::default()
    };

    vec![ClientAction {
        action: Some(client_action::Action::AddMessagesToTask(
            AddMessagesToTask {
                task_id: task_id.0.clone(),
                messages: vec![message],
            },
        )),
    }]
}

/// Builds a message that tells the user something about the session itself.
///
/// An agent says nothing until it is asked something, so a conversation opened
/// for one would otherwise be blank — indistinguishable from nothing having
/// happened. This renders as agent output because it belongs to the agent's
/// side of the conversation, even though the agent did not write it.
pub fn status_message(task_id: &TaskId, text: &str) -> Vec<ClientAction> {
    let message = Message {
        id: uuid::Uuid::new_v4().to_string(),
        task_id: task_id.0.clone(),
        message: Some(MessageKind::AgentOutput(AgentOutput {
            text: text.to_owned(),
        })),
        ..Default::default()
    };

    vec![ClientAction {
        action: Some(client_action::Action::AddMessagesToTask(
            AddMessagesToTask {
                task_id: task_id.0.clone(),
                messages: vec![message],
            },
        )),
    }]
}

/// Identifies the Warp task that translated messages are appended to.
///
/// ACP has no notion of tasks — a session is a flat sequence of updates — so
/// the caller decides which task a session's output belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskId(pub String);

/// Tracks the streaming state of one ACP session.
///
/// A translator belongs to a single session and a single task. Reuse across
/// sessions would conflate message ids that are only unique within a session.
pub struct Translator {
    task_id: TaskId,
    /// Warp message ids for ACP content already opened, keyed by the stream it
    /// belongs to. ACP v1 chunks carry no message id of their own, so
    /// consecutive chunks of the same kind accumulate into one Warp message
    /// until something else interrupts them.
    open_messages: HashMap<Stream, String>,
    /// Warp message ids for tool calls that have been announced, keyed by ACP
    /// tool call id. A result update names only the call it belongs to, so the
    /// translator has to remember which calls it has already rendered.
    tool_messages: HashMap<String, String>,
    tool_calls: HashMap<String, ToolCall>,
    terminal_history: VecDeque<(String, String, ToolCall)>,
    /// ACP option ids for permission dialogs awaiting an answer, in the order
    /// they were presented. Warp reports a choice by position, so the ids have
    /// to be kept to turn that position back into something ACP understands.
    permission_options: HashMap<String, Vec<String>>,
    subagents: Subagents,
    /// The message showing the agent's plan as a todo list, once there is one.
    todo_message_id: Option<String>,
    /// Plan entries already shown as done, by todo id.
    completed_todos: HashSet<String>,
    /// The entries last shown as still to do, by todo id.
    pending_todos: HashSet<String>,
    /// Generates Warp message ids. Held as a field so tests can make the
    /// output deterministic.
    next_id: Box<dyn FnMut() -> String + Send>,
}

/// The kinds of content that accumulate into their own message.
///
/// Agent prose and agent reasoning stream concurrently in some harnesses, and
/// each belongs in its own UI block, so they cannot share an open message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Stream {
    AgentMessage,
    AgentThought,
}

impl Translator {
    /// Creates a translator that appends to `task_id`, generating message ids
    /// with UUIDs.
    pub fn new(task_id: TaskId) -> Self {
        Self::with_id_generator(task_id, Box::new(|| uuid::Uuid::new_v4().to_string()))
    }

    /// Creates a translator with a caller-supplied id generator.
    ///
    /// Tests use this to assert on exact output; production uses [`new`].
    ///
    /// [`new`]: Self::new
    pub fn with_id_generator(task_id: TaskId, next_id: Box<dyn FnMut() -> String + Send>) -> Self {
        Self {
            task_id,
            open_messages: HashMap::new(),
            tool_messages: HashMap::new(),
            tool_calls: HashMap::new(),
            terminal_history: VecDeque::new(),
            permission_options: HashMap::new(),
            subagents: Subagents::default(),
            todo_message_id: None,
            completed_todos: HashSet::new(),
            pending_todos: HashSet::new(),
            next_id,
        }
    }

    /// Translates one session update into the actions that render it.
    ///
    /// Returns an empty vector for updates Anvil does not render yet, rather
    /// than failing: an agent is free to send surfaces this build has no UI
    /// for, and dropping them is preferable to breaking the session.
    pub fn translate(&mut self, update: &SessionUpdate) -> Vec<ClientAction> {
        match update {
            SessionUpdate::AgentMessageChunk(chunk) => {
                match self.subagents.owner_of_meta(chunk.meta.as_ref()) {
                    Some(owner) => self.subagent_text(&owner, &chunk.content),
                    None => self.stream_text(Stream::AgentMessage, &chunk.content),
                }
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                // A subagent's reasoning is too fine-grained for a progress card.
                match self.subagents.owner_of_meta(chunk.meta.as_ref()) {
                    Some(_) => Vec::new(),
                    None => self.stream_text(Stream::AgentThought, &chunk.content),
                }
            }
            SessionUpdate::ToolCall(call) => {
                if let Some(owner) = self.subagents.owner_of_meta(call.meta.as_ref()) {
                    self.subagents.record_call(&owner, call);
                    return self.redraw_subagent(&owner);
                }
                if Subagents::is_codex_wait(call) {
                    return Vec::new();
                }
                // Codex announces each subagent's start and end as calls of their own; the
                // start is shown as the subagent's row and the end only updates it.
                if let Some((thread, name, activity)) = Subagents::codex_activity(call) {
                    // Codex reuses a subagent's thread for later work, so a subagent can be
                    // heard from first through an interaction or an end — in a later turn,
                    // whose rows are new, or after Anvil restarted. It then gets its row in
                    // this turn from that event.
                    let is_known = self
                        .subagents
                        .codex_row(&thread)
                        .is_some_and(|id| self.tool_messages.contains_key(&id));
                    match activity.as_str() {
                        "started" => self.subagents.start_codex(call, &thread, &name),
                        // An interaction is Codex handing the subagent its next instruction:
                        // it is at work again, not finished.
                        "interacted" if is_known => {
                            let id = self.subagents.resume_codex(&thread);
                            return id.map(|id| self.redraw_subagent(&id)).unwrap_or_default();
                        }
                        "interacted" => self.subagents.start_codex(call, &thread, &name),
                        _ if is_known => {
                            let id = self.subagents.finish_codex(&thread);
                            return id.map(|id| self.redraw_subagent(&id)).unwrap_or_default();
                        }
                        _ => {
                            self.subagents.start_codex(call, &thread, &name);
                            self.subagents.finish_codex(&thread);
                        }
                    }
                }
                if Subagents::is_subagent_call(call) {
                    self.subagents.start(call);
                }
                self.open_tool_call(call)
            }
            SessionUpdate::ToolCallUpdate(update) => {
                let id = update.tool_call_id.to_string();
                if !self.subagents.is_shown(&id)
                    && let Some(owner) = self.subagents.owner_of(&id)
                {
                    return match self.subagents.record_update(&owner, update) {
                        true => self.redraw_subagent(&owner),
                        false => Vec::new(),
                    };
                }
                self.update_tool_call(update)
            }
            SessionUpdate::Plan(plan) => self.update_plan(plan),
            SessionUpdate::UsageUpdate(usage) if is_task_notification(usage.meta.as_ref()) => {
                let finished = self.subagents.finish_handed_back();
                finished
                    .iter()
                    .flat_map(|id| self.redraw_subagent(id))
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// Renders a prompt the user sent to the agent.
    ///
    /// Agents do not echo prompts back — `user_message_chunk` exists in the
    /// protocol but neither Claude Code nor Codex was observed sending one.
    /// Without this the conversation would show answers with no visible
    /// questions, which reads as a transcript with half of it deleted.
    ///
    /// A prompt also closes any open message, since the reply that follows
    /// belongs below the question rather than inside whatever preceded it.
    pub fn user_prompt(&mut self, text: &str) -> Vec<ClientAction> {
        if text.is_empty() {
            return Vec::new();
        }
        self.open_messages.clear();

        let message = Message {
            id: (self.next_id)(),
            task_id: self.task_id.0.clone(),
            message: Some(MessageKind::UserQuery(UserQuery {
                query: text.to_owned(),
                ..Default::default()
            })),
            ..Default::default()
        };

        vec![ClientAction {
            action: Some(client_action::Action::AddMessagesToTask(
                AddMessagesToTask {
                    task_id: self.task_id.0.clone(),
                    messages: vec![message],
                },
            )),
        }]
    }

    /// Renders a newly announced tool call.
    ///
    /// ACP tools keep their execution identity while carrying the presentation
    /// data needed by native views. They must not enter Warp's executor queue.
    ///
    /// A tool call interrupts prose, so any open message is closed first.
    /// Otherwise text arriving after the call would be appended above it.
    fn open_tool_call(&mut self, call: &ToolCall) -> Vec<ClientAction> {
        self.open_messages.clear();

        let message_id = (self.next_id)();
        self.tool_messages
            .insert(call.tool_call_id.to_string(), message_id.clone());
        self.tool_calls
            .insert(call.tool_call_id.to_string(), call.clone());

        let args = self
            .subagents
            .arguments(&call.tool_call_id.to_string())
            .unwrap_or_else(|| tool::arguments(call));

        let message = Message {
            id: message_id,
            task_id: self.task_id.0.clone(),
            message: Some(MessageKind::ToolCall(WarpToolCall {
                tool_call_id: call.tool_call_id.to_string(),
                tool: Some(tool_call::Tool::CallMcpTool(CallMcpTool {
                    // ACP's `name` is the programmatic identifier when the
                    // agent supplies one; `title` is always present but is
                    // written for people.
                    name: call.name.clone().unwrap_or_else(|| call.title.clone()),
                    // A call is announced before its arguments finish
                    // streaming, so they are usually absent here and arrive
                    // in a later update. Warp rejects a call with no
                    // arguments at all, and the rejection leaves the task
                    // unusable for everything after it, so an announcement
                    // with nothing to show yet carries an empty set rather
                    // than none.
                    args: Some(json_to_struct(Some(&args)).unwrap_or_default()),
                    ..Default::default()
                })),
            })),
            ..Default::default()
        };

        let mut actions = vec![ClientAction {
            action: Some(client_action::Action::AddMessagesToTask(
                AddMessagesToTask {
                    task_id: self.task_id.0.clone(),
                    messages: vec![message],
                },
            )),
        }];
        if matches!(
            call.status,
            ToolCallStatus::Completed | ToolCallStatus::Failed
        ) {
            actions.extend(self.update_tool_call(&ToolCallUpdate::new(
                call.tool_call_id.clone(),
                agent_client_protocol::schema::v1::ToolCallUpdateFields::new().status(call.status),
            )));
        }
        actions
    }

    /// Renders what an update says about a tool call in flight.
    ///
    /// ACP reports a call's arguments and its outcome through the same update
    /// type, so one update can carry either or both.
    ///
    /// Arguments arrive late. A call is announced as soon as the agent decides
    /// to make it, which is before the model has finished writing its input —
    /// that is what `Pending` means. Live traffic from both Claude Code and
    /// Codex announces calls with an empty input object and fills it in on a
    /// later update, so a translator that only read the announcement would
    /// render every tool call with no arguments at all.
    ///
    /// Outcomes only exist once the call reaches a terminal status. `Pending`
    /// and `InProgress` update the presentation without producing a result.
    fn update_tool_call(&mut self, update: &ToolCallUpdate) -> Vec<ClientAction> {
        // An update for a call we never saw announced has nothing to attach to.
        let tool_call_id = update.tool_call_id.to_string();
        let Some(message_id) = self.tool_messages.get(&tool_call_id).cloned() else {
            return Vec::new();
        };

        let mut actions = Vec::new();

        let Some(call) = self.tool_calls.get_mut(&tool_call_id) else {
            return actions;
        };
        let previous = call.clone();
        call.update(update.fields.clone());
        let call = call.clone();

        let subagent_args = self.subagents.is_shown(&tool_call_id).then(|| {
            self.subagents.record_own_update(&tool_call_id, update);
            self.subagents.arguments(&tool_call_id)
        });
        let args = match &subagent_args {
            Some(args) => args.clone(),
            None if call != previous => Some(tool::arguments(&call)),
            None => None,
        };
        if let Some(args) = json_to_struct(args.as_ref()) {
            actions.push(update_arguments_action(
                &self.task_id,
                message_id,
                &tool_call_id,
                args,
            ));
        }

        if let Some(status @ (ToolCallStatus::Completed | ToolCallStatus::Failed)) =
            update.fields.status
        {
            let text = tool::result_text(&call);

            let result = match status {
                ToolCallStatus::Failed => {
                    call_mcp_tool_result::Result::Error(call_mcp_tool_result::Error {
                        message: text,
                    })
                }
                _ => call_mcp_tool_result::Result::Success(call_mcp_tool_result::Success {
                    results: vec![success::Result {
                        result: Some(success::result::Result::Text(success::result::Text {
                            text,
                        })),
                    }],
                }),
            };

            let message = Message {
                id: (self.next_id)(),
                task_id: self.task_id.0.clone(),
                message: Some(MessageKind::ToolCallResult(WarpToolCallResult {
                    tool_call_id,
                    result: Some(tool_call_result::Result::CallMcpTool(CallMcpToolResult {
                        result: Some(result),
                    })),
                    ..Default::default()
                })),
                ..Default::default()
            };

            actions.push(ClientAction {
                action: Some(client_action::Action::AddMessagesToTask(
                    AddMessagesToTask {
                        task_id: self.task_id.0.clone(),
                        messages: vec![message],
                    },
                )),
            });
        }

        actions
    }

    pub fn terminal_ids(&self) -> HashSet<String> {
        self.tool_calls
            .values()
            .chain(self.terminal_history.iter().map(|(_, _, call)| call))
            .flat_map(|call| call.content.iter())
            .filter_map(|content| match content {
                tool::ToolCallContent::Terminal(terminal) => Some(terminal.terminal_id.to_string()),
                _ => None,
            })
            .collect()
    }

    /// Persists the output of the same PTY the protocol and UI are observing.
    pub fn terminal_output(
        &mut self,
        terminal_id: &str,
        snapshot: serde_json::Value,
    ) -> Vec<ClientAction> {
        let mut actions = Vec::new();
        for (id, message_id, call) in self
            .tool_calls
            .iter_mut()
            .filter_map(|(id, call)| {
                self.tool_messages
                    .get(id)
                    .map(|message_id| (id, message_id, call))
            })
            .chain(
                self.terminal_history
                    .iter_mut()
                    .map(|(id, message_id, call)| (&*id, &*message_id, call)),
            )
        {
            if !call.content.iter().any(|content| matches!(content, tool::ToolCallContent::Terminal(terminal) if terminal.terminal_id.to_string() == terminal_id)) {
                continue;
            }
            let outputs = call
                .meta
                .get_or_insert_default()
                .entry(tool::TERMINAL_OUTPUT_KEY)
                .or_insert_with(|| serde_json::json!({}));
            if !outputs.is_object() {
                *outputs = serde_json::json!({});
            }
            if outputs.get(terminal_id) == Some(&snapshot) {
                continue;
            }
            outputs[terminal_id] = snapshot.clone();
            if let Some(args) = json_to_struct(Some(&tool::arguments(call))) {
                actions.push(update_arguments_action(
                    &self.task_id,
                    message_id.clone(),
                    id,
                    args,
                ));
            }
        }
        actions
    }

    /// Renders a permission request as a question for the user.
    ///
    /// This is the one surface where the two protocols genuinely disagree. ACP
    /// treats permission as an interactive request the agent blocks on; Warp
    /// records it as an outcome after the client has already decided. So the
    /// request becomes an `AskUserQuestion` tool call, which Warp renders as a
    /// dialog and answers with an `AskUserQuestionResult`.
    ///
    /// The caller is responsible for feeding the user's choice back to the
    /// agent — see [`permission_response`]. Nothing here waits.
    ///
    /// Returns no actions when the agent offers no options, since a dialog
    /// with no choices cannot be answered and would strand the turn.
    ///
    /// [`permission_response`]: Self::permission_response
    pub fn request_permission(&mut self, request: &RequestPermissionRequest) -> Vec<ClientAction> {
        if request.options.is_empty() {
            return Vec::new();
        }

        // The dialog interrupts prose for the same reason a tool call does.
        self.open_messages.clear();

        let question_id = permission_question_id(request);
        self.permission_options.insert(
            question_id.clone(),
            request
                .options
                .iter()
                .map(|option| option.option_id.to_string())
                .collect(),
        );

        let message = Message {
            id: (self.next_id)(),
            task_id: self.task_id.0.clone(),
            message: Some(MessageKind::ToolCall(WarpToolCall {
                tool_call_id: question_id.clone(),
                tool: Some(tool_call::Tool::AskUserQuestion(AskUserQuestion {
                    questions: vec![ask_user_question::Question {
                        question_id,
                        question: permission_prompt(request),
                        question_type: Some(
                            ask_user_question::question::QuestionType::MultipleChoice(
                                ask_user_question::MultipleChoice {
                                    options: request
                                        .options
                                        .iter()
                                        .map(|option| ask_user_question::Option {
                                            label: option.name.clone(),
                                        })
                                        .collect(),
                                    recommended_option_index: recommended_option(request),
                                    // Permission is one decision, and the
                                    // options are the agent's to define.
                                    is_multiselect: false,
                                    supports_other: false,
                                },
                            ),
                        ),
                    }],
                })),
            })),
            ..Default::default()
        };

        vec![ClientAction {
            action: Some(client_action::Action::AddMessagesToTask(
                AddMessagesToTask {
                    task_id: self.task_id.0.clone(),
                    messages: vec![message],
                },
            )),
        }]
    }

    /// Converts the user's answer back into the response the agent is waiting
    /// on.
    ///
    /// Warp reports a choice by position in the option list, while ACP
    /// identifies it by id, so the translator keeps the ids it presented. An
    /// index outside that list, or a question it never asked, cancels the
    /// request: answering with the wrong option would grant a permission the
    /// user did not choose.
    pub fn permission_response(
        &mut self,
        question_id: &str,
        chosen_index: usize,
    ) -> RequestPermissionResponse {
        let outcome = self
            .permission_options
            .remove(question_id)
            .and_then(|options| options.into_iter().nth(chosen_index))
            .map(|option_id| {
                RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option_id))
            })
            .unwrap_or(RequestPermissionOutcome::Cancelled);

        RequestPermissionResponse::new(outcome)
    }

    /// Emits the action that adds `content` to the given stream.
    ///
    /// The first text chunk opens a message; other content gets a persistent
    /// read-only card using the same presentation path as tool results.
    fn stream_text(&mut self, stream: Stream, content: &ContentBlock) -> Vec<ClientAction> {
        let ContentBlock::Text(text) = content else {
            if stream == Stream::AgentThought {
                return Vec::new();
            }
            let id = format!("content-{}", (self.next_id)());
            let title = match content {
                ContentBlock::Image(_) => "Image",
                ContentBlock::Audio(_) => "Audio",
                ContentBlock::ResourceLink(_) | ContentBlock::Resource(_) => "Resource",
                ContentBlock::Text(_) => unreachable!(),
                _ => "Content",
            };
            return self.open_tool_call(
                &ToolCall::new(id, title)
                    .status(ToolCallStatus::Completed)
                    .content(vec![content.clone().into()]),
            );
        };

        // An empty chunk would open a message with nothing in it, leaving an
        // empty block in the transcript.
        if text.text.is_empty() {
            return Vec::new();
        }

        match self.open_messages.get(&stream) {
            Some(message_id) => {
                vec![append_action(
                    &self.task_id,
                    message_id.clone(),
                    stream,
                    &text.text,
                )]
            }
            None => {
                let message_id = (self.next_id)();
                self.open_messages.insert(stream, message_id.clone());
                vec![add_action(&self.task_id, message_id, stream, &text.text)]
            }
        }
    }

    /// Shows the agent's plan as Warp's todo list.
    ///
    /// ACP sends the whole plan every time any entry changes; Warp builds its list up from
    /// operations and draws a list for each message that sets its items. So the list is set
    /// once, in one message, and rewritten in place when entries come or go — Claude Code adds
    /// its entries one call at a time, which would otherwise draw a list per entry. An entry
    /// being done only marks it. The entry being worked on goes first, since Warp reads the
    /// first pending todo as the current one.
    fn update_plan(&mut self, plan: &Plan) -> Vec<ClientAction> {
        use warp_multi_agent_api::message::update_todos::Operation;

        let mut done: Vec<&str> = Vec::new();
        let mut remaining: Vec<&str> = Vec::new();
        for entry in &plan.entries {
            match entry.status {
                PlanEntryStatus::Completed => done.push(&entry.content),
                PlanEntryStatus::InProgress => remaining.insert(0, &entry.content),
                _ => remaining.push(&entry.content),
            }
        }
        let pending: HashSet<String> = remaining.iter().map(|content| todo_id(content)).collect();
        let done_ids: Vec<String> = done.iter().map(|content| todo_id(content)).collect();
        let new_entries = pending
            .iter()
            .any(|id| !self.pending_todos.contains(id) && !self.completed_todos.contains(id));
        let dropped_entries = self
            .pending_todos
            .iter()
            .any(|id| !pending.contains(id) && !done_ids.contains(id));

        let mut actions = Vec::new();
        // Marking applies to the list as it then stands, so after a rewrite, which lists
        // every entry as pending again, everything done is marked once more.
        let to_mark: Vec<String> = match &self.todo_message_id {
            Some(message_id) if new_entries || dropped_entries => {
                actions.push(self.set_todo_list(message_id.clone(), &done, &remaining));
                done_ids.clone()
            }
            Some(_) => done_ids
                .iter()
                .filter(|id| !self.completed_todos.contains(*id))
                .cloned()
                .collect(),
            None => {
                let message_id = (self.next_id)();
                self.todo_message_id = Some(message_id.clone());
                actions.push(self.todo_action(
                    message_id,
                    Operation::CreateTodoList(todo_list(&done, &remaining)),
                ));
                done_ids.clone()
            }
        };
        self.pending_todos = pending;
        self.completed_todos = done_ids.into_iter().collect();
        if !to_mark.is_empty() {
            let message_id = (self.next_id)();
            actions.push(self.todo_action(
                message_id,
                Operation::MarkTodosCompleted(warp_multi_agent_api::MarkTodosCompleted {
                    todo_ids: to_mark,
                }),
            ));
        }
        if !actions.is_empty() {
            self.open_messages.clear();
        }
        actions
    }

    /// Rewrites the todo list message in place with the plan's entries.
    fn set_todo_list(&self, message_id: String, done: &[&str], remaining: &[&str]) -> ClientAction {
        use warp_multi_agent_api::message::update_todos::Operation;
        ClientAction {
            action: Some(client_action::Action::UpdateTaskMessage(
                UpdateTaskMessage {
                    task_id: self.task_id.0.clone(),
                    message: Some(Message {
                        id: message_id,
                        task_id: self.task_id.0.clone(),
                        message: Some(MessageKind::UpdateTodos(
                            warp_multi_agent_api::message::UpdateTodos {
                                operation: Some(Operation::CreateTodoList(todo_list(
                                    done, remaining,
                                ))),
                            },
                        )),
                        ..Default::default()
                    }),
                    mask: Some(prost_types::FieldMask {
                        paths: vec!["update_todos".to_owned()],
                    }),
                },
            )),
        }
    }

    fn todo_action(
        &self,
        message_id: String,
        operation: warp_multi_agent_api::message::update_todos::Operation,
    ) -> ClientAction {
        ClientAction {
            action: Some(client_action::Action::AddMessagesToTask(
                AddMessagesToTask {
                    task_id: self.task_id.0.clone(),
                    messages: vec![Message {
                        id: message_id,
                        task_id: self.task_id.0.clone(),
                        message: Some(MessageKind::UpdateTodos(
                            warp_multi_agent_api::message::UpdateTodos {
                                operation: Some(operation),
                            },
                        )),
                        ..Default::default()
                    }],
                },
            )),
        }
    }

    /// Folds prose a subagent wrote into its card.
    fn subagent_text(&mut self, owner: &str, content: &ContentBlock) -> Vec<ClientAction> {
        let ContentBlock::Text(text) = content else {
            return Vec::new();
        };
        match self.subagents.record_text(owner, &text.text) {
            true => self.redraw_subagent(owner),
            false => Vec::new(),
        }
    }

    /// Redraws the card of the subagent `owner` with what it has done so far.
    fn redraw_subagent(&mut self, owner: &str) -> Vec<ClientAction> {
        let Some(message_id) = self.tool_messages.get(owner).cloned() else {
            return Vec::new();
        };
        let Some(args) = json_to_struct(self.subagents.arguments(owner).as_ref()) else {
            return Vec::new();
        };
        vec![update_arguments_action(
            &self.task_id,
            message_id,
            owner,
            args,
        )]
    }

    /// Closes every open message so the next chunk starts a fresh one.
    ///
    /// Call this when a prompt turn ends. Without it, output from the next
    /// turn would be appended to the previous turn's block.
    ///
    /// Tool results stop at the turn boundary. Terminal snapshots keep their original message
    /// targets so background output can still be persisted.
    pub fn end_turn(&mut self) {
        self.open_messages.clear();
        for (id, call) in &self.tool_calls {
            if call
                .content
                .iter()
                .any(|content| matches!(content, tool::ToolCallContent::Terminal(_)))
                && let Some(message_id) = self.tool_messages.get(id)
            {
                self.terminal_history
                    .push_back((id.clone(), message_id.clone(), call.clone()));
            }
        }
        while self.terminal_history.len() > 32 {
            self.terminal_history.pop_front();
        }
        self.tool_messages.clear();
        self.tool_calls.clear();
        // A dialog left unanswered when the turn ended can no longer be
        // answered, and keeping its option ids would let a stale index select
        // a permission for a request the agent has stopped waiting on.
        self.permission_options.clear();
    }
}

impl std::fmt::Debug for Translator {
    /// Renders everything except the id generator, which is a closure and has
    /// no useful representation.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Translator")
            .field("task_id", &self.task_id)
            .field("open_messages", &self.open_messages)
            .field("tool_messages", &self.tool_messages)
            .field("permission_options", &self.permission_options)
            .finish_non_exhaustive()
    }
}

/// Whether an update comes from Claude Code waking the agent to tell it a background task,
/// such as a subagent, finished.
fn is_task_notification(meta: Option<&agent_client_protocol::schema::v1::Meta>) -> bool {
    meta.and_then(|meta| meta.get("_claude/origin"))
        .and_then(|origin| origin.get("kind"))
        .and_then(serde_json::Value::as_str)
        == Some("task-notification")
}

/// A todo list of the plan's entries, done ones first, in the order Warp shows them.
fn todo_list(done: &[&str], remaining: &[&str]) -> warp_multi_agent_api::CreateTodoList {
    warp_multi_agent_api::CreateTodoList {
        initial_todos: done
            .iter()
            .chain(remaining)
            .map(|content| warp_multi_agent_api::TodoItem {
                id: todo_id(content),
                title: (*content).to_owned(),
                ..Default::default()
            })
            .collect(),
    }
}

/// A todo id for a plan entry. ACP entries carry no id, so an entry is known by what it says.
fn todo_id(content: &str) -> String {
    // FNV-1a: stable across runs, unlike the standard library's hasher.
    let hash = content.bytes().fold(0xcbf29ce484222325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    format!("plan-{hash:016x}")
}

/// Phrases the question shown above a permission dialog.
///
/// ACP describes what needs approving through the tool call the request is
/// attached to, so the title is the most specific thing available. A request
/// without one still needs a prompt, since the dialog is useless unanswered.
fn permission_prompt(request: &RequestPermissionRequest) -> String {
    match request.tool_call.fields.title.as_deref() {
        Some(title) if !title.is_empty() => format!("Allow {title}?"),
        _ => "Allow this action?".to_owned(),
    }
}

/// Picks which option the dialog highlights.
///
/// The safest affirmative answer is the one that grants permission just this
/// once, so it is preferred over blanket approval. With no such option the
/// first is highlighted, matching the order the agent chose.
fn recommended_option(request: &RequestPermissionRequest) -> i32 {
    request
        .options
        .iter()
        .position(|option| matches!(option.kind, PermissionOptionKind::AllowOnce))
        .unwrap_or(0) as i32
}

/// Builds the action that fills in a tool call's arguments after the fact.
///
/// Each update carries the input the agent has written so far in full, not a
/// delta, so the arguments are replaced rather than merged. A field mask keeps
/// the update to that one field, leaving the tool's name and identity alone.
fn update_arguments_action(
    task_id: &TaskId,
    message_id: String,
    tool_call_id: &str,
    args: prost_types::Struct,
) -> ClientAction {
    ClientAction {
        action: Some(client_action::Action::UpdateTaskMessage(
            UpdateTaskMessage {
                task_id: task_id.0.clone(),
                message: Some(Message {
                    id: message_id,
                    task_id: task_id.0.clone(),
                    message: Some(MessageKind::ToolCall(WarpToolCall {
                        tool_call_id: tool_call_id.to_owned(),
                        tool: Some(tool_call::Tool::CallMcpTool(CallMcpTool {
                            args: Some(args),
                            ..Default::default()
                        })),
                    })),
                    ..Default::default()
                }),
                mask: Some(prost_types::FieldMask {
                    paths: vec!["tool_call.call_mcp_tool.args".to_owned()],
                }),
            },
        )),
    }
}

/// Converts ACP's free-form tool input into the named arguments Warp expects.
///
/// `CallMCPTool` carries a protobuf `Struct`, which models a JSON object.
/// Input that is not an object — a bare string or array — has no place to go,
/// so it is dropped rather than forced into a shape it does not have.
fn json_to_struct(value: Option<&serde_json::Value>) -> Option<prost_types::Struct> {
    let object = value?.as_object()?;
    let fields = object
        .iter()
        .map(|(key, value)| (key.clone(), json_to_prost(value)))
        .collect();
    Some(prost_types::Struct { fields })
}

/// Converts one JSON value into its protobuf equivalent.
fn json_to_prost(value: &serde_json::Value) -> prost_types::Value {
    use prost_types::value::Kind;

    let kind = match value {
        serde_json::Value::Null => Kind::NullValue(0),
        serde_json::Value::Bool(flag) => Kind::BoolValue(*flag),
        // Protobuf's Value models every number as a double. Integers beyond
        // 2^53 lose precision, which is why the conversion is fallible; such a
        // number is kept as text rather than silently rounded.
        serde_json::Value::Number(number) => match number.as_f64() {
            Some(float) => Kind::NumberValue(float),
            None => Kind::StringValue(number.to_string()),
        },
        serde_json::Value::String(text) => Kind::StringValue(text.clone()),
        serde_json::Value::Array(items) => Kind::ListValue(prost_types::ListValue {
            values: items.iter().map(json_to_prost).collect(),
        }),
        serde_json::Value::Object(object) => Kind::StructValue(prost_types::Struct {
            fields: object
                .iter()
                .map(|(key, value)| (key.clone(), json_to_prost(value)))
                .collect(),
        }),
    };
    prost_types::Value { kind: Some(kind) }
}

/// Builds the Warp message that carries `text` for `stream`.
fn message_for(task_id: &TaskId, message_id: String, stream: Stream, text: &str) -> Message {
    let kind = match stream {
        Stream::AgentMessage => MessageKind::AgentOutput(AgentOutput {
            text: text.to_owned(),
        }),
        Stream::AgentThought => MessageKind::AgentReasoning(AgentReasoning {
            reasoning: text.to_owned(),
            // ACP reports reasoning as it streams and never says how long it
            // took, so the duration stays unset. Warp treats an unset duration
            // as "still reasoning".
            finished_duration: None,
        }),
    };

    Message {
        id: message_id,
        task_id: task_id.0.clone(),
        message: Some(kind),
        ..Default::default()
    }
}

/// The message field that `stream`'s text lives in.
///
/// Append actions carry a field mask naming which string to extend, so the
/// mask has to match the message kind.
fn content_field(stream: Stream) -> &'static str {
    match stream {
        Stream::AgentMessage => "agent_output.text",
        Stream::AgentThought => "agent_reasoning.reasoning",
    }
}

/// Wraps a message in the action that creates it.
fn add_action(task_id: &TaskId, message_id: String, stream: Stream, text: &str) -> ClientAction {
    ClientAction {
        action: Some(client_action::Action::AddMessagesToTask(
            AddMessagesToTask {
                task_id: task_id.0.clone(),
                messages: vec![message_for(task_id, message_id, stream, text)],
            },
        )),
    }
}

/// Wraps a message in the action that extends an existing one.
fn append_action(task_id: &TaskId, message_id: String, stream: Stream, text: &str) -> ClientAction {
    ClientAction {
        action: Some(client_action::Action::AppendToMessageContent(
            AppendToMessageContent {
                task_id: task_id.0.clone(),
                message: Some(message_for(task_id, message_id, stream, text)),
                mask: Some(prost_types::FieldMask {
                    paths: vec![content_field(stream).to_owned()],
                }),
            },
        )),
    }
}

/// The text a setting choice is shown with.
///
/// Agents often write a description that begins with the choice's own name —
/// "Opus 5.5 · Best for everyday tasks" for "Opus 5.5" — so the name is only
/// prefixed when the description does not already carry it.
/// The labels a setting's choice card shows, in order, with the current
/// value marked. An answer comes back as one of these, so whoever reads it
/// has to build them the same way.
pub fn setting_choice_labels(setting: &session::AgentSetting) -> Vec<String> {
    setting
        .choices
        .iter()
        .map(|choice| {
            let label = choice_label(choice);
            if choice.value == setting.current_value {
                format!("{label}{CURRENT_SETTING_CHOICE_SUFFIX}")
            } else {
                label
            }
        })
        .collect()
}

pub fn choice_label(choice: &session::AgentSettingChoice) -> String {
    match &choice.description {
        Some(description) if description.starts_with(&choice.name) => description.clone(),
        Some(description) => format!("{} — {}", choice.name, description),
        None => choice.name.clone(),
    }
}
