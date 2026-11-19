//! Session-owned PTYs shared by the ACP protocol and the native terminal controls.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::schema::v1::{
    CreateTerminalRequest, TerminalExitStatus, TerminalOutputResponse,
};
use anyhow::{Result, anyhow, bail};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::watch;

const MAX_OUTPUT: usize = 4 * 1024 * 1024;
const MAX_TERMINALS: usize = 32;
const STREAM_PRESENTATION_BYTES: usize = 64 * 1024;

#[derive(Clone)]
pub struct TerminalHost(Arc<Host>);
struct Host {
    cwd: PathBuf,
    session_id: Mutex<Option<String>>,
    terminals: Mutex<HashMap<String, Entry>>,
    closed: AtomicBool,
}
struct Entry {
    terminal: TerminalHandle,
    published: u64,
}

#[derive(Clone)]
pub struct TerminalHandle(Arc<Terminal>);
struct Terminal {
    output: Arc<Mutex<Output>>,
    io: Mutex<Option<TerminalIo>>,
    exited: watch::Receiver<bool>,
}
struct TerminalIo {
    input: std::sync::mpsc::SyncSender<Vec<u8>>,
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    running: Arc<AtomicBool>,
    #[cfg(unix)]
    pid: Option<u32>,
}
impl TerminalIo {
    fn kill(&mut self) -> Result<()> {
        if !self.running.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            if let Some(foreground) = self.master.process_group_leader()
                && foreground > 0
                && foreground != pid as i32
            {
                let _ = nix::sys::signal::killpg(
                    nix::unistd::Pid::from_raw(foreground),
                    nix::sys::signal::Signal::SIGKILL,
                );
            }
            match nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(pid as i32),
                nix::sys::signal::Signal::SIGKILL,
            ) {
                Ok(()) | Err(nix::errno::Errno::ESRCH) => return Ok(()),
                Err(error) => {
                    self.running.store(true, Ordering::Release);
                    return Err(error.into());
                }
            }
        }
        if let Err(error) = self.killer.kill() {
            self.running.store(true, Ordering::Release);
            return Err(error.into());
        }
        Ok(())
    }
}
impl Drop for TerminalIo {
    fn drop(&mut self) {
        let _ = self.kill();
    }
}
struct Output {
    bytes: Vec<u8>,
    limit: usize,
    truncated: bool,
    parser: vt100::Parser,
    status: Option<TerminalExitStatus>,
    revision: u64,
}

#[derive(Clone, Debug)]
pub struct TerminalSnapshot {
    pub output: String,
    pub screen: String,
    pub truncated: bool,
    pub exit_status: Option<TerminalExitStatus>,
    pub revision: u64,
    pub application_cursor: bool,
    pub bracketed_paste: bool,
}
impl TerminalSnapshot {
    pub fn presentation(&self) -> serde_json::Value {
        serde_json::json!({"output": self.output, "screen": self.screen, "truncated": self.truncated, "exitStatus": self.exit_status})
    }
    pub fn response(&self) -> TerminalOutputResponse {
        TerminalOutputResponse::new(&self.output, self.truncated)
            .exit_status(self.exit_status.clone())
    }
}

impl Output {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
            truncated: false,
            parser: vt100::Parser::new(24, 80, 0),
            status: None,
            revision: 1,
        }
    }
    fn append(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
        self.bytes.extend_from_slice(bytes);
        if self.bytes.len() > self.limit {
            let mut remove = self.bytes.len() - self.limit;
            while remove < self.bytes.len() && self.bytes[remove] & 0xc0 == 0x80 {
                remove += 1;
            }
            self.bytes.drain(..remove);
            self.truncated = true;
        }
        self.revision += 1;
    }
    fn snapshot(&self) -> TerminalSnapshot {
        self.snapshot_with_output(true)
    }
    fn presentation_snapshot(&self) -> TerminalSnapshot {
        self.snapshot_with_limit(
            true,
            if self.status.is_none() {
                STREAM_PRESENTATION_BYTES
            } else {
                self.limit
            },
        )
    }
    fn snapshot_with_output(&self, include_output: bool) -> TerminalSnapshot {
        self.snapshot_with_limit(include_output, self.limit)
    }
    fn snapshot_with_limit(&self, include_output: bool, limit: usize) -> TerminalSnapshot {
        let limit = limit.min(self.limit);
        let mut start = self.bytes.len().saturating_sub(limit);
        while start < self.bytes.len() && self.bytes[start] & 0xc0 == 0x80 {
            start += 1;
        }
        let mut output = if include_output {
            String::from_utf8_lossy(&self.bytes[start..]).into_owned()
        } else {
            String::new()
        };
        let mut truncated = self.truncated || start > 0;
        if output.len() > limit {
            let mut start = output.len() - limit;
            while !output.is_char_boundary(start) {
                start += 1;
            }
            output.drain(..start);
            truncated = true;
        }
        TerminalSnapshot {
            output,
            screen: self.parser.screen().contents(),
            truncated,
            exit_status: self.status.clone(),
            revision: self.revision,
            application_cursor: self.parser.screen().application_cursor(),
            bracketed_paste: self.parser.screen().bracketed_paste(),
        }
    }
}

impl TerminalHost {
    pub fn new(cwd: PathBuf) -> Self {
        Self(Arc::new(Host {
            cwd,
            session_id: Mutex::new(None),
            terminals: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
        }))
    }
    pub fn bind(&self, id: &str) {
        *self.0.session_id.lock().unwrap() = Some(id.to_owned());
    }
    pub fn validate_session(&self, id: &str) -> Result<()> {
        if self.0.session_id.lock().unwrap().as_deref() != Some(id) {
            bail!("Unknown ACP session");
        }
        Ok(())
    }
    pub fn create(&self, request: CreateTerminalRequest) -> Result<String> {
        self.validate_session(&request.session_id.to_string())?;
        let cwd = request.cwd.as_ref().unwrap_or(&self.0.cwd);
        if !cwd.is_absolute() {
            bail!("Terminal working directory must be absolute");
        }
        let mut terminals = self.0.terminals.lock().unwrap();
        if self.0.closed.load(Ordering::Acquire) {
            bail!("ACP terminal session has closed");
        }
        if terminals.len() >= MAX_TERMINALS {
            bail!("Release an existing terminal before creating another");
        }
        let pair = native_pty_system().openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let mut command = CommandBuilder::new(&request.command);
        command.args(&request.args);
        command.cwd(cwd);
        command.env("TERM", "xterm-256color");
        for variable in request.env {
            command.env(variable.name, variable.value);
        }
        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;
        let mut child = pair.slave.spawn_command(command)?;
        drop(pair.slave);
        let killer = child.clone_killer();
        #[cfg(unix)]
        let pid = child.process_id();
        let running = Arc::new(AtomicBool::new(true));
        let limit = request
            .output_byte_limit
            .unwrap_or(MAX_OUTPUT as u64)
            .min(MAX_OUTPUT as u64) as usize;
        let output = Arc::new(Mutex::new(Output::new(limit)));
        let (exited_tx, exited) = watch::channel(false);
        let (input, input_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(8);
        std::thread::spawn(move || {
            while let Ok(bytes) = input_rx.recv() {
                if writer
                    .write_all(&bytes)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        let terminal = TerminalHandle(Arc::new(Terminal {
            output: output.clone(),
            io: Mutex::new(Some(TerminalIo {
                input,
                master: pair.master,
                killer,
                running: running.clone(),
                #[cfg(unix)]
                pid,
            })),
            exited,
        }));
        let reader_output = output.clone();
        let (drained_tx, drained_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buffer = [0; 8192];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => reader_output.lock().unwrap().append(&buffer[..count]),
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            let _ = drained_tx.send(());
        });
        std::thread::spawn(move || {
            let waited = child.wait();
            running.store(false, Ordering::Release);
            let status = match waited {
                Ok(status) => TerminalExitStatus::new()
                    .exit_code(status.signal().is_none().then_some(status.exit_code()))
                    .signal(status.signal().map(str::to_owned)),
                Err(error) => {
                    TerminalExitStatus::new().signal(format!("Could not wait for process: {error}"))
                }
            };
            // A descendant may retain the slave PTY after its parent exits.
            let _ = drained_rx.recv_timeout(Duration::from_millis(200));
            let mut output = output.lock().unwrap();
            output.status = Some(status);
            output.revision += 1;
            drop(output);
            let _ = exited_tx.send(true);
        });
        let id = uuid::Uuid::new_v4().to_string();
        terminals.insert(
            id.clone(),
            Entry {
                terminal,
                published: 0,
            },
        );
        Ok(id)
    }
    pub fn get(&self, id: &str) -> Option<TerminalHandle> {
        self.0
            .terminals
            .lock()
            .unwrap()
            .get(id)
            .map(|entry| entry.terminal.clone())
    }
    pub fn request_terminal(&self, session: &str, id: &str) -> Result<TerminalHandle> {
        self.validate_session(session)?;
        self.get(id).ok_or_else(|| anyhow!("Unknown terminal"))
    }
    pub fn release(&self, id: &str) -> Result<()> {
        let entry = self
            .0
            .terminals
            .lock()
            .unwrap()
            .remove(id)
            .ok_or_else(|| anyhow!("Unknown terminal"))?;
        entry.terminal.release();
        Ok(())
    }
    pub fn shutdown(&self) {
        self.0.closed.store(true, Ordering::Release);
        for entry in self
            .0
            .terminals
            .lock()
            .unwrap()
            .drain()
            .map(|(_, entry)| entry)
        {
            entry.terminal.release();
        }
    }
    pub fn changes(&self) -> Vec<(String, TerminalSnapshot)> {
        self.0
            .terminals
            .lock()
            .unwrap()
            .iter_mut()
            .filter_map(|(id, entry)| {
                let output = entry.terminal.0.output.lock().unwrap();
                if output.revision == entry.published {
                    return None;
                }
                entry.published = output.revision;
                Some((id.clone(), output.presentation_snapshot()))
            })
            .collect()
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        for entry in self.terminals.get_mut().unwrap().values() {
            entry.terminal.release();
        }
    }
}
impl TerminalHandle {
    pub fn snapshot(&self) -> TerminalSnapshot {
        self.0.output.lock().unwrap().snapshot()
    }
    pub fn presentation_snapshot(&self) -> TerminalSnapshot {
        self.0.output.lock().unwrap().presentation_snapshot()
    }
    pub fn visual_snapshot(&self) -> TerminalSnapshot {
        self.0.output.lock().unwrap().snapshot_with_output(false)
    }
    pub fn revision(&self) -> u64 {
        self.0.output.lock().unwrap().revision
    }
    pub fn write(&self, data: &[u8]) -> Result<()> {
        if self.0.output.lock().unwrap().status.is_some() {
            bail!("Terminal has exited");
        }
        if data.len() > 1024 * 1024 {
            bail!("Terminal input exceeds 1 MiB");
        }
        let io = self.0.io.lock().unwrap();
        let io = io
            .as_ref()
            .ok_or_else(|| anyhow!("Terminal has been released"))?;
        io.input
            .try_send(data.to_vec())
            .map_err(|_| anyhow!("Terminal input is busy or closed"))?;
        Ok(())
    }
    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        let rows = rows.clamp(1, 200);
        let cols = cols.clamp(1, 400);
        let io = self.0.io.lock().unwrap();
        io.as_ref()
            .ok_or_else(|| anyhow!("Terminal has been released"))?
            .master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })?;
        let mut output = self.0.output.lock().unwrap();
        output.parser.set_size(rows, cols);
        output.revision += 1;
        Ok(())
    }
    pub fn kill(&self) -> Result<()> {
        let mut io = self.0.io.lock().unwrap();
        if let Some(io) = io.as_mut() {
            io.kill()?;
        }
        Ok(())
    }
    fn release(&self) {
        self.0.io.lock().unwrap().take();
    }
    pub async fn wait(&self) -> Result<TerminalExitStatus> {
        let mut exited = self.0.exited.clone();
        exited
            .wait_for(|exited| *exited)
            .await
            .map_err(|_| anyhow!("Terminal monitor has stopped"))?;
        self.snapshot()
            .exit_status
            .ok_or_else(|| anyhow!("No terminal exit status"))
    }
}

/// Encodes terminal keys without re-running or wrapping the agent's command.
pub fn key_input(
    key: &str,
    text: &str,
    ctrl: bool,
    alt: bool,
    application_cursor: bool,
) -> Option<String> {
    let cursor_prefix = if application_cursor { "\x1bO" } else { "\x1b[" };
    let encoded = if ctrl {
        match key {
            "space" | "@" => "\0".to_owned(),
            "?" => "\x7f".to_owned(),
            _ if key.len() == 1
                && matches!(key.as_bytes()[0].to_ascii_uppercase(), b'A'..=b'Z' | b'['..=b'_') =>
            {
                ((key.as_bytes()[0].to_ascii_uppercase() & 0x1f) as char).to_string()
            }
            _ => return None,
        }
    } else {
        match key {
            "enter" | "return" => "\r".to_owned(),
            "tab" => "\t".to_owned(),
            "backspace" => "\x7f".to_owned(),
            "escape" => "\x1b".to_owned(),
            "up" => format!("{cursor_prefix}A"),
            "down" => format!("{cursor_prefix}B"),
            "right" => format!("{cursor_prefix}C"),
            "left" => format!("{cursor_prefix}D"),
            "home" => format!("{cursor_prefix}H"),
            "end" => format!("{cursor_prefix}F"),
            "delete" => "\x1b[3~".to_owned(),
            "insert" => "\x1b[2~".to_owned(),
            "pageup" => "\x1b[5~".to_owned(),
            "pagedown" => "\x1b[6~".to_owned(),
            "f1" => "\x1bOP".to_owned(),
            "f2" => "\x1bOQ".to_owned(),
            "f3" => "\x1bOR".to_owned(),
            "f4" => "\x1bOS".to_owned(),
            "f5" => "\x1b[15~".to_owned(),
            "f6" => "\x1b[17~".to_owned(),
            "f7" => "\x1b[18~".to_owned(),
            "f8" => "\x1b[19~".to_owned(),
            "f9" => "\x1b[20~".to_owned(),
            "f10" => "\x1b[21~".to_owned(),
            "f11" => "\x1b[23~".to_owned(),
            "f12" => "\x1b[24~".to_owned(),
            _ if !text.is_empty() => text.to_owned(),
            _ => return None,
        }
    };
    Some(if alt {
        format!("\x1b{encoded}")
    } else {
        encoded
    })
}

#[cfg(test)]
#[path = "terminal_tests.rs"]
mod tests;
