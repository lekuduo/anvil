//! Agent replies the user saved to read again.
//!
//! Each is kept with its own copy of the question and the reply's markdown, so it can be read
//! after its conversation is gone. The conversation and exchange are kept too, to go back to
//! the reply where it was given while that conversation still exists.

use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct SavedReply {
    pub(crate) id: String,
    /// The exchange the reply was given in, which tells whether a reply is saved.
    pub(crate) exchange_id: String,
    pub(crate) conversation_id: Option<String>,
    /// The first line of the question, to name the reply by.
    pub(crate) title: String,
    pub(crate) question: String,
    /// The reply, as markdown.
    pub(crate) answer: String,
    pub(crate) cwd: Option<String>,
    pub(crate) saved_at_ms: u64,
}

impl SavedReply {
    /// Whether `query`, in lower case, is in the reply's title, question or text.
    pub(crate) fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || [&self.title, &self.question, &self.answer]
                .iter()
                .any(|text| text.to_lowercase().contains(query))
    }
}

/// The saved replies, newest first, read from disk on first use.
static SAVED: LazyLock<Mutex<Option<Vec<SavedReply>>>> = LazyLock::new(|| Mutex::new(None));

fn store_path() -> PathBuf {
    warp_core::paths::data_dir().join("saved_replies.json")
}

fn with_saved<T>(f: impl FnOnce(&mut Vec<SavedReply>) -> T) -> T {
    let mut saved = SAVED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let replies = saved.get_or_insert_with(|| {
        std::fs::read_to_string(store_path())
            .ok()
            .and_then(|contents| serde_json::from_str(&contents).ok())
            .unwrap_or_default()
    });
    f(replies)
}

fn write(replies: &[SavedReply]) {
    match serde_json::to_string(replies) {
        Ok(contents) => {
            if let Err(error) = std::fs::write(store_path(), contents) {
                log::warn!("could not save saved replies: {error}");
            }
        }
        Err(error) => log::warn!("could not encode saved replies: {error}"),
    }
}

/// The saved replies, newest first.
pub(crate) fn all() -> Vec<SavedReply> {
    with_saved(|replies| replies.clone())
}

pub(crate) fn get(id: &str) -> Option<SavedReply> {
    with_saved(|replies| replies.iter().find(|reply| reply.id == id).cloned())
}

pub(crate) fn is_saved(exchange_id: &str) -> bool {
    with_saved(|replies| replies.iter().any(|reply| reply.exchange_id == exchange_id))
}

/// Saves `reply`, or, when its exchange is already saved, unsaves it. Returns whether it is
/// saved now.
pub(crate) fn toggle(reply: SavedReply) -> bool {
    with_saved(|replies| {
        let before = replies.len();
        replies.retain(|saved| saved.exchange_id != reply.exchange_id);
        let is_saved = replies.len() == before;
        if is_saved {
            replies.insert(0, reply);
        }
        write(replies);
        is_saved
    })
}

pub(crate) fn remove(id: &str) {
    with_saved(|replies| {
        replies.retain(|reply| reply.id != id);
        write(replies);
    });
}

/// The title for a reply to `question`: its first non-empty line, shortened.
pub(crate) fn title_for(question: &str) -> String {
    let line = question
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Untitled");
    let mut title: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        title.push('…');
    }
    title
}

#[cfg(test)]
#[path = "saved_replies_tests.rs"]
mod tests;
