# Anvil

A terminal where the agent UI is native and the harness is pluggable.

## Why

Warp's agent renders a rich UI — tool call blocks, diffs, plans, permission
dialogs — but only for Warp's own agent, whose harness runs on Warp's servers.
Point Warp at Claude Code or Codex instead and the integration degrades to a
terminal: the agent's output arrives as a character stream, so the client has no
idea whether it is looking at a todo list or the output of `ls`.

Anvil keeps the native UI and swaps the harness underneath it. Claude Code,
Codex, opencode and anything else that speaks the
[Agent Client Protocol](https://agentclientprotocol.com) drive the same
conversation view, with inference and harness both staying on your machine.

## Status

Early. The current binary is a **probe**, not the terminal: it connects to a
real ACP agent, runs one prompt, and reports which parts of the protocol that
agent actually exercises. That answers the question the rest of the project
depends on — whether ACP carries enough structure to drive a rich UI.

```bash
cargo build
npm install --no-save @agentclientprotocol/claude-agent-acp

./target/debug/anvil \
  --command "./node_modules/.bin/claude-agent-acp" \
  "List the Rust source files here and say what this project does."
```

Add `--verbose` to dump every update in full rather than only tallying it.

### Observed so far

Driving Claude Code through `claude-agent-acp`:

| ACP surface | Anvil UI surface |
| --- | --- |
| `agent_message_chunk` | conversation transcript |
| `tool_call` / `tool_call_update` | tool call block, diff, terminal |
| `available_commands_update` | slash command menu |
| `usage_update` | context + cost indicator |

Tool calls carry a `kind` (`read`, `edit`, `execute`, `search`, …), which is
what lets the client render a file read differently from a shell command.

## License

Not yet chosen. Anvil will eventually incorporate AGPL-3.0 code from
[warpdotdev/warp](https://github.com/warpdotdev/warp), which constrains the
options.
