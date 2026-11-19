use warp_editor::content::buffer::InitialBufferState;
use warp_editor::render::element::VerticalExpansionBehavior;
use warpui::elements::ChildView;
use warpui::{AppContext, Element, Entity, FocusContext, View, ViewContext, ViewHandle};

use crate::code::editor::view::{CodeEditorEvent, CodeEditorRenderOptions, CodeEditorView};
use crate::editor::InteractionState;
use crate::modal::ModalAction;

/// A scrollable, read-only prompt using the editor's cached, viewported renderer.
pub(super) struct TextPreview {
    editor: ViewHandle<CodeEditorView>,
}

impl TextPreview {
    pub(super) fn new(text: &str, ctx: &mut ViewContext<Self>) -> Self {
        let editor = ctx.add_typed_action_view(|ctx| {
            let mut editor = CodeEditorView::new(
                None,
                None,
                CodeEditorRenderOptions::new(VerticalExpansionBehavior::FillMaxHeight)
                    .lazy_layout(),
                ctx,
            )
            .with_can_show_diff_ui(false)
            .with_show_line_numbers(false);
            editor.set_interaction_state(InteractionState::Selectable, ctx);
            editor.set_show_current_line_highlights(false, ctx);
            editor.set_show_nav_bar(false);
            editor.reset(InitialBufferState::plain_text(text), ctx);
            editor
        });
        ctx.subscribe_to_view(&editor, |_, _, event, ctx| {
            if matches!(event, CodeEditorEvent::EscapePressed) {
                ctx.dispatch_typed_action(&ModalAction::Close);
            }
        });
        Self { editor }
    }
}

impl Entity for TextPreview {
    type Event = ();
}

impl View for TextPreview {
    fn ui_name() -> &'static str {
        "TextPreview"
    }

    fn on_focus(&mut self, focus_ctx: &FocusContext, ctx: &mut ViewContext<Self>) {
        if focus_ctx.is_self_focused() {
            ctx.focus(&self.editor);
        }
    }

    fn render(&self, _app: &AppContext) -> Box<dyn Element> {
        ChildView::new(&self.editor).finish()
    }
}
