"""An agent that speaks the Agent Client Protocol and misbehaves on request.

Its first argument says what to do once it gets a prompt.
"""

import json
import os
import sys
import time

MODE = sys.argv[1]


def send(message):
    print(json.dumps({"jsonrpc": "2.0", **message}), flush=True)


def update(**fields):
    send({"method": "session/update", "params": {"sessionId": "s1", "update": fields}})


def ask(call_id, tool_call):
    """Asks for permission and returns the kind of answer."""
    kinds = ["allow_always", "allow_once", "reject_once"]
    options = [{"optionId": k, "kind": k, "name": k} for k in kinds]
    params = {"sessionId": "s1", "toolCall": {"toolCallId": call_id, **tool_call}, "options": options}
    send({"id": 900, "method": "session/request_permission", "params": params})
    return json.loads(sys.stdin.readline())["result"]["outcome"].get("optionId")


def write(cwd, path):
    call = {"kind": "edit", "title": "Write", "rawInput": {"filePath": path}}
    update(sessionUpdate="tool_call", toolCallId=path, status="pending", **call)
    allowed = ask(path, call) == "allow_once"
    if allowed:
        with open(os.path.join(cwd, path), "w") as f:
            f.write("written by the fake agent\n")
    update(sessionUpdate="tool_call_update", toolCallId=path, status="completed" if allowed else "failed")


def prompt(request_id, cwd):
    if MODE == "limit":
        error = {"code": 429, "message": "You have reached your usage limit. Resets in 3h."}
        send({"id": request_id, "error": error})
        return
    if MODE == "silent":
        while True:
            update(sessionUpdate="usage_update", used=1, size=2)
            time.sleep(0.2)
    if MODE == "slow_tool":
        update(sessionUpdate="tool_call", toolCallId="t", kind="read", status="in_progress")
        time.sleep(2.5)
        update(sessionUpdate="tool_call_update", toolCallId="t", status="completed")
    if MODE == "crash":
        print("Segmentation fault", file=sys.stderr, flush=True)
        os._exit(139)
    if MODE == "write":
        write(cwd, "inside.txt")
        write(cwd, "/tmp/steadloop-fake-agent-must-not-write-here")
    send({"id": request_id, "result": {"stopReason": "end_turn"}})


cwd = None
for line in sys.stdin:
    message = json.loads(line)
    method, request_id = message.get("method"), message.get("id")
    if method == "initialize":
        version = 99 if MODE == "new_protocol" else 1
        send({"id": request_id, "result": {"protocolVersion": version, "agentInfo": {"version": "7"}}})
    elif method == "session/new":
        cwd = message["params"]["cwd"]
        if MODE == "signed_out":
            send({"id": request_id, "error": {"code": -32000, "message": "Authentication required"}})
        else:
            send({"id": request_id, "result": {"sessionId": "s1"}})
    elif method == "session/prompt":
        prompt(request_id, cwd)
