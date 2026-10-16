# Anvil

Anvil is a fork of [Warp](https://github.com/warpdotdev/warp)'s open-source terminal that runs
**Claude Code** and **Codex** as local agents, rendered natively in Warp's agent view.

It talks to the agents over the [Agent Client Protocol](https://agentclientprotocol.com) (ACP). There
is no Warp account and no Warp cloud: everything runs on your machine, against the `claude` and
`codex` CLIs you already have, with your own credentials. Warp's cloud-only features are hidden or
repurposed for the local agents.

> 中文简介：Anvil 是 Warp 开源客户端的一个分支，把 Claude Code 和 Codex 作为本地 ACP agent 接入，
> 用 Warp 原生的 agent 界面渲染。不依赖 Warp 账号和云服务，直接使用本机已安装的 `claude` / `codex`。

## Features

- `/acp claude` and `/acp codex` start a local agent in the current terminal's directory.
- Tool calls, file edits and commands render as Warp cards with their real status.
- Permission prompts are answered inline; the agent's permission mode is shown as a chip and cycled
  with <kbd>Shift</kbd>+<kbd>Tab</kbd> (or <kbd>⇧⌘I</kbd>).
- Model chip, context-window usage, and the agent's own `/` commands.
- Paste or attach images and files.
- A live status line ("Thinking…", "Running Bash…", elapsed time) on every turn.
- <kbd>Ctrl</kbd>+<kbd>C</kbd> or the stop button really cancels the running turn.
- Conversations are kept and can be reopened, with every question intact.

## Requirements

- macOS (the only platform tested so far)
- [Node.js](https://nodejs.org) 20 or later
- At least one agent CLI, installed and logged in:
  - [Claude Code](https://docs.anthropic.com/en/docs/claude-code): `npm install -g @anthropic-ai/claude-code`, then run `claude` once to sign in
  - [Codex](https://github.com/openai/codex): `brew install codex` or `npm install -g @openai/codex`, then run `codex` once to sign in
- To build from source: [Rust](https://rustup.rs) (stable) and Xcode command line tools

## Building from source

```bash
./script/bootstrap               # platform-specific setup (first time only)
./script/install_acp_adapters    # install the pinned Claude Code / Codex ACP adapters
cargo run -p warp --bin warp-oss # build and run Anvil
```

`install_acp_adapters` installs the adapters listed in `vendor/acp-adapters/package-lock.json` from
`https://registry.npmjs.org`. Pass `--registry <url>` to use a mirror.

Data and logs live in `~/.warp-oss/` and `~/Library/Logs/warp-oss.log`.

## Usage

In any terminal tab, type:

```
/acp claude      # Claude Code
/acp codex       # Codex
```

The agent starts in the tab's working directory. Type your request in the input box; use the mode
chip or <kbd>Shift</kbd>+<kbd>Tab</kbd> to switch between the agent's permission modes, and the
model chip to change models. Press <kbd>Esc</kbd> to leave the agent view.

Optional personalization: put a PNG at `~/.warp-oss/avatar.png` to use it as your avatar.

## Licensing

Anvil keeps Warp's licensing:

- Warp's UI framework (the `warpui_core` and `warpui` crates) is licensed under the [MIT license](LICENSE-MIT).
- The rest of the code in this repository is licensed under the [AGPL v3](LICENSE-AGPL).

Anvil is not affiliated with or endorsed by Warp. "Warp" is a trademark of Denver Technologies, Inc.
All credit for the terminal itself goes to the [Warp team](https://github.com/warpdotdev/warp) and its
contributors.

## Engineering guide

See [AGENTS.md](AGENTS.md) for the upstream engineering guide (coding style, testing, platform notes).
