//! Runs a real ACP agent through the session driver and prints what the UI
//! would receive.
//!
//! [`crate::session::Session`] is what Warp will drive: it owns the agent's
//! runtime, keeps prompts and permission answers flowing over channels, and
//! hands back actions that are ready to apply. This exercises that path
//! end-to-end, which the unit tests cannot — they never start a process.
//!
//! ```text
//! cargo run -p acp_bridge --bin acp-session -- \
//!   --command ./node_modules/.bin/codex-acp \
//!   "run echo hello"
//! ```

use acp_bridge::session::{Session, SessionCommand, SessionEvent};
use acp_bridge::{TaskId, describe_action};
use clap::Parser;

#[derive(Parser)]
#[command(name = "acp-session")]
#[command(about = "Drive an ACP agent through the session bridge")]
struct Cli {
    /// Command that starts the agent.
    #[arg(short, long)]
    command: String,

    /// Prompt to send once the session is open. Repeat to send several in
    /// turn, which is how a multi-turn conversation is checked.
    prompt: Vec<String>,

    /// Which option to pick when the agent asks permission.
    #[arg(long, default_value_t = 0)]
    answer: usize,

    /// Continue the agent's own session with this id instead of opening one.
    #[arg(long)]
    resume: Option<String>,

    /// Ask the agent to stop this many seconds after the first prompt, which
    /// is how stopping a turn mid-way is checked.
    #[arg(long)]
    cancel_after: Option<u64>,

    /// Change one of the agent's settings before the first prompt, given as
    /// `id=value` — `mode=auto`, for one.
    #[arg(long)]
    set: Vec<String>,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    eprintln!("▸ starting {}", cli.command);
    let (session, mut events) = Session::start(
        &cli.command,
        &[],
        std::env::current_dir()?,
        TaskId("session-task".to_owned()),
        cli.resume,
    )?;

    for setting in &cli.set {
        let Some((id, value)) = setting.split_once('=') else {
            anyhow::bail!("--set takes id=value, not {setting}");
        };
        session.send(SessionCommand::SetSetting {
            id: id.to_owned(),
            value: value.to_owned(),
        })?;
    }

    let mut prompts = cli.prompt.into_iter();
    let Some(first) = prompts.next() else {
        anyhow::bail!("give at least one prompt to send");
    };
    session.send(SessionCommand::Prompt {
        text: first,
        attachments: Vec::new(),
    })?;
    let session = std::sync::Arc::new(session);
    if let Some(seconds) = cli.cancel_after {
        let session = std::sync::Arc::clone(&session);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(seconds));
            eprintln!("▸ cancelling");
            let _ = session.cancel();
        });
    }

    // The session runs on its own runtime, so this thread only has to drain
    // events — exactly what the UI thread will do.
    while let Some(event) = events.blocking_recv() {
        match event {
            SessionEvent::Actions(actions) => {
                for action in &actions {
                    println!("{}", describe_action(action));
                }
            }
            SessionEvent::CommandsAvailable { commands } => {
                eprintln!("▸ {} commands available", commands.len());
            }
            SessionEvent::SettingsAvailable { settings } => {
                for setting in &settings {
                    eprintln!(
                        "▸ [{}] {} = {} ({} choices)",
                        setting.category,
                        setting.name,
                        setting.current_value,
                        setting.choices.len()
                    );
                    for choice in &setting.choices {
                        eprintln!("      {} — {}", choice.value, choice.name);
                    }
                }
            }
            SessionEvent::SettingFailed { error } => {
                eprintln!("▸ setting refused: {error}");
            }
            SessionEvent::UsageUpdated { used, size } => {
                eprintln!("▸ context {used}/{size}");
            }
            SessionEvent::Started {
                session_id,
                steering,
                goal_actions,
                resume_failure,
            } => {
                eprintln!("▸ session {session_id} (steering: {steering}, goal: {goal_actions:?})");
                if let Some(reason) = resume_failure {
                    eprintln!("▸ could not resume, started a new session: {reason}");
                }
            }
            SessionEvent::GoalChanged { goal } => {
                eprintln!("▸ goal: {goal:?}");
            }
            SessionEvent::GoalControlFailed { error } => {
                eprintln!("▸ goal control failed: {error}");
            }
            SessionEvent::PromptFailed { error } => {
                eprintln!("▸ prompt failed: {error}");
            }
            SessionEvent::Steered { outcome } => {
                eprintln!("▸ steered: {outcome:?}");
            }
            SessionEvent::PermissionRequested {
                question_id,
                actions,
                option_labels,
            } => {
                for action in &actions {
                    println!("{}", describe_action(action));
                }
                eprintln!("▸ options: {option_labels:?}");
                eprintln!("▸ answering permission with option {}", cli.answer);
                session.send(SessionCommand::AnswerPermission {
                    question_id,
                    chosen_index: cli.answer,
                })?;
            }
            SessionEvent::TurnEnded => {
                eprintln!("▸ turn ended");
                match prompts.next() {
                    // Sending the next prompt on the same session is what
                    // shows whether the agent carries context between turns.
                    Some(next) => session.send(SessionCommand::Prompt {
                        text: next,
                        attachments: Vec::new(),
                    })?,
                    None => break,
                }
            }
            SessionEvent::Closed { error } => {
                match error {
                    Some(error) => eprintln!("▸ session failed: {error}"),
                    None => eprintln!("▸ session closed"),
                }
                break;
            }
        }
    }

    Ok(())
}
