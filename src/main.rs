//! Anvil — an ACP client probe.
//!
//! Anvil's goal is a terminal where the agent UI is native but the harness is
//! pluggable: Claude Code, Codex, opencode and anything else that speaks the
//! Agent Client Protocol should drive the same conversation view.
//!
//! Before any of that UI exists, one question has to be answered empirically:
//! does ACP actually carry the events a rich agent UI needs? The protocol
//! defines a generous vocabulary, but a vocabulary is not traffic. This binary
//! connects to a real agent, runs one prompt, and reports which parts of that
//! vocabulary the agent exercised.

mod recorder;

use std::str::FromStr;
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    ContentBlock, InitializeRequest, NewSessionRequest, PromptRequest, RequestPermissionOutcome,
    RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome,
    SessionNotification, SessionUpdate, TextContent,
};
use agent_client_protocol::{AcpAgent, Agent, ConnectionTo};
use clap::Parser;

use recorder::{Recorder, Surface};

#[derive(Parser)]
#[command(name = "anvil")]
#[command(about = "Probe an ACP agent and report which protocol surfaces it uses")]
struct Cli {
    /// Command that starts the agent, e.g. "npx @zed-industries/claude-code-acp".
    #[arg(short, long)]
    command: String,

    /// Prompt to send once the session is open.
    prompt: String,

    /// Print every update in full rather than only tallying it.
    #[arg(short, long)]
    verbose: bool,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let recorder = Arc::new(Mutex::new(Recorder::new()));

    eprintln!("▸ spawning agent: {}", cli.command);
    let agent = AcpAgent::from_str(&cli.command)?;

    let notification_recorder = Arc::clone(&recorder);
    let permission_recorder = Arc::clone(&recorder);
    let session_recorder = Arc::clone(&recorder);
    let verbose = cli.verbose;

    let outcome = agent_client_protocol::Client
        .builder()
        .name("anvil")
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                if verbose {
                    eprintln!("{:#?}", notification.update);
                }
                let mut recorder = notification_recorder
                    .lock()
                    .expect("recorder mutex poisoned by a panicking handler");
                classify(&notification.update, &mut recorder);
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, _connection| {
                permission_recorder
                    .lock()
                    .expect("recorder mutex poisoned by a panicking handler")
                    .record(Surface::PermissionRequest);

                // A permission prompt is exactly the kind of structured UI this
                // probe exists to find, so report it prominently even when not
                // running verbose.
                eprintln!(
                    "▸ permission requested — {} option(s): {}",
                    request.options.len(),
                    request
                        .options
                        .iter()
                        .map(|option| option.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );

                // Auto-approve so an unattended probe run completes. Anvil
                // proper will surface these to the user instead.
                match request.options.first() {
                    Some(option) => responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                            option.option_id.clone(),
                        )),
                    )),
                    None => responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Cancelled,
                    )),
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, |connection: ConnectionTo<Agent>| async move {
            let init = connection
                .send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            eprintln!("▸ initialized: {:?}", init.agent_info);

            if let Some(info) = &init.agent_info {
                session_recorder
                    .lock()
                    .expect("recorder mutex poisoned by a panicking handler")
                    .set_agent(format!("{} {}", info.name, info.version));
            }

            let cwd = std::env::current_dir().map_err(|error| {
                agent_client_protocol::Error::internal_error()
                    .data(format!("could not resolve the working directory: {error}"))
            })?;
            let session = connection
                .send_request(NewSessionRequest::new(cwd))
                .block_task()
                .await?;
            eprintln!("▸ session open");

            eprintln!("▸ prompt: {:?}\n", cli.prompt);
            let response = connection
                .send_request(PromptRequest::new(
                    session.session_id,
                    vec![ContentBlock::Text(TextContent::new(cli.prompt))],
                ))
                .block_task()
                .await?;

            Ok(response.stop_reason)
        })
        .await;

    // Report whatever was captured even when the run failed partway: a probe
    // that dies mid-prompt still tells us which surfaces appeared first.
    let recorder = recorder
        .lock()
        .expect("recorder mutex poisoned by a panicking handler");
    eprint!("{}", recorder.report());

    match outcome {
        Ok(stop_reason) => {
            eprintln!("\n▸ stop reason: {stop_reason:?}");
            Ok(())
        }
        Err(error) => {
            if recorder.is_empty() {
                eprintln!("\n▸ no surfaces observed before the run failed");
            }
            Err(error.into())
        }
    }
}

/// Maps a session update onto the surface it would drive in Anvil's UI.
fn classify(update: &SessionUpdate, recorder: &mut Recorder) {
    let surface = match update {
        SessionUpdate::UserMessageChunk(_) => Surface::UserMessage,
        SessionUpdate::AgentMessageChunk(_) => Surface::AgentMessage,
        SessionUpdate::AgentThoughtChunk(_) => Surface::AgentThought,
        SessionUpdate::ToolCall(call) => {
            recorder.record_tool_kind(format!("{:?}", call.kind).to_lowercase());
            Surface::ToolCall
        }
        SessionUpdate::ToolCallUpdate(_) => Surface::ToolCallUpdate,
        SessionUpdate::Plan(_) => Surface::Plan,
        SessionUpdate::AvailableCommandsUpdate(_) => Surface::AvailableCommands,
        SessionUpdate::CurrentModeUpdate(_) => Surface::CurrentMode,
        SessionUpdate::ConfigOptionUpdate(_) => Surface::ConfigOption,
        SessionUpdate::SessionInfoUpdate(_) => Surface::SessionInfo,
        SessionUpdate::UsageUpdate(_) => Surface::Usage,
        // `SessionUpdate` is `#[non_exhaustive]`, and the SDK gates several
        // cases behind unstable features. Anything Anvil does not know about
        // still belongs in the report — that is the whole point of probing.
        other => Surface::Unclassified(discriminant_name(other)),
    };
    recorder.record(surface);
}

/// Extracts the variant name from an unhandled update for reporting.
///
/// The SDK does not expose a discriminant accessor, so this reads the leading
/// identifier off the debug rendering. Only used for cases Anvil has no typed
/// handling for, where an approximate label beats dropping the event.
fn discriminant_name(update: &SessionUpdate) -> String {
    let rendered = format!("{update:?}");
    rendered
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .find(|segment| !segment.is_empty())
        .unwrap_or("unknown")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::schema::v1::{ContentChunk, Plan};

    #[test]
    fn message_chunks_map_to_transcript_surfaces() {
        let mut recorder = Recorder::new();
        classify(
            &SessionUpdate::AgentMessageChunk(ContentChunk::new("hello".into())),
            &mut recorder,
        );
        assert!(recorder.report().contains("agent_message_chunk"));
    }

    #[test]
    fn plans_map_to_the_plan_panel() {
        let mut recorder = Recorder::new();
        classify(&SessionUpdate::Plan(Plan::new(Vec::new())), &mut recorder);

        let report = recorder.report();
        assert!(report.contains("plan"));
        assert!(report.contains("plan panel"));
    }

    #[test]
    fn thought_chunks_are_distinct_from_agent_messages() {
        let mut recorder = Recorder::new();
        classify(
            &SessionUpdate::AgentThoughtChunk(ContentChunk::new("thinking".into())),
            &mut recorder,
        );

        let report = recorder.report();
        assert!(report.contains("agent_thought_chunk"));
        assert!(report.contains("reasoning block"));
    }
}
