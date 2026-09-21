//! Runs a real ACP agent and prints the Warp actions its output translates to.
//!
//! Unit tests cover what the translator does with updates this crate
//! constructs, which only proves it matches one reading of the ACP schema. The
//! traffic a live harness actually produces is the thing worth checking
//! against, and it differs between harnesses: Codex streams reasoning that
//! Claude Code does not, Claude Code asks permission where Codex does not.
//!
//! ```text
//! cargo run -p acp_bridge --bin acp-trace -- \
//!   --command "npx @agentclientprotocol/claude-agent-acp" \
//!   "read Cargo.toml and name the crate"
//! ```

use std::str::FromStr;
use std::sync::{Arc, Mutex};

use acp_bridge::{TaskId, Translator};
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    ContentBlock, InitializeRequest, NewSessionRequest, PromptRequest, RequestPermissionRequest,
    SessionNotification, TextContent,
};
use agent_client_protocol::{AcpAgent, Agent, ConnectionTo};
use clap::Parser;
use warp_multi_agent_api::{ClientAction, client_action};

#[derive(Parser)]
#[command(name = "acp-trace")]
#[command(about = "Run an ACP agent and print the Warp actions it translates to")]
struct Cli {
    /// Command that starts the agent.
    #[arg(short, long)]
    command: String,

    /// Prompt to send once the session is open.
    prompt: String,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let translator = Arc::new(Mutex::new(Translator::new(TaskId("trace-task".to_owned()))));

    eprintln!("▸ spawning {}", cli.command);
    let agent = AcpAgent::from_str(&cli.command)?;

    let update_translator = Arc::clone(&translator);
    let permission_translator = Arc::clone(&translator);

    agent_client_protocol::Client
        .builder()
        .name("acp-trace")
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                let actions = update_translator
                    .lock()
                    .expect("translator mutex poisoned by a panicking handler")
                    .translate(&notification.update);
                for action in &actions {
                    println!("{}", describe(action));
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, _connection| {
                let mut translator = permission_translator
                    .lock()
                    .expect("translator mutex poisoned by a panicking handler");

                for action in &translator.request_permission(&request) {
                    println!("{}", describe(action));
                }

                // Nothing here is interactive, so answer with whatever the
                // agent listed first and keep the session moving. Warp will
                // put this decision in front of the user instead.
                let response =
                    translator.permission_response(&request.tool_call.tool_call_id.to_string(), 0);
                responder.respond(response)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, |connection: ConnectionTo<Agent>| async move {
            connection
                .send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;

            let cwd = std::env::current_dir().map_err(|error| {
                agent_client_protocol::Error::internal_error()
                    .data(format!("could not resolve the working directory: {error}"))
            })?;
            let session = connection
                .send_request(NewSessionRequest::new(cwd))
                .block_task()
                .await?;

            connection
                .send_request(PromptRequest::new(
                    session.session_id,
                    vec![ContentBlock::Text(TextContent::new(cli.prompt))],
                ))
                .block_task()
                .await?;

            Ok(())
        })
        .await?;

    translator
        .lock()
        .expect("translator mutex poisoned by a panicking handler")
        .end_turn();

    Ok(())
}

/// Summarises an action as one line.
///
/// The generated protobuf types debug-print across dozens of lines, which
/// buries the shape being checked. This prints what each action would do to
/// the conversation instead.
fn describe(action: &ClientAction) -> String {
    use warp_multi_agent_api::message::Message as MessageKind;

    let (verb, message) = match &action.action {
        Some(client_action::Action::AddMessagesToTask(add)) => ("add   ", add.messages.first()),
        Some(client_action::Action::AppendToMessageContent(append)) => {
            ("append", append.message.as_ref())
        }
        Some(client_action::Action::UpdateTaskMessage(update)) => {
            ("update", update.message.as_ref())
        }
        other => return format!("?      {other:?}"),
    };

    let Some(message) = message else {
        return format!("{verb} (no message)");
    };

    let body = match message.message.as_ref() {
        Some(MessageKind::AgentOutput(output)) => {
            format!("agent_output {:?}", truncate(&output.text))
        }
        Some(MessageKind::AgentReasoning(reasoning)) => {
            format!("agent_reasoning {:?}", truncate(&reasoning.reasoning))
        }
        Some(MessageKind::ToolCall(call)) => describe_tool_call(call),
        Some(MessageKind::ToolCallResult(result)) => {
            format!("tool_call_result {}", result.tool_call_id)
        }
        other => format!("{other:?}"),
    };

    format!("{verb} {body}")
}

/// Names the tool a call carries, and its arguments or choices.
fn describe_tool_call(call: &warp_multi_agent_api::message::ToolCall) -> String {
    use warp_multi_agent_api::message::tool_call::Tool;

    match &call.tool {
        Some(Tool::CallMcpTool(mcp)) => {
            let arg_names = mcp
                .args
                .as_ref()
                .map(|args| args.fields.keys().cloned().collect::<Vec<_>>().join(", "))
                .unwrap_or_default();
            format!("tool_call {:?} args[{arg_names}]", mcp.name)
        }
        Some(Tool::AskUserQuestion(ask)) => {
            let question = ask
                .questions
                .first()
                .map(|question| question.question.as_str())
                .unwrap_or("");
            format!("ask_user_question {question:?}")
        }
        other => format!("tool_call {other:?}"),
    }
}

/// Shortens streamed text so one chunk stays on one line.
fn truncate(text: &str) -> String {
    const LIMIT: usize = 48;
    let cleaned = text.replace('\n', "\\n");
    match cleaned.char_indices().nth(LIMIT) {
        Some((byte, _)) => format!("{}…", &cleaned[..byte]),
        None => cleaned,
    }
}
