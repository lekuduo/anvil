//! Bastion hosts the user signs in to with a password and a one-time code.
//!
//! A bastion asks for the password and the code as one string. The password
//! is kept in the macOS keychain and the code is typed each time, so signing
//! in takes only the code. The connection is then held open by ssh itself
//! (`ControlMaster`/`ControlPersist`) and reused for hours, so a second tab
//! to the same bastion asks for nothing at all.
//!
//! Bastions are listed in `bastions.toml` beside the other user data:
//!
//! ```toml
//! [[bastions]]
//! name = "relay00"
//! host = "relay00.example.com"
//! user = "me"
//! # port = 22
//! # Extra `-o` options, for bastions older than the local ssh expects.
//! ssh_options = ["HostKeyAlgorithms=+ssh-rsa"]
//! ```
//!
//! Each is offered in the new-tab menu as a tab config. When ssh then stops
//! echoing to read the password, the stored password and the code typed for
//! that tab are sent together, once.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::tab_configs::tab_config::{
    TabConfig, TabConfigPaneNode, TabConfigPaneType, TabConfigParam,
};

/// The tab config parameter the one-time code is typed into.
pub(crate) const OTP_PARAM: &str = "动态口令";

/// The keychain service the passwords are stored under, one item per account.
const KEYCHAIN_SERVICE: &str = "Anvil Bastion";

/// How long ssh holds a signed-in connection open for reuse.
const CONNECTION_PERSIST: &str = "8h";

/// How long a code typed for a tab waits for ssh to ask for it. Codes
/// expire within a minute or so anyway; one left over must not be sent to
/// some later prompt.
const CODE_LIFETIME: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct Bastion {
    pub(crate) name: String,
    pub(crate) host: String,
    pub(crate) user: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) port: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) ssh_options: Vec<String>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct BastionsFile {
    #[serde(default)]
    bastions: Vec<Bastion>,
}

impl Bastion {
    /// Who signs in where: the keychain account and ssh destination.
    pub(crate) fn account(&self) -> String {
        format!("{}@{}", self.user, self.host)
    }

    /// The options every connection to this bastion is made with: the
    /// bastion's own, then those that share one signed-in connection.
    fn ssh_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        for option in &self.ssh_options {
            args.push("-o".to_owned());
            args.push(option.clone());
        }
        for option in [
            "ControlMaster=auto".to_owned(),
            format!("ControlPath={}", control_path_template()),
            format!("ControlPersist={CONNECTION_PERSIST}"),
            "ServerAliveInterval=30".to_owned(),
        ] {
            args.push("-o".to_owned());
            args.push(option);
        }
        if let Some(port) = self.port {
            args.push("-p".to_owned());
            args.push(port.to_string());
        }
        args
    }

    /// The command a tab to this bastion runs.
    pub(crate) fn ssh_command(&self) -> String {
        // `command` bypasses the bootstrap's `ssh` wrapper, which sends its setup script as a
        // remote command; bastions accept only an interactive shell and reject the exec request.
        let mut words = vec!["command".to_owned(), "ssh".to_owned()];
        words.extend(self.ssh_args());
        words.push(self.account());
        shell_words::join(words)
    }

    /// Whether ssh already holds a signed-in connection to this bastion, so
    /// a new tab needs no code.
    pub(crate) fn is_connected(&self) -> bool {
        std::process::Command::new("ssh")
            .args(self.ssh_args())
            .args(["-O", "check"])
            .arg(self.account())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    /// Closes the signed-in connection ssh holds, so the next tab signs in
    /// again.
    pub(crate) fn disconnect(&self) {
        let _ = std::process::Command::new("ssh")
            .args(self.ssh_args())
            .args(["-O", "exit"])
            .arg(self.account())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }

    /// The new-tab menu entry for this bastion. One that needs signing in
    /// asks for the code first, through the tab config's parameter form.
    pub(crate) fn tab_config(&self, needs_code: bool) -> TabConfig {
        let mut params = HashMap::new();
        if needs_code {
            params.insert(
                OTP_PARAM.to_owned(),
                TabConfigParam {
                    description: Some(format!("{} 的动态口令（密码会自动填入）", self.name)),
                    default: None,
                    param_type: Default::default(),
                },
            );
        }
        TabConfig {
            name: format!("SSH · {}", self.name),
            title: Some(self.name.clone()),
            color: None,
            panes: vec![TabConfigPaneNode {
                id: "main".to_owned(),
                pane_type: Some(TabConfigPaneType::Terminal),
                split: None,
                children: None,
                is_focused: None,
                directory: None,
                commands: Some(vec![self.ssh_command()]),
                shell: None,
            }],
            params,
            source_path: None,
        }
    }
}

/// Where ssh keeps the shared connections. Private to the user, since a
/// connection there can be reused without signing in.
fn control_dir() -> PathBuf {
    warp_core::paths::data_dir().join("ssh")
}

fn control_path_template() -> String {
    control_dir().join("%C").to_string_lossy().into_owned()
}

fn list_path() -> PathBuf {
    warp_core::paths::data_dir().join("bastions.toml")
}

/// The bastions listed in `bastions.toml`, or none.
pub(crate) fn load() -> Vec<Bastion> {
    let path = list_path();
    let Ok(contents) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    match toml::from_str::<BastionsFile>(&contents) {
        Ok(file) => {
            if !file.bastions.is_empty() {
                ensure_control_dir();
            }
            file.bastions
        }
        Err(error) => {
            log::warn!("ignoring unreadable bastion list at {path:?}: {error}");
            Vec::new()
        }
    }
}

/// Replaces the bastion list. Passwords are not part of it; see
/// [`set_password`].
pub(crate) fn save(bastions: &[Bastion]) -> anyhow::Result<()> {
    let file = BastionsFile {
        bastions: bastions.to_vec(),
    };
    let path = list_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, toml::to_string_pretty(&file)?)?;
    Ok(())
}

fn ensure_control_dir() {
    let dir = control_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
}

/// The bastion a tab is signing in to, judged by the command it ran.
pub(crate) fn bastion_for_command(command: &str) -> Option<Bastion> {
    let command = command.trim();
    load()
        .into_iter()
        .find(|bastion| bastion.ssh_command() == command)
}

/// The bastion a tab config connects to, if it is one.
fn bastion_for_tab(tab_config: &TabConfig) -> Option<Bastion> {
    tab_config
        .panes
        .iter()
        .filter_map(|pane| pane.commands.as_ref())
        .flatten()
        .find_map(|command| bastion_for_command(command))
}

/// Passwords read ahead of signing in, by account.
static PREFETCHED_PASSWORDS: LazyLock<Mutex<HashMap<String, (String, Instant)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Reads the password for a bastion tab before its code is asked for.
///
/// Reading it can raise the keychain's own permission dialog. Answering
/// that after typing the code let the code expire before it was sent, so
/// the dialog comes first and the code goes out the moment it is typed.
pub(crate) fn prefetch_password_for_tab(tab_config: &TabConfig) {
    let Some(bastion) = bastion_for_tab(tab_config) else {
        return;
    };
    let account = bastion.account();
    if let Some(password) = keychain_password(&account) {
        // Once the user has let this build read it, take the item over so
        // the next read does not ask again.
        if let Err(error) = set_password(&account, &password) {
            log::warn!("could not take over the bastion password for {account}: {error}");
        }
        prefetched_passwords().insert(account, (password, Instant::now()));
    }
}

fn prefetched_passwords() -> std::sync::MutexGuard<'static, HashMap<String, (String, Instant)>> {
    PREFETCHED_PASSWORDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The password read ahead for `account`, once and while fresh, or else
/// the one in the keychain.
fn take_password(account: &str) -> Option<String> {
    match prefetched_passwords().remove(account) {
        Some((password, read_at)) if read_at.elapsed() < CODE_LIFETIME => Some(password),
        _ => keychain_password(account),
    }
}

/// Codes typed for tabs that have not yet been asked for them, by account.
static PENDING_CODES: LazyLock<Mutex<HashMap<String, (String, Instant)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Holds the code typed for a bastion tab until ssh asks for it.
pub(crate) fn hold_code_for_tab(tab_config: &TabConfig, code: &str) {
    let code = code.trim();
    if code.is_empty() {
        return;
    }
    let Some(bastion) = bastion_for_tab(tab_config) else {
        return;
    };
    pending_codes().insert(bastion.account(), (code.to_owned(), Instant::now()));
}

/// The code held for `account`, once: a second prompt means the first
/// attempt failed, and sending it again would only count another failure.
fn take_code(account: &str) -> Option<String> {
    let (code, held_at) = pending_codes().remove(account)?;
    (held_at.elapsed() < CODE_LIFETIME).then_some(code)
}

fn pending_codes() -> std::sync::MutexGuard<'static, HashMap<String, (String, Instant)>> {
    PENDING_CODES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The password stored for `account`, if one is.
fn keychain_password(account: &str) -> Option<String> {
    match security_framework::passwords::get_generic_password(KEYCHAIN_SERVICE, account) {
        Ok(bytes) => String::from_utf8(bytes).ok().filter(|password| !password.is_empty()),
        Err(_) => {
            log::info!("no bastion password in the keychain for {account}");
            None
        }
    }
}

/// Whether a password is stored for `account`.
///
/// Looks the item up without reading the password, so the keychain does
/// not ask the user to allow it: only the secret is guarded, not that it
/// exists.
pub(crate) fn has_password(account: &str) -> bool {
    use security_framework::item::{ItemClass, ItemSearchOptions, Limit};
    ItemSearchOptions::new()
        .class(ItemClass::generic_password())
        .service(KEYCHAIN_SERVICE)
        .account(account)
        .load_attributes(true)
        .limit(Limit::Max(1))
        .search()
        .is_ok_and(|items| !items.is_empty())
}

/// Stores `password` for `account`, replacing any stored before.
///
/// The item is created afresh rather than updated. The keychain lets the
/// app that created an item read it without asking; updating one keeps its
/// creator, so an item made by an earlier build — or by another tool — went
/// on asking, twice, on every read.
pub(crate) fn set_password(account: &str, password: &str) -> anyhow::Result<()> {
    delete_password(account);
    security_framework::passwords::set_generic_password(
        KEYCHAIN_SERVICE,
        account,
        password.as_bytes(),
    )?;
    Ok(())
}

/// Moves the password stored for `from` to `to`, for a bastion whose
/// address or user changed.
pub(crate) fn move_password(from: &str, to: &str) {
    if let Some(password) = keychain_password(from)
        && set_password(to, &password).is_ok()
    {
        delete_password(from);
    }
}

/// Forgets the password stored for `account`, if any.
pub(crate) fn delete_password(account: &str) {
    let _ = security_framework::passwords::delete_generic_password(KEYCHAIN_SERVICE, account);
}

/// What to type into a password prompt raised by `command`: the stored
/// password followed by the code typed for the tab. Nothing when the tab is
/// not a bastion, no code is waiting, or no password is stored — the user
/// then types it all as usual.
pub(crate) fn sign_in_input(command: &str) -> Option<String> {
    let bastion = bastion_for_command(command)?;
    let account = bastion.account();
    let code = take_code(&account)?;
    let password = take_password(&account)?;
    log::info!("signing in to bastion {}", bastion.name);
    Some(format!("{password}{code}\r"))
}

#[cfg(test)]
#[path = "bastion_tests.rs"]
mod tests;
