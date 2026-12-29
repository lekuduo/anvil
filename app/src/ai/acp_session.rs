//! Renders an Agent Client Protocol session in a Warp conversation.
//!
//! Warp's own agent runs server-side and streams client actions down to be
//! applied to a conversation. An ACP agent runs here instead, so this model
//! stands in for that server: it owns the agent session, receives the actions
//! its output translates to, and applies them to the same conversation the
//! native agent would have used.
//!
//! The agent runs on its own Tokio runtime, because the protocol SDK needs
//! one and Warp's models are not `Send`. Everything crossing back is already
//! translated, so nothing here touches an ACP type.

use std::collections::{HashMap, VecDeque};

use acp_bridge::TaskId;
use acp_bridge::session::{
    AgentCommand, AgentSetting, GoalSnapshot, PromptAttachment, Session, SessionCommand,
    SessionEvent, SteerOutcome,
};
use ai::agent::action_result::AskUserQuestionAnswerItem;
use ai::skills::SkillPathOrigin;
use ai_types::AIConversationId;
use tokio::sync::mpsc::UnboundedReceiver;
use warp_cli::agent::Harness;
use warpui::{AppContext, Entity, EntityId, ModelContext, SingletonEntity};

use crate::ai::agent::CancellationReason;
use crate::ai::blocklist::ResponseStreamId;
use crate::ai::blocklist::history_model::BlocklistAIHistoryModel;

#[cfg(test)]
#[path = "acp_session_tests.rs"]
mod tests;

/// How a harness is started as an ACP agent.
///
/// Harnesses speak their own protocols natively; an adapter translates one
/// into ACP. Most ship as npm packages that bundle a copy of the agent they
/// adapt, which is why the agent already on the machine matters here.
struct AcpAdapter {
    /// Executables to look for on `PATH`, preferred first.
    binaries: &'static [&'static str],
    /// What makes the executable speak ACP, when it does more than that.
    args: &'static [&'static str],
    /// npm package this adapter is published as, if it is on npm.
    package: Option<&'static str>,
    /// Where the bundled copy lives, relative to the adapter directory.
    bundled: &'static str,
    /// The agent CLI the adapter drives, if it drives a separate one.
    agent: Option<AdaptedAgent>,
}

/// An agent an adapter runs on top of.
struct AdaptedAgent {
    /// Executable name to look for on `PATH`.
    binary: &'static str,
    /// Environment variable that points the adapter at a specific copy.
    path_var: &'static str,
}

/// What it takes to launch a harness as an ACP agent.
pub(crate) struct AcpLaunch {
    /// Command to run.
    pub(crate) command: String,
    /// Environment to run it with.
    pub(crate) env: Vec<(String, String)>,
    /// What to call this agent in the conversation.
    pub(crate) title: String,
    /// Which harness this starts. Recorded with the session so a later run
    /// asks the same agent: a session id belongs to the agent that issued it.
    pub(crate) harness: Harness,
}

/// The adapter that makes `harness` speak ACP, if one exists.
///
/// Warp's own harness has no adapter: it is not a local process, and reaching
/// it is what the native agent already does.
fn acp_adapter_for(harness: Harness) -> Option<AcpAdapter> {
    match harness {
        Harness::Claude => Some(AcpAdapter {
            binaries: &["claude-agent-acp"],
            args: &[],
            package: Some("@agentclientprotocol/claude-agent-acp"),
            bundled: "@agentclientprotocol/claude-agent-acp/dist/index.js",
            agent: Some(AdaptedAgent {
                binary: "claude",
                path_var: "CLAUDE_CODE_EXECUTABLE",
            }),
        }),
        Harness::Codex => Some(AcpAdapter {
            binaries: &["codex-acp"],
            args: &[],
            package: Some("@agentclientprotocol/codex-acp"),
            bundled: "@agentclientprotocol/codex-acp/dist/index.js",
            agent: Some(AdaptedAgent {
                binary: "codex",
                path_var: "CODEX_PATH",
            }),
        }),
        // Gemini CLI and Antigravity implement ACP themselves rather than
        // through an adapter, so there is no separate agent to point at.
        Harness::Gemini => Some(AcpAdapter {
            binaries: &["gemini"],
            args: &["--experimental-acp"],
            package: Some("@google/gemini-cli"),
            // Ships no bundled copy; it speaks the protocol itself.
            bundled: "",
            agent: None,
        }),
        Harness::Antigravity => Some(AcpAdapter {
            // Installers name the command `agy`. `antigravity` is what Google's archive calls it,
            // and may also be the desktop editor's launcher, so it comes second.
            binaries: &["agy", "antigravity"],
            args: &["acp"],
            package: None,
            bundled: "",
            agent: None,
        }),
        // Pi runs only in Warp's cloud factories, which Anvil doesn't reach.
        Harness::OpenCode | Harness::Pi | Harness::Oz | Harness::Unknown => None,
    }
}

/// Builds what it takes to start `harness` as an ACP agent.
///
/// Prefers an installed adapter so a user who set one up gets theirs, and
/// otherwise fetches the package with `npx` so the harness works without a
/// separate install step.
///
/// An adapter fetched this way brings its own copy of the agent — several
/// hundred megabytes of it — and npm puts that copy first on `PATH`, so the
/// adapter would run it in preference to the one already installed. When the
/// machine already has the agent, `--omit=optional` skips downloading the
/// platform binaries and the path variable points the adapter at the existing
/// install, which is also the copy the user actually updates.
pub(crate) fn acp_launch_for(harness: Harness) -> Option<AcpLaunch> {
    let adapter = acp_adapter_for(harness)?;
    let installed_agent = adapter
        .agent
        .as_ref()
        .and_then(|agent| resolve_local_executable(agent.binary));

    let env = match (&adapter.agent, &installed_agent) {
        (Some(agent), Some(path)) => vec![(agent.path_var.to_owned(), path.clone())],
        // Without a local copy the adapter has to supply its own, so nothing
        // is pointed anywhere.
        _ => Vec::new(),
    };

    let title = harness_title(harness);

    // The agent and every command it runs need the user's PATH, which an app
    // opened from Finder does not inherit.
    let mut env = env;
    if let Some(path) = login_path() {
        env.push(("PATH".to_owned(), path.to_owned()));
    }

    // codex-acp starts in "Approve for me", which hands escalations to Codex's
    // automatic reviewer instead of the user; when that reviewer is
    // unavailable every escalation is denied with nothing to approve. Start
    // where the Codex CLI does, asking the user; the mode chip can still
    // switch to the reviewer.
    if harness == Harness::Codex {
        env.push(("INITIAL_AGENT_MODE".to_owned(), "read-only".to_owned()));
    }

    // Claude Code leaves its todo tools out of a session driven over the SDK, and they are
    // what the adapter reports a plan from; without them the agent can only list its plan
    // as prose.
    if harness == Harness::Claude {
        env.push(("CLAUDE_CODE_ENABLE_TODO_TOOLS".to_owned(), "1".to_owned()));
    }

    // The bundled adapter comes first: fetching one on demand makes the
    // feature depend on the user's npm registry reaching the package, which
    // is a network away from working and fails with an error about a
    // dependency version rather than about the agent.
    if let Some(path) = bundled_adapter_path(adapter.bundled) {
        let node = resolve_local_executable("node").unwrap_or_else(|| "node".to_owned());
        return Some(AcpLaunch {
            command: shell_words::join([node, path]),
            env,
            title,
            harness,
        });
    }

    let installed_adapter = adapter
        .binaries
        .iter()
        .find_map(|binary| resolve_local_executable(binary));
    // One that is neither installed nor on npm is still launched by name, so that the conversation
    // says it could not be started and how to install it.
    let program = match adapter.package {
        Some(_) => installed_adapter,
        None => installed_adapter.or_else(|| adapter.binaries.first().map(|name| name.to_string())),
    };
    if let Some(program) = program {
        let command = std::iter::once(program.as_str()).chain(adapter.args.iter().copied());
        return Some(AcpLaunch {
            command: shell_words::join(command),
            env,
            title,
            harness,
        });
    }

    let omit_bundled_agent = if installed_agent.is_some() {
        "--omit=optional "
    } else {
        ""
    };
    let package = adapter.package?;
    let args: String = adapter.args.iter().map(|arg| format!(" {arg}")).collect();
    Some(AcpLaunch {
        command: format!("npx --yes {omit_bundled_agent}{package}{args}"),
        env,
        title,
        harness,
    })
}

/// The name a harness is known by.
fn harness_title(harness: Harness) -> String {
    match harness {
        Harness::Claude => "Claude Code",
        Harness::Codex => "Codex",
        Harness::Gemini => "Gemini",
        Harness::OpenCode => "OpenCode",
        Harness::Antigravity => "Antigravity",
        Harness::Pi => "Pi",
        Harness::Oz | Harness::Unknown => "Agent",
    }
    .to_owned()
}

/// Whether the CLI `harness` runs on is on this machine. Taken to be until the login shell's `PATH`
/// is known, since without it one that is installed can go unfound.
pub(crate) fn is_installed(harness: Harness) -> bool {
    let Some(adapter) = acp_adapter_for(harness) else {
        return false;
    };
    if login_path().is_none() {
        return true;
    }
    match &adapter.agent {
        Some(agent) => resolve_local_executable(agent.binary).is_some(),
        None => adapter
            .binaries
            .iter()
            .any(|binary| resolve_local_executable(binary).is_some()),
    }
}

/// The shell command that installs the CLI `harness` runs on.
pub(crate) fn install_command(harness: Harness) -> Option<&'static str> {
    match harness {
        Harness::Claude => Some("npm install -g @anthropic-ai/claude-code"),
        Harness::Codex => Some("npm install -g @openai/codex"),
        Harness::Antigravity => Some("brew install --cask antigravity-cli && agy login"),
        Harness::Gemini | Harness::OpenCode | Harness::Pi | Harness::Oz | Harness::Unknown => None,
    }
}

/// What the user can do about `error`, which ended `harness`'s session before it opened.
fn startup_hint(harness: Harness, error: &str) -> Option<&'static str> {
    match harness {
        Harness::Antigravity if error.contains("Authentication required") => {
            Some("Run `agy login` in a terminal, then start the agent again.")
        }
        Harness::Antigravity
            if acp_adapter_for(harness)?
                .binaries
                .iter()
                .all(|binary| resolve_local_executable(binary).is_none()) =>
        {
            Some(
                "Antigravity CLI is not installed. Run `brew install --cask antigravity-cli` and \
                 `agy login` in a terminal, then start the agent again.",
            )
        }
        Harness::Antigravity
        | Harness::Claude
        | Harness::Codex
        | Harness::Gemini
        | Harness::OpenCode
        | Harness::Pi
        | Harness::Oz
        | Harness::Unknown => None,
    }
}

/// The goal action `text` asks for that takes effect at once — `/goal pause`
/// or `/goal clear` — if it is one.
fn immediate_goal_action(text: &str) -> Option<&'static str> {
    let mut words = text.split_whitespace();
    if words.next() != Some("/goal") {
        return None;
    }
    let action = match words.next()?.to_lowercase().as_str() {
        "pause" => "pause",
        "clear" => "clear",
        _ => return None,
    };
    words.next().is_none().then_some(action)
}

/// How long an agent producing output on its own must be quiet before its exchange is closed.
const UNSOLICITED_TURN_QUIET: std::time::Duration = std::time::Duration::from_secs(4);

/// The command that lists an agent's skills. Agents keep theirs to their own terminal interface,
/// so Anvil answers it from the commands the agent reports.
pub(crate) const SKILLS_COMMAND: &str = "skills";

/// Claude Code's own commands, which it reports in the same list as skills.
const CLAUDE_CODE_COMMANDS: &[&str] = &[
    "add-dir",
    "agents",
    "autocompact",
    "bug",
    "clear",
    "color",
    "compact",
    "config",
    "context",
    "cost",
    "doctor",
    "effort",
    "exit",
    "export",
    "fast",
    "focus",
    "goal",
    "heapdump",
    "help",
    "hooks",
    "ide",
    "init",
    "insights",
    "install-github-app",
    "list-agents",
    "login",
    "logout",
    "mcp",
    "memory",
    "model",
    "output-style",
    "permissions",
    "plugin",
    "pr-comments",
    "privacy-settings",
    "recap",
    "release-notes",
    "reload-plugins",
    "reload-skills",
    "rename",
    "resume",
    "review",
    "rewind",
    "status",
    "statusline",
    "terminal-setup",
    "todos",
    "upgrade",
    "usage",
    "vim",
];

/// Whether `name`, reported by `harness` as a command, is one of its skills.
pub(crate) fn is_skill_command(harness: Harness, name: &str) -> bool {
    match harness {
        Harness::Codex => name.starts_with('$'),
        Harness::Claude => !name.starts_with("mcp:") && !CLAUDE_CODE_COMMANDS.contains(&name),
        Harness::Gemini
        | Harness::Antigravity
        | Harness::OpenCode
        | Harness::Pi
        | Harness::Oz
        | Harness::Unknown => false,
    }
}

/// The most of a question kept as a conversation's title.
const QUESTION_TITLE_MAX_CHARS: usize = 60;

/// The title for a conversation called `current` once `question` is asked in
/// it, or nothing if it should keep its title.
///
/// A conversation starts named after its agent, which says nothing to tell it
/// apart from the next one. Only such a name is replaced, keeping any fork
/// prefixes, so a title the user or a fork chose is left alone.
fn title_from_question(current: &str, question: &str) -> Option<String> {
    let fork_prefix = crate::ai::blocklist::FORK_PREFIX;
    let mut name = current;
    while let Some(rest) = name.strip_prefix(fork_prefix) {
        name = rest;
    }
    let named_after_agent = [
        Harness::Claude,
        Harness::Codex,
        Harness::Gemini,
        Harness::Antigravity,
        Harness::OpenCode,
    ]
    .into_iter()
    .any(|harness| harness_title(harness) == name);
    if !named_after_agent {
        return None;
    }

    let question = question
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    if question.starts_with('/') {
        return None;
    }
    let question = question.split_whitespace().collect::<Vec<_>>().join(" ");
    let question = if question.chars().count() > QUESTION_TITLE_MAX_CHARS {
        let kept: String = question.chars().take(QUESTION_TITLE_MAX_CHARS).collect();
        format!("{}…", kept.trim_end())
    } else {
        question
    };
    let prefixes = &current[..current.len() - name.len()];
    Some(format!("{prefixes}{question}"))
}

/// The name a harness is selected by, as it is written in a record.
///
/// This is the name the command line accepts rather than the title shown in
/// the conversation, so a record written here reads the same as what a user
/// would type and survives a change to how the agent is presented.
pub(crate) fn harness_name(harness: Harness) -> String {
    <Harness as clap::ValueEnum>::to_possible_value(&harness)
        .map(|value| value.get_name().to_owned())
        .unwrap_or_default()
}

/// The harness a record names, if it is one this build can still start.
pub(crate) fn harness_from_name(name: &str) -> Option<Harness> {
    <Harness as clap::ValueEnum>::from_str(name, /*ignore_case*/ true).ok()
}

/// The harness a local agent holds `conversation_id` with: the running
/// session's, or else the one recorded for resuming it. Nothing for a
/// conversation no local agent has held.
pub(crate) fn conversation_harness(
    conversation_id: &AIConversationId,
    app: &AppContext,
) -> Option<Harness> {
    if let Some(session) = crate::ai::acp_sessions::AcpSessions::as_ref(app).get(conversation_id) {
        return Some(session.as_ref(app).harness());
    }
    harness_from_name(&crate::ai::acp_session_store::harness_of(conversation_id)?)
}

/// Locates an adapter shipped with the application.
///
/// Returns nothing for a harness that speaks the protocol itself, and for a
/// build where the adapters were not vendored.
fn bundled_adapter_path(relative: &str) -> Option<String> {
    if relative.is_empty() {
        return None;
    }
    #[cfg(not(target_family = "wasm"))]
    {
        // Development builds run from the repository, where the adapters sit
        // beside the source rather than inside an app bundle.
        let root = std::env::current_exe().ok()?;
        let candidates = [
            // An app bundle carries them in Contents/Resources, beside the
            // Contents/MacOS the executable runs from.
            root.parent()?
                .parent()?
                .join("Resources/acp-adapters/node_modules"),
            root.parent()?.join("vendor/acp-adapters/node_modules"),
            root.parent()?
                .parent()?
                .join("vendor/acp-adapters/node_modules"),
            root.parent()?
                .parent()?
                .parent()?
                .join("vendor/acp-adapters/node_modules"),
        ];
        candidates
            .iter()
            .map(|base| base.join(relative))
            .find(|path| path.exists())
            .map(|path| path.display().to_string())
    }
    #[cfg(target_family = "wasm")]
    {
        None
    }
}

/// The `PATH` of the user's login shell, once it has been captured.
///
/// An app opened from Finder inherits launchd's minimal `PATH`, which has none
/// of the places `node`, `claude` or `codex` are usually installed.
#[cfg(not(target_family = "wasm"))]
static LOGIN_PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();

#[cfg(not(target_family = "wasm"))]
fn login_path() -> Option<&'static str> {
    LOGIN_PATH.get().map(String::as_str)
}

#[cfg(target_family = "wasm")]
fn login_path() -> Option<&'static str> {
    None
}

/// Starts capturing the login shell's `PATH` for agents to be found and run
/// with. Until it arrives, the process's own `PATH` is used.
#[cfg(all(not(target_family = "wasm"), feature = "local_tty"))]
pub(crate) fn capture_login_path(ctx: &mut AppContext) {
    let path = crate::terminal::local_shell::LocalShellState::handle(ctx)
        .update(ctx, |state, ctx| state.get_interactive_path_env_var(ctx));
    ctx.background_executor()
        .spawn(async move {
            if let Some(path) = path.await.filter(|path| !path.is_empty()) {
                let _ = LOGIN_PATH.set(path);
            }
        })
        .detach();
}

/// Finds `command` on the login shell's `PATH`, or the process's before that
/// is known, on platforms that have one.
fn resolve_local_executable(command: &str) -> Option<String> {
    #[cfg(not(target_family = "wasm"))]
    {
        match login_path() {
            Some(path) => {
                warp_util::path::resolve_executable_in_path(command, std::ffi::OsStr::new(path))
            }
            None => warp_util::path::resolve_executable(command),
        }
        .map(|path| path.display().to_string())
    }
    #[cfg(target_family = "wasm")]
    {
        let _ = command;
        None
    }
}

/// Opens a conversation for an agent to render into.
///
/// Returns it along with the task its output belongs to. The task has to come
/// from the conversation rather than being invented, since actions naming an
/// unknown task are rejected and the output silently disappears.
pub(crate) fn open_conversation(
    terminal_surface_id: EntityId,
    ctx: &mut AppContext,
) -> Option<(AIConversationId, TaskId, crate::ai::agent::task::TaskId)> {
    BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
        let conversation_id = history.start_new_conversation(
            terminal_surface_id,
            /*is_autoexecute_override*/ false,
            /*is_viewing_shared_session*/ false,
            // Not a CLI agent transcript: that flag marks a conversation
            // that exists only to anchor a restored terminal snapshot, and it
            // switches the input into a stripped-down mode. This conversation
            // is rendered natively from structured events, so it wants the
            // ordinary agent view.
            /*is_cli_agent_transcript*/
            false,
            ctx,
        );
        let warp_task_id = history
            .conversation(&conversation_id)?
            .get_root_task_id()
            .clone();
        Some((
            conversation_id,
            TaskId(warp_task_id.to_string()),
            warp_task_id,
        ))
    })
}

/// An agent that has been spawned but has no conversation yet.
///
/// Exists so the fallible part of starting a session — spawning the process —
/// can happen outside the model, where a failure can be reported to the user.
pub(crate) struct PendingSession {
    session: Session,
    events: UnboundedReceiver<SessionEvent>,
    /// The message shown as soon as the conversation opens.
    greeting: Vec<warp_multi_agent_api::ClientAction>,
    /// Whether the conversation already has an exchange open for the greeting.
    /// A conversation opened for this agent has one; a forked conversation
    /// does not, and opens its first one when it is first prompted.
    exchange_open: bool,
    /// Which harness this is, and where it was started. Recorded once the
    /// agent names its session, so a later run can continue the same one.
    harness: Harness,
    cwd: std::path::PathBuf,
}

/// A question waiting for the agent to finish its current turn.
struct QueuedPrompt {
    /// What the agent receives.
    text: String,
    /// What the conversation shows as the question.
    shown: String,
    attachments: Vec<PromptAttachment>,
    /// Set when this was a request to change one of the agent's settings —
    /// `/model` and the like — which opens a card rather than being sent.
    setting_category: Option<String>,
}

/// One agent session, bound to the conversation it renders into.
pub(crate) struct AcpSessionModel {
    session: Session,
    conversation_id: AIConversationId,
    /// Identifies this session's output to the conversation. Held for the
    /// session's lifetime so every action lands in the same stream.
    stream_id: ResponseStreamId,
    terminal_surface_id: EntityId,
    /// Opens and closes the exchange each turn renders into. Warp refuses new
    /// input while one is open, so a turn has to be closed when the agent
    /// finishes and a fresh one opened for the next question.
    controller: warpui::ModelHandle<crate::ai::blocklist::BlocklistAIController>,
    /// The task every turn's output belongs to.
    task_id: crate::ai::agent::task::TaskId,
    /// Taken while an event is being awaited and put back afterwards, since
    /// the wait happens off the model thread.
    events: Option<UnboundedReceiver<SessionEvent>>,
    /// The questions shown to the user that the agent is waiting on, by the
    /// id the card was shown with. Kept so an answer reaches the request that
    /// raised it, and a stale one is recognised rather than misrouted.
    pending_questions: HashMap<String, PendingQuestion>,
    /// Whether an exchange is open for a turn that has not reported its end.
    turn_open: bool,
    /// Questions asked while a turn was running, sent as turns end.
    queued_prompts: VecDeque<QueuedPrompt>,
    /// Whether the open exchange holds output the agent produced on its own, after the turn it
    /// was asked for had ended — a background task finishing, say. Nothing reports the end of
    /// such work, so the exchange is closed once the agent has been quiet for a while.
    unsolicited_turn: bool,
    /// Counts the agent's unsolicited output, so a quiet-period close can tell whether more
    /// arrived after it was scheduled.
    unsolicited_generation: u64,
    /// Whether the user stopped the open turn, so it ends as cancelled rather than finished.
    turn_cancelled: bool,
    /// Whether the agent accepts a follow-up into a running turn. One that
    /// does is sent questions asked mid-turn at once rather than after.
    steering: bool,
    /// Prompts sent that the agent has not yet reported the end of. Distinct
    /// from `turn_open`: a settings card holds an exchange open with nothing
    /// running, and a follow-up handed back runs as a prompt of its own.
    prompts_in_flight: usize,
    /// Follow-ups sent into the running turn that the agent has not answered
    /// yet, oldest first, since it answers them in order. Kept so one it hands
    /// back can still be asked.
    pending_steers: VecDeque<QueuedPrompt>,
    /// The objective the agent keeps working toward across turns, as it last
    /// reported it.
    goal: Option<GoalSnapshot>,
    /// What the agent lets be done to its goal at once, as it advertised.
    goal_actions: Vec<String>,
    /// How full the agent's context window is — tokens used and the window's
    /// size — once the agent has reported it.
    context_usage: Option<(u64, u64)>,
    /// Whether the agent has opened its session. Its settings are reported
    /// just before, so until then a request for one cannot be answered yet.
    started: bool,
    /// A setting asked for before the agent had said what its settings are,
    /// by category and as typed. Shown once it has.
    awaiting_settings: Option<(String, String)>,
    /// The id the current turn's messages are stored under. Warp splits a
    /// restored conversation into exchanges by it.
    turn_request_id: String,
    /// What the agent says it answers to. An agent owns its own commands and
    /// settings — its models are not Warp's models — so what a menu offers in
    /// this conversation comes from here rather than from Warp's own lists.
    commands: Vec<AgentCommand>,
    settings: Vec<AgentSetting>,
    /// Which harness is running and where, recorded once it names its session.
    harness: Harness,
    cwd: std::path::PathBuf,
}

impl AcpSessionModel {
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn terminal(&self, id: &str) -> Option<acp_bridge::terminal::TerminalHandle> {
        self.session.terminal(id)
    }

    /// Starts `command` as an agent.
    ///
    /// Spawning the agent can fail — the command may not exist — so it happens
    /// before the model is created, letting the caller report the failure
    /// rather than owning a model with no session behind it.
    ///
    /// `task_id` names the task the agent's output is added to. It has to be a
    /// task the conversation already has, since actions naming an unknown one
    /// are rejected and the output disappears.
    /// `needs_task` is false when the conversation already has a task to
    /// write into, which is what a forked conversation inherits from its
    /// source.
    /// `resume` names a session this agent already has, from an earlier run of
    /// Warp. The conversation it produced is restored from Warp's own storage,
    /// so the agent continues that session rather than replaying it.
    pub(crate) fn spawn_agent(
        launch: &AcpLaunch,
        task_id: TaskId,
        needs_task: bool,
        cwd: std::path::PathBuf,
        resume: Option<String>,
    ) -> anyhow::Result<PendingSession> {
        // The description titles the conversation, so it names the agent
        // rather than the mechanism that started it.
        // A copy already carries the task its source had; creating one again
        // renumbers it out from under the copy, leaving output nowhere to go.
        let greeting = if needs_task {
            vec![acp_bridge::create_task(&task_id, &launch.title)]
        } else {
            Vec::new()
        };
        let (session, events) =
            Session::start(&launch.command, &launch.env, cwd.clone(), task_id, resume)?;
        Ok(PendingSession {
            session,
            events,
            greeting,
            // The callers that ask for a task are the ones that opened a
            // conversation for this agent, and they open its exchange too.
            exchange_open: needs_task,
            harness: launch.harness,
            cwd,
        })
    }

    /// Opens a conversation for a spawned agent and starts rendering into it.
    ///
    /// The conversation is created up front so the agent has somewhere to
    /// render into from its first message.
    /// Renders a spawned agent into an already-open conversation.
    pub(crate) fn new(
        pending: PendingSession,
        conversation_id: AIConversationId,
        stream_id: ResponseStreamId,
        task_id: crate::ai::agent::task::TaskId,
        controller: warpui::ModelHandle<crate::ai::blocklist::BlocklistAIController>,
        terminal_surface_id: EntityId,
        ctx: &mut ModelContext<Self>,
    ) -> Self {
        let mut model = Self {
            session: pending.session,
            conversation_id,
            stream_id,
            terminal_surface_id,
            controller,
            task_id,
            events: Some(pending.events),
            pending_questions: HashMap::new(),
            turn_open: pending.exchange_open,
            queued_prompts: VecDeque::new(),
            unsolicited_turn: false,
            unsolicited_generation: 0,
            turn_cancelled: false,
            steering: false,
            prompts_in_flight: 0,
            pending_steers: VecDeque::new(),
            goal: None,
            goal_actions: Vec::new(),
            context_usage: None,
            started: false,
            awaiting_settings: None,
            turn_request_id: uuid::Uuid::new_v4().to_string(),
            commands: Vec::new(),
            settings: Vec::new(),
            harness: pending.harness,
            cwd: pending.cwd,
        };

        // An agent says nothing until it is asked something, so a conversation
        // opened without this would be blank and give no sign that anything
        // started — which is indistinguishable from nothing having happened.
        model.apply_actions(pending.greeting, ctx);
        model.close_turn(ctx);
        model.pump(ctx);
        model
    }

    /// Sends a prompt to the agent.
    ///
    /// The prompt appears in the conversation as it is sent: the session
    /// renders it before the agent starts answering, so a reader sees the
    /// question above the reply rather than a reply to nothing.
    pub(crate) fn prompt(&mut self, text: String, ctx: &mut ModelContext<Self>) {
        // Pausing or clearing a goal is meant to stop the work it drives, so
        // while that work runs it is sent at once rather than behind it. With
        // nothing running it is an ordinary command: some agents answer the
        // control with a turn of their own, which only a prompt is followed by.
        if self.prompts_in_flight > 0
            && let Some(action) = immediate_goal_action(&text)
            && self.goal_actions.iter().any(|offered| offered == action)
        {
            self.control_goal(action);
            return;
        }
        self.name_after_question(&text, ctx);
        // An agent answers one question at a time. Opening a second exchange
        // now would leave the running turn's output with nowhere to go, and
        // the end of that turn would close the exchange this question was
        // waiting to be answered in.
        self.prompt_shown_as(text.clone(), text, ctx);
    }

    /// Sends a prompt with images or files attached.
    ///
    /// The conversation lists what was attached under the question, since the
    /// attachments themselves are not part of the text it shows.
    pub(crate) fn prompt_with_attachments(
        &mut self,
        text: String,
        attachments: Vec<PromptAttachment>,
        ctx: &mut ModelContext<Self>,
    ) {
        self.name_after_question(&text, ctx);
        let shown = if attachments.is_empty() {
            text.clone()
        } else {
            let names: Vec<&str> = attachments
                .iter()
                .map(|attachment| match attachment {
                    PromptAttachment::Image { name, .. } | PromptAttachment::File { name, .. } => {
                        name.as_str()
                    }
                })
                .collect();
            format!("{text}\n\nAttached: {}", names.join(", "))
        };
        self.queue_or_start(
            QueuedPrompt {
                text,
                shown,
                attachments,
                setting_category: None,
            },
            ctx,
        );
    }

    /// Sends `text` to the agent while the conversation shows `shown` as the
    /// question.
    ///
    /// A fork hands its new agent the whole conversation so far, which is
    /// already on screen above; repeating it as one message would bury the
    /// conversation under a copy of itself.
    pub(crate) fn prompt_shown_as(
        &mut self,
        text: String,
        shown: String,
        ctx: &mut ModelContext<Self>,
    ) {
        self.queue_or_start(
            QueuedPrompt {
                text,
                shown,
                attachments: Vec::new(),
                setting_category: None,
            },
            ctx,
        );
    }

    /// Names a conversation still called after its agent for the question
    /// `text`, so conversations can be told apart in the list.
    ///
    /// Only what the user typed names it: a fork's catch-up prompt is the
    /// application talking, and the agent's own `/` commands say nothing
    /// about what the conversation is for.
    fn name_after_question(&self, text: &str, ctx: &mut ModelContext<Self>) {
        let conversation_id = self.conversation_id;
        let Some(title) = BlocklistAIHistoryModel::as_ref(ctx)
            .conversation(&conversation_id)
            .and_then(|conversation| conversation.title())
            .and_then(|current| title_from_question(&current, text))
        else {
            return;
        };
        BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
            history.apply_conversation_title(conversation_id, title, ctx);
        });
    }

    /// Closes an exchange holding unsolicited output once the agent has produced nothing more
    /// for a few seconds and is not waiting on a card in it.
    fn close_unsolicited_turn_when_quiet(&mut self, ctx: &mut ModelContext<Self>) {
        self.unsolicited_generation += 1;
        let generation = self.unsolicited_generation;
        ctx.spawn(
            async { warpui::r#async::Timer::after(UNSOLICITED_TURN_QUIET).await },
            move |session, _, ctx| {
                // An agent waiting on a permission is quiet too. Closing the exchange then would take
                // the card with it, and the agent would wait for an answer nobody can give.
                if session.unsolicited_turn
                    && session.unsolicited_generation == generation
                    && session.prompts_in_flight == 0
                    && session.pending_questions.is_empty()
                {
                    session.close_turn(ctx);
                    session.start_next_queued_turn(ctx);
                }
            },
        );
    }

    fn queue_or_start(&mut self, prompt: QueuedPrompt, ctx: &mut ModelContext<Self>) {
        // A question asked while the agent finishes something on its own is not waiting on a
        // turn of the user's: that exchange is closed and the question starts its own.
        if self.unsolicited_turn && self.prompts_in_flight == 0 && !self.awaits_permission() {
            self.close_turn(ctx);
        }
        // A command is the agent's to run between turns; sent into one, it
        // would be read as words.
        if self.steering
            && self.prompts_in_flight > 0
            && prompt.setting_category.is_none()
            && !prompt.text.trim_start().starts_with('/')
        {
            self.steer(prompt, ctx);
            return;
        }
        if self.turn_open {
            self.queued_prompts.push_back(prompt);
            return;
        }
        self.start_turn(prompt, ctx);
    }

    /// Opens an exchange showing the question and sends it to the agent.
    fn start_turn(&mut self, prompt: QueuedPrompt, ctx: &mut ModelContext<Self>) {
        let QueuedPrompt {
            text,
            shown,
            attachments,
            ..
        } = prompt;
        log::info!(
            "acp prompt: {shown:?} with {} attachments",
            attachments.len()
        );
        self.open_turn(Some(shown), ctx);
        self.send_prompt(text, attachments);
    }

    fn send_prompt(&mut self, text: String, attachments: Vec<PromptAttachment>) {
        match self
            .session
            .send(SessionCommand::Prompt { text, attachments })
        {
            Ok(()) => self.prompts_in_flight += 1,
            Err(error) => log::warn!("could not send a prompt to the agent session: {error}"),
        }
    }

    /// Sends a question into the turn the agent is running, as a follow-up it
    /// takes into account now rather than after it finishes.
    ///
    /// The exchange is split at the question: the agent's answer so far stays
    /// above it, and everything after renders below it, the way it reads in
    /// the agent's own interface.
    fn steer(&mut self, prompt: QueuedPrompt, ctx: &mut ModelContext<Self>) {
        log::info!("acp steer: {:?}", prompt.shown);
        if let Err(error) = self
            .session
            .steer(prompt.text.clone(), prompt.attachments.clone())
        {
            log::warn!("could not steer the agent session: {error}");
            self.queued_prompts.push_back(prompt);
            return;
        }
        self.close_turn(ctx);
        self.open_turn(Some(prompt.shown.clone()), ctx);
        self.pending_steers.push_back(prompt);
    }

    /// The goal the agent is working toward, if one is set.
    pub(crate) fn goal(&self) -> Option<&GoalSnapshot> {
        self.goal.as_ref()
    }

    /// Pauses a goal being pursued, or resumes a paused one, where the agent
    /// allows it.
    pub(crate) fn toggle_goal(&mut self, ctx: &mut ModelContext<Self>) {
        let Some(goal) = &self.goal else {
            return;
        };
        let offers = |action: &str| self.goal_actions.iter().any(|offered| offered == action);
        match goal.status.as_str() {
            // Pausing only stops the agent from starting another round; the
            // round under way would run to the end. Someone pausing wants the
            // work to stop, so that round is stopped too, and resuming picks
            // the goal up again.
            "active" if offers("pause") => {
                if self.prompts_in_flight > 0 {
                    self.control_goal("pause");
                    self.cancel(ctx);
                } else {
                    self.prompt("/goal pause".to_owned(), ctx);
                }
            }
            // Resuming starts the agent working, so it is a turn of its own
            // and goes the way any command does.
            "paused" if offers("resume") => self.prompt("/goal resume".to_owned(), ctx),
            _ => {}
        }
    }

    /// Whether [`Self::toggle_goal`] can do anything with the current goal.
    pub(crate) fn can_toggle_goal(&self) -> bool {
        let offers = |action: &str| self.goal_actions.iter().any(|offered| offered == action);
        match self.goal.as_ref().map(|goal| goal.status.as_str()) {
            Some("active") => offers("pause"),
            Some("paused") => offers("resume"),
            _ => false,
        }
    }

    fn control_goal(&mut self, action: &str) {
        log::info!("acp goal: {action}");
        if let Err(error) = self.session.control_goal(action) {
            log::warn!("could not {action} the agent's goal: {error}");
        }
    }

    /// Applies the agent's answer to the oldest follow-up still waiting on one.
    fn apply_steer_outcome(&mut self, outcome: SteerOutcome, ctx: &mut ModelContext<Self>) {
        let Some(prompt) = self.pending_steers.pop_front() else {
            log::warn!("the agent answered a follow-up that was never sent: {outcome:?}");
            return;
        };
        match outcome {
            SteerOutcome::Injected => {}
            // The turn ended just before the follow-up reached it. The
            // exchange already shows the question, so it is asked there.
            SteerOutcome::PromptRequired => self.send_prompt(prompt.text, prompt.attachments),
            // The agent took it up in a turn of its own, whose end it never
            // reports, so the exchange ends with the turn it joined.
            SteerOutcome::StartedNewTurn => {
                log::warn!("the agent answered a follow-up in a turn of its own");
            }
            SteerOutcome::Failed(error) => {
                log::warn!("could not steer the agent session: {error}");
                self.queued_prompts.push_back(prompt);
            }
        }
        self.end_turn_if_idle(ctx);
    }

    /// Closes the exchange once nothing the agent was asked is still running
    /// or waiting on an answer, and starts the next question.
    fn end_turn_if_idle(&mut self, ctx: &mut ModelContext<Self>) {
        if self.prompts_in_flight > 0 || !self.pending_steers.is_empty() {
            return;
        }
        // A background subagent can still be waiting on a card after the turn that started it
        // ends. Closing now would take the card with it; the exchange is left to close once the
        // card is answered and the agent goes quiet.
        if self.awaits_permission() {
            self.unsolicited_turn = true;
            return;
        }
        self.close_turn(ctx);
        self.start_next_queued_turn(ctx);
    }

    /// Whether the agent is blocked on a permission card still on screen.
    fn awaits_permission(&self) -> bool {
        self.pending_questions
            .values()
            .any(|question| matches!(question, PendingQuestion::Permission { .. }))
    }

    /// Starts the next queued question, if the user asked one while the agent
    /// was busy.
    fn start_next_queued_turn(&mut self, ctx: &mut ModelContext<Self>) {
        let Some(prompt) = self.queued_prompts.pop_front() else {
            return;
        };
        if let Some(category) = prompt.setting_category.clone() {
            if !self.ask_setting(&category, prompt.text.clone(), ctx) {
                self.prompt(prompt.text, ctx);
            }
            return;
        }
        self.start_turn(prompt, ctx);
    }

    /// Starts an exchange for the turn that is about to run.
    fn open_turn(&mut self, prompt: Option<String>, ctx: &mut ModelContext<Self>) {
        // A fresh stream per turn: reusing one would append this turn's output
        // to the exchange the previous turn already closed.
        self.stream_id = ResponseStreamId::for_acp_session();
        self.turn_request_id = uuid::Uuid::new_v4().to_string();
        self.turn_cancelled = false;
        let conversation_id = self.conversation_id;
        // Read the task now for the same reason output does: a conversation
        // restored into a pane renumbers the task this session started with.
        let Some(task_id) = BlocklistAIHistoryModel::as_ref(ctx)
            .conversation(&conversation_id)
            .map(|conversation| conversation.get_root_task_id().clone())
        else {
            log::warn!("no conversation to open a turn in for {conversation_id:?}");
            return;
        };
        let stream_id = self.stream_id.clone();
        self.controller.update(ctx, |controller, ctx| {
            controller.open_acp_exchange(
                conversation_id,
                task_id.clone(),
                stream_id,
                prompt.clone(),
                ctx,
            );
        });
        self.turn_open = true;

        // The exchange shows the question but does not keep it: only a task's
        // messages are written to disk, and a conversation whose root task
        // holds no question is dropped on the next launch for having no
        // initial query. Recording it after the exchange is open puts it in
        // the turn it belongs to.
        if let Some(prompt) = prompt {
            let actions = acp_bridge::user_query(&TaskId(task_id.to_string()), &prompt);
            self.apply_actions(actions, ctx);
        }
    }

    /// Ends the current exchange so the conversation can accept input again.
    fn close_turn(&mut self, ctx: &mut ModelContext<Self>) {
        // Closing an exchange that was never opened is reported as a missing
        // request, which is noise rather than a problem: a session attached to
        // a conversation that already has its messages has no turn to end.
        self.unsolicited_turn = false;
        if !self.turn_open {
            return;
        }
        self.turn_open = false;
        let conversation_id = self.conversation_id;
        let stream_id = self.stream_id.clone();
        let cancelled = std::mem::take(&mut self.turn_cancelled);
        self.controller.update(ctx, |controller, ctx| {
            // A stopped turn ends the way a stopped native request does, so the conversation
            // reads as cancelled rather than as having finished.
            if cancelled {
                controller.cancel_external_harness_turn(
                    &stream_id,
                    CancellationReason::ManuallyCancelled,
                    ctx,
                );
            } else {
                controller.close_acp_exchange(conversation_id, &stream_id, ctx);
            }
        });
    }

    /// Moves the session to the pane now showing its conversation.
    ///
    /// A session outlives the pane it started in: closing a window leaves the
    /// agent running, and its conversation is restored into a new pane. Left
    /// pointing at the old one, the cards it shows land where nobody can
    /// answer them, and the turn waiting on them blocks everything after.
    pub(crate) fn rebind(
        &mut self,
        controller: warpui::ModelHandle<crate::ai::blocklist::BlocklistAIController>,
        terminal_surface_id: EntityId,
        ctx: &mut ModelContext<Self>,
    ) {
        if self.terminal_surface_id == terminal_surface_id {
            return;
        }
        log::info!(
            "acp session for {:?} moved to a new pane",
            self.conversation_id
        );
        // Questions shown in the old pane cannot be answered from the new one.
        // A permission the agent is waiting on is refused rather than left to
        // hang its turn; a setting is simply asked again when wanted.
        for (question_id, question) in self.pending_questions.drain() {
            if let PendingQuestion::Permission { .. } = question {
                let _ = self.session.send(SessionCommand::AnswerPermission {
                    question_id,
                    chosen_index: usize::MAX,
                });
            }
        }
        self.close_turn(ctx);
        self.controller = controller;
        self.terminal_surface_id = terminal_surface_id;
        // Output still to come from a running prompt opens a turn in the new
        // pane as it arrives.
        if self.prompts_in_flight == 0 {
            self.start_next_queued_turn(ctx);
        }
        self.announce_change(ctx);
    }

    /// Hands the user's answer to a question back to the agent.
    ///
    /// `answers` is what Warp recorded for the card; an empty one means the
    /// card was dismissed. A question this session does not have pending is
    /// ignored rather than applied to whichever request came next.
    pub(crate) fn answer_question(
        &mut self,
        question_id: &str,
        answers: &[AskUserQuestionAnswerItem],
        ctx: &mut ModelContext<Self>,
    ) {
        // The answer arrives from inside the controller's own update, and
        // acting on it reaches back into the controller to close the turn.
        // Doing that now would update the controller from within itself, so
        // it waits until the controller is done.
        let question_id = question_id.to_owned();
        let answers = answers.to_vec();
        ctx.spawn(async {}, move |session, (), ctx| {
            session.apply_answer(&question_id, &answers, ctx);
        });
    }

    fn apply_answer(
        &mut self,
        question_id: &str,
        answers: &[AskUserQuestionAnswerItem],
        ctx: &mut ModelContext<Self>,
    ) {
        let Some(pending) = self.pending_questions.remove(question_id) else {
            log::info!("acp answer for a question no longer pending: {question_id}");
            return;
        };
        log::info!("acp question answered: {question_id}");
        let chosen = answers.iter().find_map(|answer| match answer {
            AskUserQuestionAnswerItem::Answered {
                question_id: answered,
                selected_options,
                ..
            } if answered == question_id => selected_options.first().cloned(),
            _ => None,
        });

        match pending {
            PendingQuestion::Permission { option_labels } => {
                // An answer that is not one of the options shown cancels the
                // request: granting something else would be granting a
                // permission the user did not choose.
                let chosen_index = chosen
                    .and_then(|label| option_labels.iter().position(|shown| *shown == label))
                    .unwrap_or(usize::MAX);
                if let Err(error) = self.session.send(SessionCommand::AnswerPermission {
                    question_id: question_id.to_owned(),
                    chosen_index,
                }) {
                    log::warn!("could not answer the agent's permission request: {error}");
                }
                if self.unsolicited_turn {
                    // Someone who asked something while the card waited has waited long enough.
                    if self.prompts_in_flight == 0
                        && !self.awaits_permission()
                        && !self.queued_prompts.is_empty()
                    {
                        self.close_turn(ctx);
                        self.start_next_queued_turn(ctx);
                    } else {
                        self.close_unsolicited_turn_when_quiet(ctx);
                    }
                }
            }
            PendingQuestion::Setting {
                setting_id,
                setting_name,
                choices,
            } => {
                if let Some((value, name)) = chosen.and_then(|label| {
                    choices
                        .iter()
                        .find(|(_, _, shown)| *shown == label)
                        .map(|(value, name, _)| (value.clone(), name.clone()))
                }) {
                    self.set_setting(setting_id, value, ctx);
                    let task_id = self.current_task_id(ctx);
                    if let Some(task_id) = task_id {
                        let actions = acp_bridge::status_message(
                            &task_id,
                            &format!("{setting_name}: {name}"),
                        );
                        self.apply_actions(actions, ctx);
                    }
                }
                // A setting is changed outside of any turn the agent runs, so
                // the exchange opened to ask is closed here once it is answered.
                if self.awaits_permission() {
                    self.unsolicited_turn = true;
                } else {
                    self.close_turn(ctx);
                    self.start_next_queued_turn(ctx);
                }
            }
        }
    }

    /// Shows a card for one of the agent's settings, if it has one in
    /// `category`. Returns false when it does not, so the caller can treat
    /// the input as something else.
    pub(crate) fn ask_setting(
        &mut self,
        category: &str,
        typed: String,
        ctx: &mut ModelContext<Self>,
    ) -> bool {
        // An agent that is still starting has not said what its settings
        // are. Sending the command as text in the meantime would ask the agent
        // something it answers as a question, not show its choices.
        if !self.started && self.settings.is_empty() {
            self.awaiting_settings = Some((category.to_owned(), typed));
            return true;
        }
        let Some(setting) = self.settings_in(category).next().cloned() else {
            return false;
        };
        if self.turn_open {
            // A card in the middle of the agent's answer would sit among its
            // output and be easy to miss, so this waits like a question would.
            self.queued_prompts.push_back(QueuedPrompt {
                text: typed.clone(),
                shown: typed,
                attachments: Vec::new(),
                setting_category: Some(category.to_owned()),
            });
            return true;
        }

        self.open_turn(Some(typed), ctx);
        let Some(task_id) = self.current_task_id(ctx) else {
            self.close_turn(ctx);
            return true;
        };
        let question_id = format!("acp-setting-{}", uuid::Uuid::new_v4());
        let actions = acp_bridge::setting_question(&task_id, &question_id, &setting);
        self.apply_actions(actions, ctx);
        self.pending_questions.insert(
            question_id.clone(),
            PendingQuestion::Setting {
                setting_id: setting.id.clone(),
                setting_name: setting.name.clone(),
                choices: setting
                    .choices
                    .iter()
                    .zip(acp_bridge::setting_choice_labels(&setting))
                    .map(|(choice, label)| (choice.value.clone(), choice.name.clone(), label))
                    .collect(),
            },
        );
        self.make_answerable(&question_id, ctx);
        true
    }

    /// Lets the user answer a question as soon as it is shown.
    fn make_answerable(&mut self, question_id: &str, ctx: &mut ModelContext<Self>) {
        let conversation_id = self.conversation_id;
        let stream_id = self.stream_id.clone();
        self.controller.update(ctx, |controller, ctx| {
            controller.queue_acp_question(conversation_id, &stream_id, question_id, ctx);
        });
    }

    /// The task output currently renders into.
    fn current_task_id(&self, ctx: &ModelContext<Self>) -> Option<TaskId> {
        BlocklistAIHistoryModel::as_ref(ctx)
            .conversation(&self.conversation_id)
            .map(|conversation| TaskId(conversation.get_root_task_id().to_string()))
    }

    /// The conversation this session renders into.
    pub(crate) fn conversation_id(&self) -> AIConversationId {
        self.conversation_id
    }

    /// The harness this session runs.
    pub(crate) fn harness(&self) -> Harness {
        self.harness
    }

    /// What the `/` menu offers in this conversation, as name and description.
    ///
    /// The agent's settings come first, since choosing a model or mode is the
    /// most common thing to reach for, and their description shows what is
    /// chosen now. The agent's own commands follow, minus any it reported
    /// under a name a setting already uses, so the same name is not listed
    /// twice with two different meanings.
    pub(crate) fn menu_entries(&self) -> Vec<(String, String)> {
        let mut entries = Vec::new();
        for (command, category) in [
            ("model", "model"),
            ("mode", "mode"),
            ("effort", "thought_level"),
        ] {
            if let Some(setting) = self.settings_in(category).next() {
                let current = setting
                    .choices
                    .iter()
                    .find(|choice| choice.value == setting.current_value)
                    .map(|choice| choice.name.as_str())
                    .unwrap_or(setting.current_value.as_str());
                entries.push((command.to_owned(), format!("{} · {current}", setting.name)));
            }
        }
        let skill_count = self.skills().len();
        if skill_count > 0 {
            entries.push((
                SKILLS_COMMAND.to_owned(),
                format!("列出 {skill_count} 个 skills"),
            ));
        }
        let taken: Vec<String> = entries.iter().map(|(name, _)| name.clone()).collect();
        entries.extend(
            self.commands
                .iter()
                .filter(|command| !taken.contains(&command.name))
                .map(|command| (command.name.clone(), command.description.clone())),
        );
        entries
    }

    /// The agent's skills, as name and description, among the commands it reports.
    ///
    /// The protocol does not say which commands are skills. Codex names its skills with a `$`;
    /// Claude Code reports them beside its own commands, so those are left out by name.
    pub(crate) fn skills(&self) -> Vec<(String, String)> {
        self.commands
            .iter()
            .filter(|command| is_skill_command(self.harness, &command.name))
            .map(|command| (command.name.clone(), command.description.clone()))
            .collect()
    }

    /// The commands this agent answers to.
    pub(crate) fn commands(&self) -> &[AgentCommand] {
        &self.commands
    }

    /// The settings this agent exposes, in the category asked for — "model",
    /// "mode", "thought_level" and so on, as the agent classified them.
    pub(crate) fn settings_in(&self, category: &str) -> impl Iterator<Item = &AgentSetting> {
        self.settings
            .iter()
            .filter(move |setting| setting.category == category)
    }

    /// Changes one of the agent's settings.
    pub(crate) fn set_setting(&mut self, id: String, value: String, ctx: &mut ModelContext<Self>) {
        // Not changed here: the agent reports what it set, which may differ
        // from what was asked, and that report is what is shown.
        log::info!("acp set setting {id} = {value}");
        if let Err(error) = self.session.send(SessionCommand::SetSetting { id, value }) {
            log::warn!("could not change the agent's setting: {error}");
        }
        self.announce_change(ctx);
    }

    /// Whether the agent is in the middle of a turn.
    pub(crate) fn is_turn_running(&self) -> bool {
        self.turn_open
    }

    /// Stops the turn the agent is running.
    ///
    /// A permission question still on screen is answered as cancelled — the
    /// protocol requires one, and the agent would otherwise wait on it — and
    /// questions asked while the agent was busy are dropped, since stopping
    /// is a request for the agent to do nothing more.
    pub(crate) fn cancel(&mut self, ctx: &mut ModelContext<Self>) {
        self.queued_prompts.clear();
        // An agent that ignores the cancel may never answer the follow-ups either, and the turn
        // cannot close while it waits on one.
        self.pending_steers.clear();
        self.turn_cancelled = self.turn_open;
        for (question_id, question) in self.pending_questions.drain() {
            if let PendingQuestion::Permission { .. } = question {
                let _ = self.session.send(SessionCommand::AnswerPermission {
                    question_id,
                    chosen_index: usize::MAX,
                });
            }
        }
        if let Err(error) = self.session.cancel() {
            log::warn!("could not stop the agent: {error}");
        }
        log::info!("acp turn cancelled");

        // A turn opened only to show a setting has no prompt whose end would close it, and the
        // question that would have closed it on being answered was just dropped. Left open, the
        // conversation stays blocked and every further ctrl-c lands here again. Closing it reaches
        // into the controller, which may be the caller, so it waits until that update is done.
        ctx.spawn(async {}, |session, (), ctx| session.end_turn_if_idle(ctx));
    }

    /// Lets views showing this agent's state, such as the footer's model chip,
    /// catch up with it.
    fn announce_change(&self, ctx: &mut ModelContext<Self>) {
        let conversation_id = self.conversation_id;
        crate::ai::acp_sessions::AcpSessions::handle(ctx).update(ctx, |sessions, ctx| {
            sessions.changed(conversation_id, ctx);
        });
    }

    /// The agent's permission mode and the name of its current value, as the
    /// agent reports them.
    pub(crate) fn current_mode_name(&self) -> Option<String> {
        let setting = self.settings_in("mode").next()?;
        Some(
            setting
                .choices
                .iter()
                .find(|choice| choice.value == setting.current_value)
                .map(|choice| choice.name.clone())
                .unwrap_or_else(|| setting.current_value.clone()),
        )
    }

    /// Moves the agent to its next permission mode, in the order it lists
    /// them, as shift+tab does in the agent's own terminal interface.
    /// Returns the new mode's name.
    pub(crate) fn cycle_mode(&mut self, ctx: &mut ModelContext<Self>) -> Option<String> {
        let setting = self.settings_in("mode").next()?;
        if setting.choices.is_empty() {
            return None;
        }
        let current = setting
            .choices
            .iter()
            .position(|choice| choice.value == setting.current_value)
            .unwrap_or(0);
        let next = &setting.choices[(current + 1) % setting.choices.len()];
        let (id, value, name) = (setting.id.clone(), next.value.clone(), next.name.clone());
        self.set_setting(id, value, ctx);
        Some(name)
    }

    /// The share of the agent's context window in use, from 0 to 1, once the
    /// agent has reported it.
    pub(crate) fn context_window_usage(&self) -> Option<f32> {
        let (used, size) = self.context_usage?;
        (size > 0).then(|| (used as f32 / size as f32).clamp(0., 1.))
    }

    /// The name of the model the agent is using, as the agent calls it.
    pub(crate) fn current_model_name(&self) -> Option<String> {
        let setting = self.settings_in("model").next()?;
        Some(
            setting
                .choices
                .iter()
                .find(|choice| choice.value == setting.current_value)
                .map(|choice| choice.name.clone())
                .unwrap_or_else(|| setting.current_value.clone()),
        )
    }

    /// Records the session so a later run of Warp can continue it.
    ///
    /// Warp restores the conversation from its own storage on the next launch,
    /// but the agent that produced it is gone by then. Without this the
    /// conversation would come back readable and dead.
    fn remember_session(&self, session_id: String) {
        crate::ai::acp_session_store::remember(
            self.conversation_id,
            crate::ai::acp_session_store::AcpSessionRecord {
                harness: harness_name(self.harness),
                session_id,
                cwd: self.cwd.clone(),
            },
        );
    }

    /// Waits for the next session event, then applies it and waits again.
    ///
    /// The session's channel is drained one event at a time because the model
    /// thread can only be reached from a spawned task's completion. Each
    /// event schedules the next wait, so the loop runs for as long as the
    /// session does.
    fn pump(&mut self, ctx: &mut ModelContext<Self>) {
        let Some(mut events) = self.events.take() else {
            // A wait is already in flight; it will schedule the next one.
            return;
        };

        ctx.spawn(
            async move {
                let event = events.recv().await;
                (events, event)
            },
            move |model, (events, event), ctx| {
                model.events = Some(events);
                match event {
                    Some(event) => {
                        model.apply(event, ctx);
                        model.pump(ctx);
                    }
                    // The sender is gone, which means the session ended
                    // without reporting why. Nothing further will arrive.
                    None => model.events = None,
                }
            },
        );
    }

    /// Applies one session event to the conversation.
    fn apply(&mut self, event: SessionEvent, ctx: &mut ModelContext<Self>) {
        match event {
            // Output arrives a few characters at a time, so logging each one
            // at a level that is on by default buries everything else.
            SessionEvent::Actions(actions) => {
                log::trace!("acp session actions: {actions:?}");
                // Output with no turn open would be refused by the conversation and lost, and
                // leave it in a state it does not recover from; it gets an exchange of its own.
                if !self.turn_open {
                    log::info!("acp agent output arrived with no turn open; opening one for it");
                    self.open_turn(None, ctx);
                    self.unsolicited_turn = true;
                }
                if self.unsolicited_turn {
                    self.close_unsolicited_turn_when_quiet(ctx);
                }
                self.apply_actions(actions, ctx)
            }
            SessionEvent::PermissionRequested {
                question_id,
                actions,
                option_labels,
            } => {
                log::info!(
                    "acp session asked for permission: {question_id} (turn open: {})",
                    self.turn_open
                );
                // Whether to ask is the agent's to decide, by the permission
                // mode it is in; a request that arrives is one it wants
                // answered.
                // A background subagent can ask after the turn that started it has ended. With no
                // turn open the dialog would be refused and lost, and the subagent would wait on
                // an answer nobody can give.
                if !self.turn_open {
                    log::info!("acp permission request arrived with no turn open; opening one");
                    self.open_turn(None, ctx);
                    self.unsolicited_turn = true;
                }
                // Render the dialog first so the user can see what they are
                // being asked before the answer is expected.
                self.apply_actions(actions, ctx);
                self.pending_questions.insert(
                    question_id.clone(),
                    PendingQuestion::Permission { option_labels },
                );
                self.make_answerable(&question_id, ctx);
            }
            SessionEvent::PromptFailed { error } => {
                log::warn!("acp prompt failed: {error}");
                if let Some(task_id) = self.current_task_id(ctx) {
                    let actions = acp_bridge::status_message(
                        &task_id,
                        &format!("The agent could not answer: {error}"),
                    );
                    self.apply_actions(actions, ctx);
                }
            }
            SessionEvent::SettingFailed { error } => {
                log::warn!("acp {error}");
                if let Some(task_id) = self.current_task_id(ctx) {
                    let actions = acp_bridge::status_message(
                        &task_id,
                        &format!("The agent did not accept the change: {error}"),
                    );
                    self.apply_actions(actions, ctx);
                }
            }
            SessionEvent::UsageUpdated { used, size } => {
                self.context_usage = Some((used, size));
                self.announce_change(ctx);
            }
            SessionEvent::CommandsAvailable { commands } => {
                self.commands = commands;
            }
            SessionEvent::SettingsAvailable { settings } => {
                log::info!(
                    "acp settings: {}",
                    settings
                        .iter()
                        .map(|setting| format!("{}={}", setting.id, setting.current_value))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                self.settings = settings;
                self.announce_change(ctx);
            }
            SessionEvent::Started {
                session_id,
                steering,
                goal_actions,
                resume_failure,
            } => {
                log::info!(
                    "acp session started: {session_id} (steering: {steering}, goal: {goal_actions:?})"
                );
                if let Some(reason) = resume_failure {
                    log::warn!("acp session could not be resumed, started a new one: {reason}");
                    if let Some(task_id) = self.current_task_id(ctx) {
                        let actions = acp_bridge::status_message(
                            &task_id,
                            "The earlier session could not be resumed, so this is a new one: \
                             the agent doesn't remember the conversation above.",
                        );
                        self.apply_actions(actions, ctx);
                    }
                }
                self.steering = steering;
                self.goal_actions = goal_actions;
                self.remember_session(session_id);
                self.started = true;
                if let Some((category, typed)) = self.awaiting_settings.take()
                    && !self.ask_setting(&category, typed.clone(), ctx)
                {
                    self.prompt(typed, ctx);
                }
            }
            SessionEvent::TurnEnded => {
                log::info!("acp session turn ended");
                self.prompts_in_flight = self.prompts_in_flight.saturating_sub(1);
                self.end_turn_if_idle(ctx);
            }
            SessionEvent::GoalChanged { goal } => {
                log::info!("acp goal changed: {goal:?}");
                // A goal says what the conversation is for better than the
                // `/goal` command that set it, which names nothing.
                if let Some(goal) = &goal {
                    let objective = goal.objective.clone();
                    self.name_after_question(&objective, ctx);
                }
                self.goal = goal;
                self.announce_change(ctx);
            }
            SessionEvent::GoalControlFailed { error } => {
                log::warn!("{error}");
            }
            SessionEvent::Steered { outcome } => {
                log::info!("acp steer answered: {outcome:?}");
                self.apply_steer_outcome(outcome, ctx);
            }
            SessionEvent::Closed { error } => {
                if let Some(error) = error {
                    log::warn!("the agent session ended in failure: {error}");
                    // Otherwise the conversation just goes quiet, and every later question
                    // waits on an agent that is gone.
                    if let Some(task_id) = self.current_task_id(ctx) {
                        let hint = (!self.started)
                            .then(|| startup_hint(self.harness, &error))
                            .flatten()
                            .map(|hint| format!("\n\n{hint}"))
                            .unwrap_or_default();
                        let actions = acp_bridge::status_message(
                            &task_id,
                            &format!("The agent session ended: {error}{hint}"),
                        );
                        self.apply_actions(actions, ctx);
                    }
                }
                // Nothing will answer what is still waiting, and the exchange
                // the last turn opened would otherwise keep the input blocked.
                self.queued_prompts.clear();
                self.pending_steers.clear();
                self.prompts_in_flight = 0;
                self.close_turn(ctx);
                self.events = None;
            }
        }
    }

    /// Hands translated actions to the conversation.
    fn apply_actions(
        &mut self,
        actions: Vec<warp_multi_agent_api::ClientAction>,
        ctx: &mut ModelContext<Self>,
    ) {
        let conversation_id = self.conversation_id;
        let stream_id = self.stream_id.clone();
        let terminal_surface_id = self.terminal_surface_id;

        // A conversation renumbers its tasks as it is restored into a pane, so
        // the task this session started with may no longer be the one it has.
        // Asking now, rather than remembering, keeps output going where the
        // conversation currently expects it.
        let Some(task_id) = BlocklistAIHistoryModel::as_ref(ctx)
            .conversation(&conversation_id)
            .map(|conversation| TaskId(conversation.get_root_task_id().to_string()))
        else {
            log::warn!("no conversation to render {conversation_id:?} into");
            return;
        };
        let mut actions = actions;
        let now = std::time::SystemTime::now();
        for action in &mut actions {
            acp_bridge::retarget_action(action, &task_id);
            acp_bridge::stamp_request_id(action, &self.turn_request_id);
            acp_bridge::stamp_time(action, now);
        }

        // The agent runs its own tools, so Warp's action queue never sees them
        // and draws a finished call as cancelled. Each result the agent
        // reports is recorded there too, which is where a card reads its
        // status from.
        let tool_results: Vec<_> = actions
            .iter()
            .filter_map(|action| match &action.action {
                Some(warp_multi_agent_api::client_action::Action::AddMessagesToTask(add)) => {
                    Some(add.messages.iter())
                }
                _ => None,
            })
            .flatten()
            .filter_map(|message| match &message.message {
                Some(warp_multi_agent_api::message::Message::ToolCallResult(result)) => {
                    Some(result.clone())
                }
                _ => None,
            })
            .collect();

        let result = BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
            history.apply_client_actions(
                &stream_id,
                actions,
                conversation_id,
                terminal_surface_id,
                // Nothing translated from ACP carries a skill reference, so
                // there is no path for Warp to resolve. Claiming a local
                // origin would assert a filesystem identity for skills that
                // belong to the agent's own configuration, not Warp's.
                &SkillPathOrigin::Unavailable,
                ctx,
            )
        });

        if let Err(error) = result {
            log::warn!("could not apply agent output to the conversation: {error}");
        }

        if !tool_results.is_empty() {
            let task_id = crate::ai::agent::task::TaskId::new(task_id.0.clone());
            self.controller.update(ctx, |controller, ctx| {
                for tool_result in &tool_results {
                    controller.record_acp_tool_result(&task_id, tool_result, ctx);
                }
            });
        }
    }
}

impl Entity for AcpSessionModel {
    type Event = ();
}

/// A question shown to the user, and what an answer to it means.
enum PendingQuestion {
    /// The agent is blocked on a permission decision.
    Permission { option_labels: Vec<String> },
    /// The user is choosing a value for one of the agent's settings. Each
    /// choice is kept as the value the agent knows it by, its name, and the
    /// label it was shown with.
    Setting {
        setting_id: String,
        setting_name: String,
        choices: Vec<(String, String, String)>,
    },
}
