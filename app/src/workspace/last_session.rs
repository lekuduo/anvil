//! Keeps the last layout worth coming back to.
//!
//! Closing the last window leaves the application running with nothing on
//! screen, and the snapshot taken at that moment describes exactly that: no
//! windows. Persisting it replaces the session on disk, because saving is a
//! delete-then-insert, so the layout the user had is gone before they ask for
//! it back. Opening a window afterwards then has nothing to restore and starts
//! empty, which reads as the work having been lost.
//!
//! The last snapshot that had windows in it is held here instead, so a window
//! opened when none are left comes back to what was there.

use warpui::{AppContext, Entity, SingletonEntity};

use crate::ai::restored_conversations::RestoredAgentConversations;
use crate::app_state::AppState;
use crate::root_view::OpenFromRestoredArg;

/// The most recent snapshot that described a session with windows in it.
#[derive(Default)]
pub struct LastSession {
    state: Option<AppState>,
}

impl LastSession {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records `state` as the layout to come back to.
    ///
    /// A snapshot with no windows describes an application with nothing on
    /// screen rather than a session to restore, so it is ignored: remembering
    /// it would discard the one thing worth keeping.
    pub fn remember(&mut self, state: &AppState) {
        if state.windows.is_empty() {
            return;
        }
        self.state = Some(state.clone());
    }

    /// The layout to restore, if one was seen this run.
    ///
    /// Reading does not consume: restoring can fail, and discarding the only
    /// copy would turn one failure into every later window opening empty.
    pub fn peek(&self) -> Option<AppState> {
        self.state.clone()
    }

    /// Drops the remembered layout once it has been restored.
    pub fn forget(&mut self) {
        self.state = None;
    }
}

impl Entity for LastSession {
    type Event = ();
}

impl SingletonEntity for LastSession {}

/// Opens a window, coming back to the last layout when none are left.
///
/// Asking for a window with none open is the user returning to the
/// application rather than asking for a second one, so it reopens what was
/// there. With a window already open this is an ordinary new window.
pub fn open_window_restoring_last_session(ctx: &mut AppContext) {
    if ctx.window_ids().count() == 0
        && let Some(mut app_state) = LastSession::as_ref(ctx).peek()
    {
        // The snapshot records which panes were open, not what was in them,
        // so the blocks are read back from where they are written.
        #[cfg(feature = "local_fs")]
        if let Some(blocks) = crate::persistence::read_restored_blocks() {
            app_state.block_lists = std::sync::Arc::new(blocks);
        }

        // A conversation is handed out once per run so that one startup pass
        // cannot restore it into two panes. With no windows open nothing
        // holds one, so the layout being restored is allowed to ask for the
        // conversations it had; without this its panes come back empty.
        RestoredAgentConversations::handle(ctx).update(ctx, |restored, _ctx| {
            restored.allow_restoring_again();
        });

        let arg = OpenFromRestoredArg {
            app_state: Some(app_state),
        };
        ctx.dispatch_global_action("root_view:open_from_restored", &arg);
        // Restoring can decline: session restoration is a setting, and a
        // snapshot can describe windows that no longer apply. A window is only
        // asked for when none appeared.
        let restored = ctx.window_ids().count();
        log::info!("reopened the last layout as {restored} windows");
        if restored > 0 {
            LastSession::handle(ctx).update(ctx, |last_session, _ctx| last_session.forget());
            ctx.dispatch_global_action("workspace:save_app", &());
            return;
        }
    }

    ctx.dispatch_global_action("root_view:open_new", &());
    ctx.dispatch_global_action("workspace:save_app", &());
}
