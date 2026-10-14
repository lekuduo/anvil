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
use warpui::{Entity, ModelContext, ModelHandle, SingletonEntity};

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
        ctx: &mut ModelContext<Self>,
    ) {
        self.sessions.insert(conversation_id, session);
        self.changed(conversation_id, ctx);
    }

    /// Tells whoever shows a session's state that `conversation_id`'s agent
    /// started or changed a setting. A session can start after the views that
    /// show it, so they listen here rather than to the session itself.
    pub(crate) fn changed(
        &mut self,
        conversation_id: AIConversationId,
        ctx: &mut ModelContext<Self>,
    ) {
        ctx.emit(AcpSessionsEvent::Changed { conversation_id });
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

/// What changed about the sessions running here.
pub(crate) enum AcpSessionsEvent {
    /// The agent rendering into `conversation_id` started or changed a setting.
    Changed { conversation_id: AIConversationId },
}

impl Entity for AcpSessions {
    type Event = AcpSessionsEvent;
}

impl SingletonEntity for AcpSessions {}
