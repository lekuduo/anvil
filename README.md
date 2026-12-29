# Anvil

Anvil is a fork of [Warp](https://github.com/warpdotdev/warp)'s open-source terminal that runs
**Claude Code**, **Codex** and **Google Antigravity** as local agents, rendered natively in Warp's
agent view.

It talks to the agents over the [Agent Client Protocol](https://agentclientprotocol.com) (ACP). There
is no Warp account and no Warp cloud: everything runs on your machine, against the `claude`,
`codex` and `agy` CLIs you already have, with your own credentials. Warp's cloud-only features are hidden or
repurposed for the local agents.

> 中文简介：Anvil 是 Warp 开源客户端的一个分支，把 Claude Code、Codex 和 Google Antigravity 作为本地 ACP agent 接入，
> 用 Warp 原生的 agent 界面渲染。不依赖 Warp 账号和云服务，直接使用本机已安装的 `claude` / `codex` / `agy`。

## Features

**Starting an agent**

- `/acp claude`, `/acp codex` and `/acp antigravity` start a local agent in the current terminal's
  directory.
- The avatar button beside the prompt opens the same choice with a click.
- Natural language typed into the terminal — English or Chinese, Japanese, Korean — is offered to an
  agent instead of the shell. If a sentence slips through and the shell reports "command not found",
  a **Send to agent** button (or <kbd>Ctrl</kbd>+<kbd>Enter</kbd>) hands it over.

**Working with an agent**

- Tool calls, file edits, commands and MCP tools render as Warp cards with their real status.
- Subagents get their own progress panels, with their transcripts one click away.
- Follow-ups typed while the agent works are steered into the running turn instead of waiting.
- Model chip, context-window usage, the agent's own `/` commands, and `/skills`.
- Paste or attach images and files.
- A live status line ("Thinking…", "Running Bash…", elapsed time) on every turn.

**Approvals and control**

- Permission prompts are answered inline and take keyboard focus as soon as they appear.
- A desktop notification is sent when an agent needs your approval or finishes while Anvil is in the
  background.
- The agent's permission mode is shown as a chip and cycled with <kbd>Shift</kbd>+<kbd>Tab</kbd>
  (or <kbd>⇧⌘I</kbd>); it can be switched mid-session, including to bypass mode.
- <kbd>Ctrl</kbd>+<kbd>C</kbd> or the stop button cancels the running turn. An agent that ignores the
  cancel is abandoned after a few seconds, so the conversation never stays locked.

**Conversations**

- Conversations are kept, named after their first question, and reopened where the agent left off.
- Any conversation can be forked, and its fork carried on by any of the agents.

**Terminal extras**

- **SSH Hosts** (Settings → SSH Hosts): one-click tabs to bastion hosts that sign in with a password
  plus one-time code. The password is kept in the macOS keychain, so only the code is typed, and the
  connection is reused for hours by later tabs.
- A custom avatar can be chosen in Settings.

## Requirements

- macOS on Apple silicon (the only platform tested so far)
- [Node.js](https://nodejs.org) 22 or later
- At least one agent CLI, installed and logged in:
  - [Claude Code](https://docs.anthropic.com/en/docs/claude-code): `npm install -g @anthropic-ai/claude-code`, then run `claude` once to sign in
  - [Codex](https://github.com/openai/codex): `brew install codex` or `npm install -g @openai/codex`, then run `codex` once to sign in
  - [Antigravity CLI](https://antigravity.google/product/antigravity-cli) 1.5.0 or later: `brew install --cask antigravity-cli`, then run `agy login`

## Installing a prebuilt package

Open `Anvil.dmg` and drag Anvil into Applications. The package is ad-hoc signed rather than notarized,
so macOS may refuse to open it the first time: right-click Anvil in Applications and choose **Open**,
or run

```bash
xattr -dr com.apple.quarantine /Applications/Anvil.app
```

macOS also treats each newly built package as a new app, so folder permissions (Desktop, Documents)
may need granting again in System Settings → Privacy & Security after an update.

## Building from source

You need [Rust](https://rustup.rs) (stable) and the **full Xcode**, not just the command line tools:
the GPU renderer's Metal shaders are compiled with Apple's `metal` compiler, which ships only with
Xcode. Install it once with:

```bash
xcodebuild -downloadComponent MetalToolchain
```

Then:

```bash
./script/bootstrap               # platform-specific setup (first time only)
./script/install_acp_adapters    # install the pinned Claude Code / Codex ACP adapters
cargo run -p warp --bin warp-oss # build and run Anvil
```

`install_acp_adapters` installs the adapters listed in `vendor/acp-adapters/package-lock.json` from
`https://registry.npmjs.org`. Pass `--registry <url>` to use a mirror.

For a quick type check without compiling the shaders, set `WARP_LOCAL_SKIP_METAL=1`:

```bash
WARP_LOCAL_SKIP_METAL=1 cargo check -p warp
```

To build the release app and DMG for Apple silicon:

```bash
./script/macos/bundle --channel oss --arch aarch64 --selfsign
# → target/release-lto/bundle/osx/Anvil.app and Anvil.dmg
```

## Usage

In any terminal tab, type:

```
/acp claude         # Claude Code
/acp codex          # Codex
/acp antigravity    # Google Antigravity
```

or click the avatar button beside the prompt, or just type your request in plain language.

The agent starts in the tab's working directory. Type your request in the input box; use the mode
chip or <kbd>Shift</kbd>+<kbd>Tab</kbd> to switch between the agent's permission modes, and the
model chip to change models. Press <kbd>Esc</kbd> to leave the agent view.

## Files

| Path | What it holds |
| --- | --- |
| `~/.warp-oss/settings.toml` | Settings |
| `~/.warp-oss/acp_sessions.json` | Agent sessions, so conversations can be resumed |
| `~/.warp-oss/bastions.toml` | SSH Hosts |
| `~/.warp-oss/avatar.png` | Custom avatar |
| `~/Library/Logs/warp-oss.log` | Logs |

## Licensing

Anvil keeps Warp's licensing:

- Warp's UI framework (the `warpui_core` and `warpui` crates) is licensed under the [MIT license](LICENSE-MIT).
- The rest of the code in this repository is licensed under the [AGPL v3](LICENSE-AGPL).

Anvil is not affiliated with or endorsed by Warp. "Warp" is a trademark of Denver Technologies, Inc.
All credit for the terminal itself goes to the [Warp team](https://github.com/warpdotdev/warp) and its
contributors.

## Engineering guide

See [AGENTS.md](AGENTS.md) for the upstream engineering guide (coding style, testing, platform notes).
