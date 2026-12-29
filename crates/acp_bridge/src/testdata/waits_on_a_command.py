"""An ACP agent that runs a slow command in the client's terminal and talks while it waits.

Its output arriving before the command ends shows that waiting on a command does not stop the
client from hearing the rest of the agent.
"""
import json
import sys

CREATE_ID = 200
WAIT_ID = 201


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
            "id": CREATE_ID,
            "method": "terminal/create",
            "params": {"sessionId": "s1", "command": "sleep", "args": ["5"]},
        })
    elif message.get("id") == CREATE_ID and "result" in message:
        send({
            "jsonrpc": "2.0",
            "id": WAIT_ID,
            "method": "terminal/wait_for_exit",
            "params": {"sessionId": "s1", "terminalId": message["result"]["terminalId"]},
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
    elif message.get("id") == WAIT_ID:
        reply(prompt_id, {"stopReason": "end_turn"})
    elif "id" in message and method is not None:
        reply(message["id"], {})
