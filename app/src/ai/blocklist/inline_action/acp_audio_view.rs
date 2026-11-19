use agent_audio::{AudioPlayer, Command, State};
use warp_core::ui::Icon;
use warp_core::ui::appearance::Appearance;
use warpui::elements::{ChildView, CrossAxisAlignment, Flex, ParentElement, Text};
use warpui::{
    AppContext, Element, Entity, SingletonEntity, TypedActionView, View, ViewContext, ViewHandle,
};

use super::acp_tool_view::decode_media;
use crate::ui_components::blended_colors;
use crate::view_components::action_button::{ActionButton, ButtonSize, NakedTheme};

#[derive(Clone, Debug)]
pub enum AudioAction {
    Play,
    Pause,
    Stop,
}
pub struct AcpAudioView {
    data: String,
    player: Option<AudioPlayer>,
    buttons: Vec<ViewHandle<ActionButton>>,
    message: Option<String>,
    polling: bool,
}
impl AcpAudioView {
    pub fn new(data: String, ctx: &mut ViewContext<Self>) -> Self {
        let buttons = [
            ("Play", Icon::Play, AudioAction::Play),
            ("Pause", Icon::Stop, AudioAction::Pause),
            ("Stop", Icon::Stop, AudioAction::Stop),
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
        Self {
            data,
            player: None,
            buttons,
            message: None,
            polling: false,
        }
    }
    pub fn pause(&self) {
        if let Some(player) = &self.player {
            let _ = player.command(Command::Pause);
        }
    }
    fn poll(&mut self, ctx: &mut ViewContext<Self>) {
        if self.polling {
            return;
        }
        self.polling = true;
        ctx.spawn(
            async { warpui::r#async::Timer::after(std::time::Duration::from_millis(200)).await },
            |view, _, ctx| {
                view.polling = false;
                ctx.notify();
                if view.player.as_ref().is_some_and(|player| {
                    matches!(player.snapshot().state, State::Playing | State::Loading)
                }) {
                    view.poll(ctx);
                }
            },
        );
    }
}
impl Entity for AcpAudioView {
    type Event = ();
}
impl View for AcpAudioView {
    fn ui_name() -> &'static str {
        "AcpAudioView"
    }
    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let mut row = Flex::row().with_cross_axis_alignment(CrossAxisAlignment::Center);
        for button in &self.buttons {
            row.add_child(ChildView::new(button).finish());
        }
        let text = if let Some(player) = &self.player {
            let snapshot = player.snapshot();
            let position = snapshot.position.as_secs();
            let state = match snapshot.state {
                State::Loading => "Loading",
                State::Playing => "Playing",
                State::Paused => "Paused",
                State::Stopped => "Stopped",
                State::Ended => "Finished",
                State::Failed => "Playback failed",
            };
            if let Some(error) = snapshot.error {
                format!("{state}: {error}")
            } else {
                format!(
                    "{state} · {}:{:02}{}",
                    position / 60,
                    position % 60,
                    snapshot
                        .duration
                        .map(|duration| format!(
                            " / {}:{:02}",
                            duration.as_secs() / 60,
                            duration.as_secs() % 60
                        ))
                        .unwrap_or_default()
                )
            }
        } else {
            self.message
                .clone()
                .unwrap_or_else(|| "Audio attachment".to_owned())
        };
        row.add_child(
            Text::new(
                text,
                appearance.ui_font_family(),
                appearance.monospace_font_size(),
            )
            .with_color(blended_colors::text_sub(
                appearance.theme(),
                appearance.theme().background(),
            ))
            .finish(),
        );
        row.finish()
    }
}
impl TypedActionView for AcpAudioView {
    type Action = AudioAction;
    fn handle_action(&mut self, action: &AudioAction, ctx: &mut ViewContext<Self>) {
        match action {
            AudioAction::Play => {
                self.message = None;
                if self
                    .player
                    .as_ref()
                    .is_none_or(|player| player.snapshot().state == State::Failed)
                {
                    match decode_media(&self.data) {
                        Some(bytes) => self.player = Some(AudioPlayer::start(bytes)),
                        None => {
                            self.message =
                                Some("The audio data is invalid or too large to play.".to_owned())
                        }
                    }
                } else if let Some(player) = &self.player {
                    let _ = player.command(Command::Play);
                }
                self.poll(ctx);
            }
            AudioAction::Pause => self.pause(),
            AudioAction::Stop => {
                if let Some(player) = &self.player {
                    let _ = player.command(Command::Stop);
                }
            }
        }
        ctx.notify();
    }
}
