//! Holds the agent sessions running in this application.
//!
//! Sessions used to live on the input view that started them, which meant a
//! conversation could only be reached from the pane it was started in. Forking
//! into a split pane then left the copy unable to find the agent it came from,
//! and closing a pane silently ended a session the user could still see.
//!
//! They live here instead, keyed by conversation, the same way Warp tracks the
//! response streams of its own agent.

use std::collections::HashMap;

use ai_types::AIConversationId;
use warpui::{Entity, ModelHandle, SingletonEntity};

use crate::ai::acp_session::AcpSessionModel;

/// Every agent session currently running, by the conversation it renders into.
#[derive(Default)]
pub(crate) struct AcpSessions {
    sessions: HashMap<AIConversationId, ModelHandle<AcpSessionModel>>,
}

impl AcpSessions {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Records the session rendering into `conversation_id`.
    pub(crate) fn insert(
        &mut self,
        conversation_id: AIConversationId,
        session: ModelHandle<AcpSessionModel>,
    ) {
        self.sessions.insert(conversation_id, session);
    }

    /// The session rendering into `conversation_id`, if one is running.
    pub(crate) fn get(
        &self,
        conversation_id: &AIConversationId,
    ) -> Option<&ModelHandle<AcpSessionModel>> {
        self.sessions.get(conversation_id)
    }

    /// Whether an agent is rendering into `conversation_id`.
    pub(crate) fn contains(&self, conversation_id: &AIConversationId) -> bool {
        self.sessions.contains_key(conversation_id)
    }
}

impl Entity for AcpSessions {
    type Event = ();
}

impl SingletonEntity for AcpSessions {}
