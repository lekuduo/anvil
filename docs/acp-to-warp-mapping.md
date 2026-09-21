# Mapping ACP onto Warp's conversation model

Anvil renders ACP agents in Warp's native conversation UI. That requires
translating between two protocols that were designed independently. This
document records what each side offers and how they line up, based on reading
both schemas and probing real agents.

Everything here is evidence from the code, not a proposal. The design decisions
it implies are called out as open questions at the end.

## The two vocabularies

**ACP** delivers `session/update` notifications during a prompt turn. The stable
v1 set is in `agent-client-protocol-schema`'s `v1::SessionUpdate`.

**Warp** models a conversation as tasks containing messages, mutated by
`client_action::Action` from `warp_multi_agent_api`. The rich UI lives inside
`Message.message`, a oneof whose variants each render differently.

Warp's action layer is transactional — `BeginTransaction`, `CommitTransaction`
and `RollbackTransaction` bracket a group of mutations so a failed turn can be
discarded rather than leaving half-rendered output. ACP has no equivalent, so
Anvil decides transaction boundaries itself.

## Surface mapping

| ACP `SessionUpdate` | Warp `Message` variant | Notes |
| --- | --- | --- |
| `user_message_chunk` | `UserQuery` | |
| `agent_message_chunk` | `AgentOutput` | streams via `AppendToMessageContent` |
| `agent_thought_chunk` | `AgentReasoning` | |
| `tool_call` | `ToolCall` | |
| `tool_call_update` | `ToolCallResult` | or `UpdateTaskMessage` for status-only changes |
| `plan` | `UpdateTodos` | |
| `usage_update` | `ContextWindow`, `RequestCharges` | |
| `session_info_update` | `UpdateTaskSummary`, `UpdateTaskDescription` | |

The streaming models agree. ACP sends content in chunks that append to a
message identified by id; Warp's `AppendToMessageContent` appends to a message
under a field mask. Both also allow replacing accumulated content outright,
which matters for agents that revise a message mid-stream.

## Where the two disagree

**Permission requests.** ACP treats permission as an interactive
request-response: the agent sends `session/request_permission` with named
options and waits for the client to choose one. A probe run produced three
options — *Yes*, *Yes, allow all edits during this session*, *No* — each with
its own identifier.

Warp has no matching inbound request. Its protocol records permission as an
*outcome*: `PermissionDenied` on a command result, `Approved` for computer use.
Warp's own agent decides permission client-side from the user's configured
profile, then reports what happened.

So this is the one surface that needs building rather than mapping. Warp
already has the UI — it just has to be reachable from an inbound ACP request
and produce a response.

**Warp-only variants.** `CodeReview`, `UpdateReviewComments`, `ArtifactEvent`,
`InvokeSkill`, `MessagesReceivedFromAgents` and `OrchestrationConfigSnapshot`
have no ACP counterpart. Most belong to cloud features Anvil does not carry
over. Code review is the exception: it is a local feature with no way for an
ACP agent to drive it.

**ACP-only updates.** `available_commands_update` and `current_mode_update`
have no obvious Warp message. Slash commands and modes may be client-side
concepts in Warp rather than things the agent announces.

## What agents actually send

Probing real harnesses matters because the protocol is a superset of what any
agent uses. Across several prompts:

| Surface | Claude Code | Codex |
| --- | --- | --- |
| `agent_message_chunk` | yes | yes |
| `tool_call` / `tool_call_update` | yes | yes |
| `usage_update` | yes | yes |
| `available_commands_update` | yes | yes |
| `permission_request` | yes | — |
| `agent_thought_chunk` | — | yes |
| `session_info_update` | — | yes |
| `plan` | — | — |

Tool calls carry a `kind`: `read`, `edit`, `execute` and `search` have all
appeared. That distinction is what lets a client render a file read differently
from a shell command.

`plan` stayed silent across six runs, including prompts naming the
`update_plan` tool outright, though both adapters implement it. Models rarely
reach for their planning tool. `UpdateTodos` is worth wiring up, but the UI
should not assume it arrives.

## How Warp drives these harnesses today

Upstream already has harness drivers for Claude Code, Codex and Gemini under
`app/src/ai/agent_sdk/driver/harness/`, and a `Harness` enum covering all of
them. They serve cloud runs and orchestration child agents, not the interactive
conversation.

The interactive path is why the integration degrades. `claude_code.rs` builds
its command as:

```
{cli} --session-id {uuid} --dangerously-skip-permissions < {prompt_file}
```

No `--output-format stream-json`, so Claude runs in its interactive TTY mode
and the client receives a character stream. Permission prompts are suppressed
outright rather than rendered. Structure is recovered afterwards by reading
`~/.claude/*.jsonl` for persistence.

ACP replaces that with live structured events, which is what makes native
rendering possible at all.

## Open questions

1. Where does an inbound permission request surface, and how does its answer
   travel back? Warp's own permission UI is the obvious host, but the
   request-response shape has no precedent in its action protocol.
2. Should Anvil produce `client_action::Action` values, or construct
   conversation state directly? The action layer carries transaction semantics
   worth keeping, but was designed for a server that batches differently than
   ACP streams.
3. Do slash commands and session modes belong in the conversation model, or
   are they client-side state that ACP updates should configure?
