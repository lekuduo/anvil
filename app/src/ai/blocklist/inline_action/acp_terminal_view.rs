use acp_bridge::terminal::{TerminalHandle, TerminalSnapshot};
use pathfinder_geometry::vector::Vector2F;
use warp_core::ui::Icon;
use warp_core::ui::appearance::Appearance;
use warpui::actions::StandardAction;
use warpui::clipboard::ClipboardContent;
use warpui::elements::{
    ChildView, ConstrainedBox, Container, CrossAxisAlignment, Flex, ParentElement, Point,
    SavePosition, Text,
};
use warpui::event::{DispatchedEvent, Event};
use warpui::fonts::Cache as FontCache;
use warpui::keymap::{Context, FixedBinding};
use warpui::{
    AfterLayoutContext, AppContext, BlurContext, Element, Entity, EventContext, FocusContext,
    LayoutContext, PaintContext, SingletonEntity, SizeConstraint, TypedActionView, View,
    ViewContext, ViewHandle,
};

use crate::editor::{EditorOptions, EditorView, Event as EditorEvent, TextOptions};
use crate::ui_components::blended_colors;
use crate::util::bindings::CustomAction;
use crate::view_components::action_button::{ActionButton, ButtonSize, NakedTheme};
use crate::workspace::WorkspaceAction;

#[derive(Clone, Debug)]
pub enum TerminalAction {
    ToggleControl,
    Focus,
    Input(String),
    Key { key: String, ctrl: bool },
    Paste,
    Interrupt,
    Stop,
    Copy,
    FullOutput,
}

pub struct AcpTerminalView {
    terminal: Option<TerminalHandle>,
    screen: String,
    output: String,
    truncated: bool,
    revision: u64,
    running: bool,
    control: bool,
    focused: bool,
    application_cursor: bool,
    bracketed_paste: bool,
    buttons: Vec<ViewHandle<ActionButton>>,
    input: ViewHandle<EditorView>,
    visible: bool,
    polling: bool,
    position_id: String,
    cols: u16,
    message: Option<String>,
}
impl AcpTerminalView {
    pub fn new(
        terminal: Option<TerminalHandle>,
        saved: Option<&serde_json::Value>,
        ctx: &mut ViewContext<Self>,
    ) -> Self {
        let buttons = [
            (
                "Take control",
                Icon::Terminal,
                TerminalAction::ToggleControl,
            ),
            ("Paste", Icon::Copy, TerminalAction::Paste),
            ("Ctrl+C", Icon::Stop, TerminalAction::Interrupt),
            ("Stop process", Icon::StopFilled, TerminalAction::Stop),
            ("Copy output", Icon::Copy, TerminalAction::Copy),
            ("Full output", Icon::Maximize, TerminalAction::FullOutput),
        ]
        .into_iter()
        .map(|(label, icon, action)| {
            ctx.add_typed_action_view(|_| {
                ActionButton::new(label, NakedTheme)
                    .with_icon(icon)
                    .with_size(ButtonSize::Small)
                    .on_click(move |ctx| ctx.dispatch_typed_action(action.clone()))
            })
        })
        .collect();
        let text_options = TextOptions::ui_text(None, Appearance::as_ref(ctx));
        let input = ctx.add_view(|ctx| {
            let mut input = EditorView::new(
                EditorOptions {
                    autogrow: true,
                    soft_wrap: true,
                    text: text_options,
                    ..Default::default()
                },
                ctx,
            );
            input.set_placeholder_text("Send text to this process, then press Enter", ctx);
            input
        });
        ctx.subscribe_to_view(&input, |view, input, event, ctx| {
            if matches!(event, EditorEvent::Enter) {
                let text = input.read(ctx, |input, ctx| input.buffer_text(ctx));
                if view.enqueue(format!("{text}\r").into_bytes(), ctx) {
                    input.update(ctx, |input, ctx| input.clear_buffer(ctx));
                }
            }
        });
        let mut view = Self {
            terminal,
            screen: saved
                .and_then(|saved| saved.get("screen"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            output: saved
                .and_then(|saved| saved.get("output"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            truncated: saved
                .and_then(|saved| saved.get("truncated"))
                .and_then(serde_json::Value::as_bool)
                .unwrap_or_default(),
            revision: 0,
            running: false,
            control: false,
            focused: false,
            application_cursor: false,
            bracketed_paste: false,
            buttons,
            input,
            visible: true,
            polling: false,
            position_id: uuid::Uuid::new_v4().to_string(),
            cols: 80,
            message: None,
        };
        view.refresh(ctx);
        view
    }
    fn apply(&mut self, snapshot: TerminalSnapshot) {
        self.revision = snapshot.revision;
        self.screen = snapshot.screen;
        self.output = snapshot.output;
        self.truncated = snapshot.truncated;
        self.running = snapshot.exit_status.is_none();
        self.application_cursor = snapshot.application_cursor;
        self.bracketed_paste = snapshot.bracketed_paste;
        if let Some(status) = snapshot.exit_status {
            self.control = false;
            self.message = Some(
                status
                    .signal
                    .map(|signal| format!("Process stopped: {signal}"))
                    .unwrap_or_else(|| {
                        format!("Process exited: {}", status.exit_code.unwrap_or_default())
                    }),
            );
        }
    }
    pub fn update_source(
        &mut self,
        terminal: Option<TerminalHandle>,
        saved: Option<&serde_json::Value>,
        ctx: &mut ViewContext<Self>,
    ) {
        if self.terminal.is_none() {
            self.terminal = terminal;
            if self.terminal.is_none()
                && let Some(saved) = saved
            {
                self.screen = saved
                    .get("screen")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                self.output = saved
                    .get("output")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                self.truncated = saved
                    .get("truncated")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or_default();
            }
        }
        self.refresh(ctx);
    }
    pub fn set_visible(&mut self, visible: bool, ctx: &mut ViewContext<Self>) {
        self.visible = visible;
        if !visible {
            self.control = false;
            self.focused = false;
            self.sync_control_label(ctx);
        }
        self.refresh(ctx);
        ctx.notify();
    }
    fn refresh(&mut self, ctx: &mut ViewContext<Self>) {
        if !self.visible {
            return;
        }
        let was_control = self.control;
        if let Some(terminal) = &self.terminal {
            if terminal.revision() != self.revision {
                self.apply(terminal.visual_snapshot());
                ctx.notify();
            }
            if self.running
                && let Some(bounds) = ctx.element_position_by_id(&self.position_id)
            {
                let appearance = Appearance::as_ref(ctx);
                let width = crate::terminal::grid_size_util::grid_cell_dimensions(
                    FontCache::as_ref(ctx),
                    appearance.monospace_font_family(),
                    appearance.monospace_font_size(),
                    1.0,
                )
                .x();
                let cols = ((bounds.width() - 16.) / width).floor().clamp(1., 400.) as u16;
                if cols != self.cols {
                    self.cols = cols;
                    if let Some(terminal) = &self.terminal {
                        let _ = terminal.resize(24, cols);
                    }
                }
            }
            if self.running && !self.polling {
                self.polling = true;
                ctx.spawn(
                    async {
                        warpui::r#async::Timer::after(std::time::Duration::from_millis(100)).await
                    },
                    |view, _, ctx| {
                        view.polling = false;
                        view.refresh(ctx);
                    },
                );
            }
        }
        if was_control != self.control {
            self.sync_control_label(ctx);
        }
    }
    fn sync_control_label(&self, ctx: &mut ViewContext<Self>) {
        self.buttons[0].update(ctx, |button, ctx| {
            button.set_label(
                if self.control {
                    "Release control"
                } else {
                    "Take control"
                },
                ctx,
            )
        });
    }
    pub(super) fn full_output(&self) -> String {
        self.terminal
            .as_ref()
            .map(|terminal| terminal.snapshot().output)
            .unwrap_or_else(|| self.output.clone())
    }
    fn enqueue(&mut self, bytes: Vec<u8>, ctx: &mut ViewContext<Self>) -> bool {
        let result = self
            .terminal
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Terminal is unavailable"))
            .and_then(|terminal| terminal.write(&bytes));
        let accepted = result.is_ok();
        self.message = result.err().map(|error| error.to_string());
        ctx.notify();
        accepted
    }
    fn write(&mut self, bytes: Vec<u8>, ctx: &mut ViewContext<Self>) {
        self.enqueue(bytes, ctx);
    }
}
impl Entity for AcpTerminalView {
    type Event = ();
}
impl View for AcpTerminalView {
    fn ui_name() -> &'static str {
        "AcpTerminalView"
    }
    fn on_focus(&mut self, focus: &FocusContext, ctx: &mut ViewContext<Self>) {
        self.focused = focus.is_self_focused();
        ctx.notify();
    }
    fn on_blur(&mut self, _: &BlurContext, ctx: &mut ViewContext<Self>) {
        self.focused = false;
        ctx.notify();
    }
    fn keymap_context(&self, _: &AppContext) -> Context {
        let mut context = Self::default_keymap_context();
        if self.control && self.focused && self.running && self.visible {
            context.set.insert("AcpTerminalControl");
        }
        context
    }
    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let mut body = Flex::column().with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        let mut controls = Flex::row();
        for (index, button) in self.buttons.iter().enumerate() {
            if self.running || index >= 4 {
                controls.add_child(ChildView::new(button).finish());
            }
        }
        body.add_child(controls.finish());
        let text = if self.screen.is_empty() {
            "Waiting for terminal output…"
        } else {
            &self.screen
        };
        let child = Container::new(
            Text::new(
                text.to_owned(),
                appearance.monospace_font_family(),
                appearance.monospace_font_size(),
            )
            .soft_wrap(false)
            .with_selectable(true)
            .with_color(blended_colors::text_main(theme, theme.background()))
            .finish(),
        )
        .with_horizontal_padding(8.)
        .with_vertical_padding(8.)
        .finish();
        body.add_child(
            SavePosition::new(
                ConstrainedBox::new(
                    PtySurface {
                        child,
                        active: self.control && self.focused && self.running,
                        application_cursor: self.application_cursor,
                    }
                    .finish(),
                )
                .with_min_height(80.)
                .with_max_height(440.)
                .finish(),
                &self.position_id,
            )
            .finish(),
        );
        if self.running {
            body.add_child(ChildView::new(&self.input).finish());
        }
        if self.control && self.running {
            body.add_child(Text::new("Terminal control active. Keystrokes go to this process while this surface is focused.".to_owned(), appearance.ui_font_family(), appearance.monospace_font_size()-1.).with_color(theme.ansi_fg_yellow()).finish());
        }
        if self.truncated {
            body.add_child(
                Text::new(
                    "Earlier output omitted from the retained snapshot.".to_owned(),
                    appearance.ui_font_family(),
                    appearance.monospace_font_size() - 1.,
                )
                .with_color(theme.ansi_fg_yellow())
                .finish(),
            );
        }
        if let Some(message) = &self.message {
            body.add_child(
                Text::new(
                    message.clone(),
                    appearance.ui_font_family(),
                    appearance.monospace_font_size() - 1.,
                )
                .with_color(blended_colors::text_sub(theme, theme.background()))
                .finish(),
            );
        }
        body.finish()
    }
}
impl TypedActionView for AcpTerminalView {
    type Action = TerminalAction;
    fn handle_action(&mut self, action: &TerminalAction, ctx: &mut ViewContext<Self>) {
        match action {
            TerminalAction::ToggleControl => {
                self.control = !self.control;
                self.sync_control_label(ctx);
                if self.control {
                    ctx.focus_self();
                }
            }
            TerminalAction::Focus => {
                if self.control {
                    ctx.focus_self();
                }
            }
            TerminalAction::Key { key, ctrl } => {
                if let Some(text) =
                    acp_bridge::terminal::key_input(key, "", *ctrl, false, self.application_cursor)
                {
                    self.write(text.into_bytes(), ctx);
                }
            }
            TerminalAction::Input(text) => self.write(text.as_bytes().to_vec(), ctx),
            TerminalAction::Paste => {
                let text = ctx.clipboard().read().plain_text;
                let text = if self.bracketed_paste {
                    format!("\x1b[200~{text}\x1b[201~")
                } else {
                    text
                };
                self.write(text.into_bytes(), ctx);
            }
            TerminalAction::Interrupt => self.write(vec![3], ctx),
            TerminalAction::Stop => {
                if let Some(terminal) = self.terminal.clone() {
                    ctx.spawn(async move { terminal.kill() }, |view, result, ctx| {
                        if let Err(error) = result {
                            view.message = Some(error.to_string());
                        }
                        ctx.notify();
                    });
                }
            }
            TerminalAction::Copy => ctx
                .clipboard()
                .write(ClipboardContent::plain_text(self.full_output())),
            TerminalAction::FullOutput => {
                ctx.dispatch_typed_action(&WorkspaceAction::OpenTextPreview {
                    text: self.full_output(),
                })
            }
        }
        self.refresh(ctx);
        ctx.notify();
    }
}
struct PtySurface {
    child: Box<dyn Element>,
    active: bool,
    application_cursor: bool,
}
impl Element for PtySurface {
    fn layout(
        &mut self,
        constraint: SizeConstraint,
        ctx: &mut LayoutContext,
        app: &AppContext,
    ) -> Vector2F {
        self.child.layout(constraint, ctx, app)
    }
    fn after_layout(&mut self, ctx: &mut AfterLayoutContext, app: &AppContext) {
        self.child.after_layout(ctx, app);
    }
    fn paint(&mut self, origin: Vector2F, ctx: &mut PaintContext, app: &AppContext) {
        self.child.paint(origin, ctx, app);
    }
    fn size(&self) -> Option<Vector2F> {
        self.child.size()
    }
    fn origin(&self) -> Option<Point> {
        self.child.origin()
    }
    fn dispatch_event(
        &mut self,
        event: &DispatchedEvent,
        ctx: &mut EventContext,
        app: &AppContext,
    ) -> bool {
        if self.active {
            match event.raw_event() {
                Event::KeyDown {
                    keystroke,
                    chars,
                    is_composing: false,
                    ..
                } => {
                    if (keystroke.cmd || (keystroke.ctrl && keystroke.shift))
                        && keystroke.key == "v"
                    {
                        ctx.dispatch_typed_action(TerminalAction::Paste);
                        return true;
                    }
                    if !keystroke.cmd
                        && let Some(text) = acp_bridge::terminal::key_input(
                            &keystroke.key,
                            chars,
                            keystroke.ctrl,
                            keystroke.alt,
                            self.application_cursor,
                        )
                    {
                        ctx.dispatch_typed_action(TerminalAction::Input(text));
                        return true;
                    }
                }
                Event::TypedCharacters { chars } => {
                    ctx.dispatch_typed_action(TerminalAction::Input(chars.clone()));
                    return true;
                }
                _ => {}
            }
        }
        if let Event::LeftMouseDown { position, .. } = event.raw_event()
            && self
                .bounds()
                .is_some_and(|bounds| bounds.contains_point(*position))
        {
            ctx.dispatch_typed_action(TerminalAction::Focus);
        }
        self.child.dispatch_event(event, ctx, app)
    }
}

pub fn init(app: &mut AppContext) {
    use warpui::keymap::macros::*;
    for key in [
        "enter",
        "tab",
        "escape",
        "backspace",
        "up",
        "down",
        "left",
        "right",
        "home",
        "end",
        "insert",
        "delete",
        "pageup",
        "pagedown",
        "f1",
        "f2",
        "f3",
        "f4",
        "f5",
        "f6",
        "f7",
        "f8",
        "f9",
        "f10",
        "f11",
        "f12",
    ] {
        app.register_fixed_bindings([FixedBinding::new(
            key,
            TerminalAction::Key {
                key: key.to_owned(),
                ctrl: false,
            },
            id!("AcpTerminalControl"),
        )]);
    }
    for letter in 'a'..='z' {
        app.register_fixed_bindings([FixedBinding::new(
            format!("ctrl-{letter}"),
            TerminalAction::Key {
                key: letter.to_string(),
                ctrl: true,
            },
            id!("AcpTerminalControl"),
        )]);
    }
    app.register_fixed_bindings([
        FixedBinding::standard(
            StandardAction::Paste,
            TerminalAction::Paste,
            id!("AcpTerminalControl"),
        ),
        FixedBinding::custom(
            CustomAction::Paste,
            TerminalAction::Paste,
            "Paste",
            id!("AcpTerminalControl"),
        ),
        FixedBinding::new(
            "ctrl-shift-V",
            TerminalAction::Paste,
            id!("AcpTerminalControl"),
        ),
    ]);
}
