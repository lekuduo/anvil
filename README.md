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

# Either harness works; Anvil does not care which.
npm install --no-save @agentclientprotocol/claude-agent-acp
npm install --no-save @agentclientprotocol/codex-acp

./target/debug/anvil \
  --command "./node_modules/.bin/codex-acp" \
  "List the Rust source files here and say what this project does."
```

Add `--verbose` to dump every update in full rather than only tallying it.

### What the probe found

The same binary drives Claude Code and Codex with no code change — only a
different `--command`. That is the thesis, and it holds.

| ACP surface | Anvil UI surface | Claude | Codex |
| --- | --- | --- | --- |
| `agent_message_chunk` | conversation transcript | yes | yes |
| `tool_call` / `tool_call_update` | tool call block, diff, terminal | yes | yes |
| `usage_update` | context + cost indicator | yes | yes |
| `available_commands_update` | slash command menu | yes | yes |
| `permission_request` | permission dialog | yes | — |
| `agent_thought_chunk` | reasoning block | — | yes |
| `session_info_update` | conversation title | — | yes |
| `plan` | plan panel | — | — |
| `current_mode_update` | mode indicator | — | — |
| `config_option_update` | model / config selector | — | — |

Three results matter.

Tool calls carry a `kind` — `read`, `edit`, `execute` and `search` have all
appeared — which is what lets a client render a file read differently from a
shell command. A character stream carries no such distinction, which is why a
terminal cannot do better than printing it.

Permission requests arrive as structured options rather than prose. A real run
produced three: *Yes*, *Yes, allow all edits during this session*, and *No*,
each with its own identifier. That is a dialog with three buttons, not a prompt
asking the user to type a number.

The two harnesses exercise different surfaces for comparable prompts. Codex
streams reasoning and session metadata that Claude does not; Claude asked for
permission where Codex did not. A client cannot assume any particular surface
will arrive, which is why the report lists all of them.

`plan` stayed silent across six runs, including prompts that named the
`update_plan` tool outright. Both adapters implement it — the string appears in
their compiled output — so this is a matter of models rarely choosing to use
their planning tool, not of protocol reach. A plan panel is worth building, but
should not be assumed to be the primary surface.

## License

Not yet chosen. Anvil will eventually incorporate AGPL-3.0 code from
[warpdotdev/warp](https://github.com/warpdotdev/warp), which constrains the
options.
