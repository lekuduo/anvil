use warpui::elements::{
    Border, ChildView, Container, CrossAxisAlignment, Element, Empty, Expanded, Flex, MainAxisSize,
    ParentElement, Text,
};
use warpui::{AppContext, Entity, SingletonEntity, TypedActionView, View, ViewContext, ViewHandle};

use super::ProjectsPanelView;
use crate::appearance::Appearance;
use crate::view_components::action_button::{
    ActionButton, ButtonSize, DangerPrimaryTheme, NakedTheme,
};

/// What can be done with the conversations selected in the projects panel. Separate from the panel
/// so that it stays in place while the panel scrolls.
pub struct SelectionBar {
    panel: ViewHandle<ProjectsPanelView>,
    cancel_button: ViewHandle<ActionButton>,
    delete_button: ViewHandle<ActionButton>,
}

#[derive(Clone, Copy, Debug)]
pub enum SelectionBarAction {
    Cancel,
    Delete,
}

impl SelectionBar {
    pub fn new(panel: ViewHandle<ProjectsPanelView>, ctx: &mut ViewContext<Self>) -> Self {
        ctx.subscribe_to_view(&panel, |me, panel, _, ctx| {
            let is_empty = panel.as_ref(ctx).selected_count().unwrap_or_default() == 0;
            me.delete_button
                .update(ctx, |button, ctx| button.set_disabled(is_empty, ctx));
            ctx.notify();
        });
        let cancel_button = ctx.add_typed_action_view(|_| {
            ActionButton::new("Cancel", NakedTheme)
                .with_size(ButtonSize::Small)
                .on_click(|ctx| ctx.dispatch_typed_action(SelectionBarAction::Cancel))
        });
        let delete_button = ctx.add_typed_action_view(|_| {
            ActionButton::new("Delete", DangerPrimaryTheme)
                .with_size(ButtonSize::Small)
                .on_click(|ctx| ctx.dispatch_typed_action(SelectionBarAction::Delete))
        });
        Self {
            panel,
            cancel_button,
            delete_button,
        }
    }
}

impl Entity for SelectionBar {
    type Event = ();
}

impl TypedActionView for SelectionBar {
    type Action = SelectionBarAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        self.panel.update(ctx, |panel, ctx| match action {
            SelectionBarAction::Cancel => panel.cancel_selection(ctx),
            SelectionBarAction::Delete => panel.delete_selected(ctx),
        });
    }
}

impl View for SelectionBar {
    fn ui_name() -> &'static str {
        "ProjectsPanelSelectionBar"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let Some(count) = self.panel.as_ref(app).selected_count() else {
            return Empty::new().finish();
        };
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let label = Text::new_inline(
            format!("{count} selected"),
            appearance.ui_font_family(),
            appearance.ui_font_size(),
        )
        .with_color(theme.main_text_color(theme.background()).into())
        .finish();
        Container::new(
            Flex::row()
                .with_main_axis_size(MainAxisSize::Max)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_spacing(8.)
                .with_child(Expanded::new(1., label).finish())
                .with_child(ChildView::new(&self.cancel_button).finish())
                .with_child(ChildView::new(&self.delete_button).finish())
                .finish(),
        )
        .with_horizontal_padding(16.)
        .with_vertical_padding(8.)
        .with_border(Border::top(1.).with_border_fill(theme.surface_3()))
        .finish()
    }
}
