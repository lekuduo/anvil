"""An ACP agent that asks for permission during a prompt and keeps talking while it waits.

Its output arriving before the answer shows that a dialog left open does not stop the client
from hearing the rest of the agent.
"""
import json
import sys

PERMISSION_ID = 100


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def reply(request_id, result):
    send({"jsonrpc": "2.0", "id": request_id, "result": result})


prompt_id = None
for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    if method == "initialize":
        reply(message["id"], {"protocolVersion": 1, "agentCapabilities": {}})
    elif method == "session/new":
        reply(message["id"], {"sessionId": "s1"})
    elif method == "session/prompt":
        prompt_id = message["id"]
        send({
            "jsonrpc": "2.0",
            "id": PERMISSION_ID,
            "method": "session/request_permission",
            "params": {
                "sessionId": "s1",
                "toolCall": {"toolCallId": "t1", "title": "Run a command", "kind": "execute"},
                "options": [
                    {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "reject", "name": "Reject", "kind": "reject_once"},
                ],
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "still here"},
                },
            },
        })
    elif message.get("id") == PERMISSION_ID and "result" in message:
        reply(prompt_id, {"stopReason": "end_turn"})
    elif "id" in message and method is not None:
        reply(message["id"], {})
