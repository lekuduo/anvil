//! Remembers which agent session a conversation was being held with.
//!
//! An agent session lives in the agent's own storage and outlives the process
//! that opened it. Warp restores the conversation from its database on the
//! next launch, but the agent that produced it is gone, so the conversation
//! would be readable and dead. Recording the session's id lets a later launch
//! ask the agent to continue the same session rather than start a new one with
//! no memory of what is on screen.
//!
//! This is kept next to Warp's other portable user data rather than in its
//! conversation database, because it describes a process this application
//! started, not the conversation Warp stores.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use ai_types::AIConversationId;
use serde::{Deserialize, Serialize};

/// How to reach the agent session a conversation was held with.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AcpSessionRecord {
    /// The harness, by the name it is selected with. Resuming asks the same
    /// agent as before: a session id belongs to the agent that issued it and
    /// means nothing to any other.
    pub(crate) harness: String,
    /// The id the agent gave its session.
    pub(crate) session_id: String,
    /// The directory the session was opened in. Agents scope a session to a
    /// directory, so resuming elsewhere would be a different session.
    pub(crate) cwd: PathBuf,
}

/// The file the records are kept in.
fn store_path() -> PathBuf {
    warp_core::paths::data_dir().join("acp_sessions.json")
}

/// The records as last read or written. Views ask whether a conversation is
/// held by an agent every time they draw, which is too often to read a file.
static RECORDS: LazyLock<Mutex<Option<HashMap<String, AcpSessionRecord>>>> =
    LazyLock::new(|| Mutex::new(None));

/// Every recorded session, by the conversation it was held in.
fn read_all() -> HashMap<String, AcpSessionRecord> {
    let mut cached = RECORDS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    cached.get_or_insert_with(read_file).clone()
}

fn read_file() -> HashMap<String, AcpSessionRecord> {
    let path = store_path();
    let Ok(contents) = std::fs::read_to_string(&path) else {
        // No file yet is the ordinary state on a first run, not a failure.
        return HashMap::new();
    };
    match serde_json::from_str(&contents) {
        Ok(records) => records,
        Err(error) => {
            // A file written by a newer version, or truncated by a crash,
            // would otherwise take every conversation down with it. Losing the
            // records costs a new session; refusing to start costs the agent.
            log::warn!("ignoring unreadable agent session records at {path:?}: {error}");
            HashMap::new()
        }
    }
}

fn write_all(records: &HashMap<String, AcpSessionRecord>) {
    *RECORDS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(records.clone());
    let path = store_path();
    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        log::warn!("could not create {parent:?} to record agent sessions: {error}");
        return;
    }
    match serde_json::to_string_pretty(records) {
        Ok(contents) => {
            if let Err(error) = std::fs::write(&path, contents) {
                log::warn!("could not record agent sessions in {path:?}: {error}");
            }
        }
        Err(error) => log::warn!("could not serialise agent session records: {error}"),
    }
}

/// Records that `conversation_id` is being held with `record`'s session.
pub(crate) fn remember(conversation_id: AIConversationId, record: AcpSessionRecord) {
    let mut records = read_all();
    records.insert(conversation_id.to_string(), record);
    write_all(&records);
}

/// The session `conversation_id` was last held with, if one was recorded.
pub(crate) fn recall(conversation_id: &AIConversationId) -> Option<AcpSessionRecord> {
    read_all().remove(&conversation_id.to_string())
}

/// Whether `conversation_id` was held with an agent session, whether or not
/// that agent is running now.
pub(crate) fn is_recorded(conversation_id: &AIConversationId) -> bool {
    RECORDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get_or_insert_with(read_file)
        .contains_key(&conversation_id.to_string())
}

/// The harness name `conversation_id` was held with, if one was recorded.
///
/// Like [`is_recorded`], this is asked while drawing, so it reads the cached
/// records rather than copying them.
pub(crate) fn harness_of(conversation_id: &AIConversationId) -> Option<String> {
    RECORDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get_or_insert_with(read_file)
        .get(&conversation_id.to_string())
        .map(|record| record.harness.clone())
}

/// The directory the agent holding `conversation_id` works in, if one was recorded.
pub(crate) fn working_directory(conversation_id: &AIConversationId) -> Option<PathBuf> {
    RECORDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get_or_insert_with(read_file)
        .get(&conversation_id.to_string())
        .map(|record| record.cwd.clone())
}

/// Drops the record for `conversation_id`.
///
/// Used when resuming is refused: a session the agent no longer has would be
/// retried on every prompt, each time failing the same way.
pub(crate) fn forget(conversation_id: &AIConversationId) {
    let mut records = read_all();
    if records.remove(&conversation_id.to_string()).is_some() {
        write_all(&records);
    }
}
