//! The left panel's list of saved replies, newest first, searchable by title and text.
use std::cell::RefCell;
use std::collections::HashMap;

use warp_core::ui::Icon;
use warp_core::ui::appearance::Appearance;
use warp_core::ui::theme::color::internal_colors;
use warpui::elements::new_scrollable::{NewScrollable, ScrollableAppearance, SingleAxisConfig};
use warpui::elements::{
    Border, ChildView, Clipped, ClippedScrollStateHandle, ConstrainedBox, Container, CornerRadius,
    CrossAxisAlignment, Expanded, Flex, Hoverable, MouseStateHandle, Padding, ParentElement,
    Radius, ScrollbarWidth, Shrinkable, Text,
};
use warpui::fonts::{Properties, Weight};
use warpui::platform::Cursor;
use warpui::{
    AppContext, Element, Entity, FocusContext, SingletonEntity, TypedActionView, View,
    ViewContext, ViewHandle,
};

use crate::ai::blocklist::saved_reply_panel::meta_line;
use crate::ai::saved_replies::{self, SavedReply};
use crate::editor::{
    EditorView, Event as EditorEvent, PropagateAndNoOpNavigationKeys,
    PropagateHorizontalNavigationKeys, SingleLineEditorOptions, TextOptions,
};
use crate::ui_components::blended_colors;
use crate::workspace::WorkspaceAction;

#[derive(Clone, Debug)]
pub enum SavedRepliesListAction {
    Open(String),
    Remove(String),
}

pub struct SavedRepliesList {
    query_editor: ViewHandle<EditorView>,
    query: String,
    selected_id: Option<String>,
    row_mouse_states: RefCell<HashMap<String, (MouseStateHandle, MouseStateHandle)>>,
    scroll_state: ClippedScrollStateHandle,
}

impl SavedRepliesList {
    pub fn new(ctx: &mut ViewContext<Self>) -> Self {
        let query_editor = ctx.add_typed_action_view(|ctx| {
            let appearance = Appearance::as_ref(ctx);
            let mut editor = EditorView::single_line(
                SingleLineEditorOptions {
                    text: TextOptions::ui_text(Some(14.), appearance),
                    select_all_on_focus: true,
                    clear_selections_on_blur: true,
                    propagate_and_no_op_vertical_navigation_keys:
                        PropagateAndNoOpNavigationKeys::Always,
                    propagate_horizontal_navigation_keys: PropagateHorizontalNavigationKeys::Always,
                    ..Default::default()
                },
                ctx,
            );
            editor.set_placeholder_text("Search saved replies", ctx);
            editor
        });
        ctx.subscribe_to_view(&query_editor, |me, _, event, ctx| {
            if let EditorEvent::Edited(_) = event {
                me.query = me.query_editor.as_ref(ctx).buffer_text(ctx).to_lowercase();
                ctx.notify();
            }
        });
        Self {
            query_editor,
            query: String::new(),
            selected_id: None,
            row_mouse_states: RefCell::default(),
            scroll_state: ClippedScrollStateHandle::default(),
        }
    }

    fn mouse_states(&self, id: &str) -> (MouseStateHandle, MouseStateHandle) {
        self.row_mouse_states
            .borrow_mut()
            .entry(id.to_owned())
            .or_default()
            .clone()
    }

    fn render_row(&self, reply: &SavedReply, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let surface = theme.background();
        let font = appearance.ui_font_family();
        let size = appearance.ui_font_size();
        let (row_state, remove_state) = self.mouse_states(&reply.id);
        let is_selected = self.selected_id.as_deref() == Some(reply.id.as_str());
        let title = reply.title.clone();
        let meta = meta_line(reply);
        let id = reply.id.clone();
        let remove_id = reply.id.clone();

        Hoverable::new(row_state, move |hover| {
            let mut text = Flex::column().with_spacing(2.);
            text.add_child(
                Text::new_inline(title.clone(), font, size)
                    .with_style(Properties::default().weight(Weight::Semibold))
                    .with_color(blended_colors::text_main(theme, surface))
                    .finish(),
            );
            text.add_child(
                Text::new_inline(meta.clone(), font, size - 2.)
                    .with_color(blended_colors::text_sub(theme, surface))
                    .finish(),
            );
            let mut row = Flex::row().with_cross_axis_alignment(CrossAxisAlignment::Center);
            row.add_child(Expanded::new(1., text.finish()).finish());
            if hover.is_hovered() {
                let remove_id = remove_id.clone();
                row.add_child(
                    Hoverable::new(remove_state.clone(), move |_| {
                        ConstrainedBox::new(
                            Icon::X
                                .to_warpui_icon(blended_colors::text_sub(theme, surface).into())
                                .finish(),
                        )
                        .with_width(14.)
                        .with_height(14.)
                        .finish()
                    })
                    .on_click(move |ctx, _, _| {
                        ctx.dispatch_typed_action(SavedRepliesListAction::Remove(
                            remove_id.clone(),
                        ))
                    })
                    .with_cursor(Cursor::PointingHand)
                    .finish(),
                );
            }
            let mut container = Container::new(row.finish())
                .with_horizontal_padding(10.)
                .with_vertical_padding(8.)
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)));
            if is_selected || hover.is_hovered() {
                container = container.with_background(internal_colors::fg_overlay_1(theme));
            }
            container.finish()
        })
        .on_click(move |ctx, _, _| {
            ctx.dispatch_typed_action(SavedRepliesListAction::Open(id.clone()))
        })
        .with_cursor(Cursor::PointingHand)
        .finish()
    }
}

impl Entity for SavedRepliesList {
    type Event = ();
}

impl TypedActionView for SavedRepliesList {
    type Action = SavedRepliesListAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        match action {
            SavedRepliesListAction::Open(id) => {
                self.selected_id = Some(id.clone());
                ctx.dispatch_typed_action(&WorkspaceAction::ShowSavedReply { id: id.clone() });
            }
            SavedRepliesListAction::Remove(id) => {
                saved_replies::remove(id);
                ctx.dispatch_typed_action(&WorkspaceAction::SavedRepliesChanged);
            }
        }
        ctx.notify();
    }
}

impl View for SavedRepliesList {
    fn ui_name() -> &'static str {
        "SavedRepliesList"
    }

    fn on_focus(&mut self, focus_ctx: &FocusContext, ctx: &mut ViewContext<Self>) {
        if focus_ctx.is_self_focused() {
            ctx.focus(&self.query_editor);
        }
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let sub_text = blended_colors::text_sub(theme, theme.background());

        let search = Container::new(
            Container::new(
                Shrinkable::new(
                    1.0,
                    Clipped::new(ChildView::new(&self.query_editor).finish()).finish(),
                )
                .finish(),
            )
            .with_padding(Padding::uniform(6.).with_left(12.).with_right(12.))
            .with_border(Border::all(1.).with_border_fill(theme.surface_3()))
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)))
            .finish(),
        )
        .with_horizontal_padding(12.)
        .with_vertical_padding(4.)
        .finish();

        let replies = saved_replies::all();
        let shown: Vec<&SavedReply> = replies
            .iter()
            .filter(|reply| reply.matches(&self.query))
            .collect();
        let mut rows = Flex::column();
        if shown.is_empty() {
            let message = if replies.is_empty() {
                "No saved replies yet. Click the bookmark under a reply to save it."
            } else {
                "No matching replies"
            };
            rows.add_child(
                Container::new(
                    Text::new(message, appearance.ui_font_family(), appearance.ui_font_size())
                        .with_color(sub_text)
                        .finish(),
                )
                .with_horizontal_padding(12.)
                .with_vertical_padding(8.)
                .finish(),
            );
        }
        for reply in shown {
            rows.add_child(self.render_row(reply, app));
        }
        let list = NewScrollable::vertical(
            SingleAxisConfig::Clipped {
                handle: self.scroll_state.clone(),
                child: Container::new(rows.finish())
                    .with_horizontal_padding(6.)
                    .finish(),
            },
            theme.nonactive_ui_detail().into(),
            theme.active_ui_detail().into(),
            warpui::elements::Fill::None,
        )
        .with_vertical_scrollbar(ScrollableAppearance::new(ScrollbarWidth::Auto, false))
        .finish();

        Flex::column()
            .with_child(search)
            .with_child(Shrinkable::new(1.0, list).finish())
            .finish()
    }
}
