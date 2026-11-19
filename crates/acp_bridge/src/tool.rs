//! Persistent presentation data for tools executed by an ACP agent.

use std::borrow::Cow;

pub use agent_client_protocol::schema::v1::{
    ContentBlock, EmbeddedResourceResource, ToolCall, ToolCallContent, ToolCallLocation,
    ToolCallStatus, ToolKind,
};
use serde_json::{Value, json};

/// Stored with the call so presentation survives conversation restoration.
pub const PRESENTATION_KEY: &str = "anvil_acp_tool";
pub const TERMINAL_OUTPUT_KEY: &str = "anvil_terminal_outputs";

pub fn arguments(call: &ToolCall) -> Value {
    let mut args = call
        .raw_input
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    args.insert(
        PRESENTATION_KEY.to_owned(),
        // Protobuf Struct stores every number as f64. Encoding the snapshot as
        // JSON text preserves integer line numbers and the original tool input.
        json!({ "version": 1, "call": serde_json::to_string(call).unwrap_or_default() }),
    );
    Value::Object(args)
}

pub fn from_arguments(args: &Value) -> Option<ToolCall> {
    let presentation = args.get(PRESENTATION_KEY)?;
    if presentation.get("version")?.as_f64()? != 1.0 {
        return None;
    }
    serde_json::from_str(presentation.get("call")?.as_str()?).ok()
}

pub fn result_text(call: &ToolCall) -> String {
    let text = call
        .content
        .iter()
        .filter_map(|content| match content {
            ToolCallContent::Content(content) => match &content.content {
                ContentBlock::Text(text) => Some(text.text.clone()),
                ContentBlock::Resource(resource) => match &resource.resource {
                    EmbeddedResourceResource::TextResourceContents(text) => Some(text.text.clone()),
                    EmbeddedResourceResource::BlobResourceContents(_) => None,
                    _ => None,
                },
                ContentBlock::Image(_) | ContentBlock::Audio(_) | ContentBlock::ResourceLink(_) => {
                    None
                }
                _ => None,
            },
            ToolCallContent::Diff(_) | ToolCallContent::Terminal(_) => None,
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    if text.is_empty() {
        call.raw_output
            .as_ref()
            .map(Value::to_string)
            .unwrap_or_default()
    } else {
        text
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayKind {
    Command,
    File,
    Edit,
    Search,
    Web,
    Resource,
    Skill,
    Think,
    Other,
}

/// The server and tool of an MCP tool call, recognized from the shapes agents give one: Codex
/// titles it `mcp.<server>.<tool>`, Claude Code names it `mcp__<server>__<tool>`, and some
/// put `{server, tool}` in the call's input.
///
/// Codex declares these calls as `execute`, so without this they would show as shell commands.
pub fn mcp_tool(call: &ToolCall) -> Option<(String, String)> {
    if let Some(input) = call.raw_input.as_ref() {
        let field = |key| {
            input
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        };
        if let (Some(server), Some(tool)) = (field("server"), field("tool")) {
            return Some((server.to_owned(), tool.to_owned()));
        }
    }
    [call.name.as_deref(), Some(call.title.as_str())]
        .into_iter()
        .flatten()
        .find_map(|label| {
            let (server, tool) = label
                .strip_prefix("mcp__")
                .and_then(|rest| rest.split_once("__"))
                .or_else(|| {
                    label
                        .strip_prefix("mcp.")
                        .and_then(|rest| rest.split_once('.'))
                })?;
            (!server.is_empty() && !tool.is_empty() && !tool.contains(char::is_whitespace))
                .then(|| (server.to_owned(), tool.to_owned()))
        })
}

pub fn display_kind(call: &ToolCall) -> DisplayKind {
    // MCP tools keep the generic presentation whatever kind the agent declared them as.
    if mcp_tool(call).is_some() {
        return DisplayKind::Other;
    }
    let name = call
        .name
        .as_deref()
        .unwrap_or(&call.title)
        .to_ascii_lowercase();
    if matches!(name.as_str(), "readskill" | "read_skill" | "skill") {
        return DisplayKind::Skill;
    }
    if matches!(
        name.as_str(),
        "readmcpresource" | "read_mcp_resource" | "read_resource"
    ) {
        return DisplayKind::Resource;
    }
    if matches!(
        name.as_str(),
        "websearch" | "web_search" | "webfetch" | "web_fetch"
    ) {
        return DisplayKind::Web;
    }
    match call.kind {
        ToolKind::Execute => DisplayKind::Command,
        ToolKind::Read => DisplayKind::File,
        ToolKind::Edit | ToolKind::Delete | ToolKind::Move => DisplayKind::Edit,
        ToolKind::Search => DisplayKind::Search,
        ToolKind::Fetch => DisplayKind::Web,
        ToolKind::Think => DisplayKind::Think,
        ToolKind::SwitchMode => DisplayKind::Other,
        ToolKind::Other => match name.as_str() {
            "exec_command" | "bash" | "powershell" | "run_command" | "shell_command" => {
                DisplayKind::Command
            }
            "read" | "read_file" | "read_files" => DisplayKind::File,
            "edit" | "write" | "multiedit" | "apply_patch" | "write_file" => DisplayKind::Edit,
            "grep" | "glob" | "search_codebase" | "file_search" | "text_search" => {
                DisplayKind::Search
            }
            _ => DisplayKind::Other,
        },
        _ => DisplayKind::Other,
    }
}

/// Keeps ordinary MCP tools on the native JSON tree surface.
pub fn has_native_presentation(call: &ToolCall) -> bool {
    display_kind(call) != DisplayKind::Other
        || !call.locations.is_empty()
        || call.content.iter().any(|item| match item {
            ToolCallContent::Content(content) => !matches!(content.content, ContentBlock::Text(_)),
            ToolCallContent::Diff(_) | ToolCallContent::Terminal(_) => true,
            _ => false,
        })
}

pub fn input_string<'a>(call: &'a ToolCall, keys: &[&str]) -> Option<&'a str> {
    let input = call.raw_input.as_ref()?;
    keys.iter()
        .find_map(|key| input.get(key).and_then(Value::as_str))
}

pub fn summary(call: &ToolCall) -> String {
    if let Some((server, tool)) = mcp_tool(call) {
        return format!("{server} · {tool}");
    }
    let target = match display_kind(call) {
        DisplayKind::Command => input_string(call, &["command", "cmd"]),
        DisplayKind::File | DisplayKind::Edit | DisplayKind::Skill => {
            input_string(call, &["file_path", "path", "skill", "name"])
        }
        DisplayKind::Search => input_string(call, &["pattern", "query", "queries"]),
        DisplayKind::Web | DisplayKind::Resource => input_string(call, &["url", "uri", "query"]),
        DisplayKind::Think | DisplayKind::Other => None,
    };
    let target = target
        .map(Cow::Borrowed)
        .or_else(|| {
            call.locations
                .first()
                .map(|location| Cow::Owned(location.path.display().to_string()))
        })
        .unwrap_or_else(|| Cow::Borrowed(&call.title));
    target
        .split_whitespace()
        .flat_map(|word| word.chars().chain(std::iter::once(' ')))
        .take(180)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

#[derive(Debug, Clone, PartialEq)]
pub enum DisplayBlock {
    Text {
        title: String,
        text: String,
        path: Option<String>,
        line: Option<u32>,
        base: Option<String>,
    },
    Link {
        label: String,
        uri: String,
        line: Option<u32>,
    },
    Image {
        data: String,
        mime_type: String,
    },
    Binary {
        label: String,
        data: String,
        mime_type: String,
    },
    Terminal {
        id: String,
    },
}

pub fn display_blocks(call: &ToolCall) -> Vec<DisplayBlock> {
    let mut blocks = Vec::new();
    for location in &call.locations {
        blocks.push(DisplayBlock::Link {
            label: location.path.display().to_string(),
            uri: location.path.display().to_string(),
            line: location.line,
        });
    }
    let input_location = match display_kind(call) {
        DisplayKind::File | DisplayKind::Edit | DisplayKind::Skill => {
            input_string(call, &["file_path", "path"])
        }
        DisplayKind::Web => input_string(call, &["url"]),
        DisplayKind::Resource => input_string(call, &["uri"]),
        DisplayKind::Command | DisplayKind::Search | DisplayKind::Think | DisplayKind::Other => {
            None
        }
    };
    if let Some(uri) = input_location
        && !blocks.iter().any(
            |block| matches!(block, DisplayBlock::Link { uri: existing, .. } if existing == uri),
        )
    {
        blocks.push(DisplayBlock::Link {
            label: uri.to_owned(),
            uri: uri.to_owned(),
            line: None,
        });
    }
    if matches!(display_kind(call), DisplayKind::Search | DisplayKind::Web) {
        if let Some(output) = &call.raw_output {
            result_links(output, &mut blocks);
        }
        for item in &call.content {
            if let ToolCallContent::Content(content) = item
                && let ContentBlock::Text(text) = &content.content
                && let Ok(value) = serde_json::from_str::<Value>(&text.text)
            {
                result_links(&value, &mut blocks);
            }
        }
    }
    for item in &call.content {
        match item {
            ToolCallContent::Content(content) => blocks.extend(content_blocks(&content.content)),
            ToolCallContent::Diff(diff) => blocks.push(DisplayBlock::Text {
                title: diff.path.display().to_string(),
                text: diff.new_text.clone(),
                path: Some(diff.path.display().to_string()),
                line: None,
                base: Some(diff.old_text.clone().unwrap_or_default()),
            }),
            ToolCallContent::Terminal(terminal) => blocks.push(DisplayBlock::Terminal {
                id: terminal.terminal_id.to_string(),
            }),
            _ => {}
        }
    }
    if let Some(output) = &call.raw_output {
        let object = output.as_object();
        let mut streams = false;
        for key in ["stdout", "stderr", "output"] {
            if let Some(text) = object
                .and_then(|object| object.get(key))
                .and_then(Value::as_str)
                && !text.is_empty()
            {
                streams = true;
                if !blocks.iter().any(|block| matches!(block, DisplayBlock::Text { text: existing, .. } if existing == text)) {
                    blocks.push(text_block(key, text));
                }
            }
        }
        if !streams && call.content.is_empty() {
            blocks.push(text_block(
                "Result",
                output
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| serde_json::to_string_pretty(output).unwrap_or_default()),
            ));
        }
        if let Some(exit) =
            object.and_then(|object| object.get("exit_code").or_else(|| object.get("exitCode")))
        {
            blocks.push(text_block("Exit status", exit.to_string()));
        }
    }
    if matches!(display_kind(call), DisplayKind::File | DisplayKind::Skill) {
        let path = call
            .locations
            .first()
            .map(|location| location.path.display().to_string())
            .or_else(|| input_string(call, &["file_path", "path"]).map(str::to_owned));
        let start = call
            .locations
            .first()
            .and_then(|location| location.line)
            .or_else(|| {
                call.raw_input
                    .as_ref()?
                    .get("offset")?
                    .as_u64()?
                    .try_into()
                    .ok()
            });
        for block in &mut blocks {
            if let DisplayBlock::Text {
                path: block_path,
                line,
                ..
            } = block
            {
                if block_path.is_none() {
                    *block_path = path.clone();
                }
                if line.is_none() {
                    *line = start;
                }
            }
        }
    }
    blocks
}

fn text_block(title: impl Into<String>, text: impl Into<String>) -> DisplayBlock {
    DisplayBlock::Text {
        title: title.into(),
        text: text.into(),
        path: None,
        line: None,
        base: None,
    }
}

pub fn content_blocks(content: &ContentBlock) -> Vec<DisplayBlock> {
    match content {
        ContentBlock::Text(text) => vec![text_block("Output", &text.text)],
        ContentBlock::Image(image) => vec![DisplayBlock::Image {
            data: image.data.clone(),
            mime_type: image.mime_type.clone(),
        }],
        ContentBlock::Audio(audio) => vec![DisplayBlock::Binary {
            label: "Audio".to_owned(),
            data: audio.data.clone(),
            mime_type: audio.mime_type.clone(),
        }],
        ContentBlock::ResourceLink(resource) => {
            let mut blocks = vec![DisplayBlock::Link {
                label: resource
                    .title
                    .clone()
                    .unwrap_or_else(|| resource.name.clone()),
                uri: resource.uri.clone(),
                line: None,
            }];
            if let Some(description) = &resource.description {
                blocks.push(text_block("Description", description));
            }
            blocks
        }
        ContentBlock::Resource(resource) => match &resource.resource {
            EmbeddedResourceResource::TextResourceContents(text) => vec![
                DisplayBlock::Link {
                    label: text.uri.clone(),
                    uri: text.uri.clone(),
                    line: None,
                },
                text_block(&text.uri, &text.text),
            ],
            EmbeddedResourceResource::BlobResourceContents(blob) => {
                let mime_type = blob
                    .mime_type
                    .clone()
                    .unwrap_or_else(|| "application/octet-stream".to_owned());
                if mime_type.starts_with("image/") {
                    vec![DisplayBlock::Image {
                        data: blob.blob.clone(),
                        mime_type,
                    }]
                } else {
                    vec![DisplayBlock::Binary {
                        label: blob.uri.clone(),
                        data: blob.blob.clone(),
                        mime_type,
                    }]
                }
            }
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

// Only known result containers are traversed; the original output remains available as text.
fn result_links(value: &Value, blocks: &mut Vec<DisplayBlock>) {
    let items = value.as_array().or_else(|| {
        ["results", "matches", "files"]
            .iter()
            .find_map(|key| value.get(key)?.as_array())
    });
    if let Some(items) = items {
        for item in items {
            append_result_link(item, blocks);
        }
    } else {
        append_result_link(value, blocks);
    }
}

fn append_result_link(value: &Value, blocks: &mut Vec<DisplayBlock>) {
    let Some(uri) = ["url", "uri", "file_path", "path"]
        .iter()
        .find_map(|key| value.get(key)?.as_str())
        .or_else(|| {
            value.as_str().filter(|text| {
                text.starts_with("https://") || text.starts_with("http://") || text.starts_with('/')
            })
        })
    else {
        return;
    };
    let label = value.get("title").and_then(Value::as_str).unwrap_or(uri);
    let line = ["line", "line_number", "lineNumber"]
        .iter()
        .find_map(|key| value.get(key)?.as_u64()?.try_into().ok());
    let block = DisplayBlock::Link {
        label: label.to_owned(),
        uri: uri.to_owned(),
        line,
    };
    if !blocks.contains(&block) {
        blocks.push(block);
    }
}

#[cfg(test)]
#[path = "tool_tests.rs"]
mod tests;
