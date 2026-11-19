//! Audio attachment playback. Device and decoder work stay off the UI thread.

use std::io::Cursor;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use anyhow::{Result, anyhow};
use rodio::{Decoder, DeviceSinkBuilder, Player, Source};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Loading,
    Playing,
    Paused,
    Stopped,
    Ended,
    Failed,
}
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub state: State,
    pub position: Duration,
    pub duration: Option<Duration>,
    pub error: Option<String>,
}
#[derive(Clone, Copy)]
pub enum Command {
    Play,
    Pause,
    Stop,
}
pub struct AudioPlayer {
    commands: mpsc::Sender<Command>,
    snapshot: Arc<Mutex<Snapshot>>,
}
impl AudioPlayer {
    /// Opens the output device only after the user requests playback.
    pub fn start(bytes: Vec<u8>) -> Self {
        let (commands, receiver) = mpsc::channel();
        let snapshot = Arc::new(Mutex::new(Snapshot {
            state: State::Loading,
            position: Duration::ZERO,
            duration: None,
            error: None,
        }));
        let output = snapshot.clone();
        std::thread::spawn(move || {
            if let Err(error) = playback(bytes, receiver, &output) {
                let mut snapshot = output.lock().unwrap();
                snapshot.state = State::Failed;
                snapshot.error = Some(error.to_string());
            }
        });
        Self { commands, snapshot }
    }
    pub fn command(&self, command: Command) -> Result<()> {
        self.commands
            .send(command)
            .map_err(|_| anyhow!("Audio playback has ended"))
    }
    pub fn snapshot(&self) -> Snapshot {
        self.snapshot.lock().unwrap().clone()
    }
}

fn decoder(bytes: Arc<[u8]>) -> Result<Decoder<Cursor<Arc<[u8]>>>> {
    Ok(Decoder::try_from(Cursor::new(bytes))?)
}

fn playback(
    bytes: Vec<u8>,
    receiver: mpsc::Receiver<Command>,
    output: &Mutex<Snapshot>,
) -> Result<()> {
    let bytes: Arc<[u8]> = bytes.into();
    let source = decoder(bytes.clone())?;
    let duration = source.total_duration();
    let mut sink = DeviceSinkBuilder::open_default_sink()?;
    sink.log_on_drop(false);
    let player = Player::connect_new(sink.mixer());
    player.append(source);
    output.lock().unwrap().state = State::Playing;
    output.lock().unwrap().duration = duration;
    loop {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(Command::Play) => {
                if player.empty() {
                    player.append(decoder(bytes.clone())?);
                }
                player.play();
                output.lock().unwrap().state = State::Playing;
            }
            Ok(Command::Pause) => {
                player.pause();
                output.lock().unwrap().state = State::Paused;
            }
            Ok(Command::Stop) => {
                player.clear();
                let mut snapshot = output.lock().unwrap();
                snapshot.state = State::Stopped;
                snapshot.position = Duration::ZERO;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        let mut snapshot = output.lock().unwrap();
        if matches!(snapshot.state, State::Playing | State::Paused) {
            snapshot.position = player.get_pos();
            if player.empty() {
                snapshot.state = State::Ended;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
