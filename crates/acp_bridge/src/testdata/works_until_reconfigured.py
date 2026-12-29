"""An ACP agent whose turn goes on until one of its settings is changed.

The turn ending shows that the change reached the agent while it was still working.
"""
import json
import sys


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def reply(request_id, result):
    send({"jsonrpc": "2.0", "id": request_id, "result": result})


def options(effort):
    return [{
        "id": "effort",
        "name": "Effort",
        "category": "thought_level",
        "type": "select",
        "currentValue": effort,
        "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}],
    }]


prompt_id = None
for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    if method == "initialize":
        reply(message["id"], {"protocolVersion": 1, "agentCapabilities": {}})
    elif method == "session/new":
        reply(message["id"], {"sessionId": "s1", "configOptions": options("low")})
    elif method == "session/prompt":
        prompt_id = message["id"]
    elif method == "session/set_config_option":
        reply(message["id"], {"configOptions": options(message["params"]["value"])})
        if prompt_id is not None:
            reply(prompt_id, {"stopReason": "end_turn"})
            prompt_id = None
    elif "id" in message and method is not None:
        reply(message["id"], {})
