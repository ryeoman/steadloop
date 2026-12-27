#!/usr/bin/env python3
"""Runs a real agent CLI, then ends it mid-task the way a usage limit does.

REAL_CLI is the CLI to run. LIMIT_WHEN is `files:N` (N files changed in the worktree) or
`test` (the first `cargo test` finished). The CLI is then stopped, the worktree's diff is saved
to LIMIT_SNAPSHOT, and the CLI's own limit error is printed. The error lines are the ones that
`provider_failures_are_detected` in steadloop-providers uses.
"""
import json, os, subprocess, sys

cli, when = os.environ["REAL_CLI"], os.environ["LIMIT_WHEN"]


def git(*args):
    return subprocess.run(["git", *args], capture_output=True, text=True).stdout


def test_finished(line):
    if "test result:" not in line:
        return False
    # Codex reports a command and its output in one `item.completed` line. Claude sends the
    # output back as a `tool_result`.
    try:
        event = json.loads(line)
    except ValueError:
        return False
    item = event.get("item") or {}
    return (
        event.get("type") == "item.completed"
        and item.get("type") == "command_execution"
        and "cargo test" in item.get("command", "")
    ) or (event.get("type") == "user" and "tool_result" in line)


def limit_reached(line):
    if when.startswith("files:"):
        changed = git("status", "--porcelain", "-uall").splitlines()
        return len(changed) >= int(when[6:])
    return test_finished(line)


child = subprocess.Popen([cli, *sys.argv[1:]], stdout=subprocess.PIPE, text=True)
hit = False
for line in child.stdout:
    print(line, end="", flush=True)
    if limit_reached(line):
        hit = True
        break
if not hit:
    sys.exit(child.wait())

child.terminate()
try:
    child.wait(5)
except subprocess.TimeoutExpired:
    child.kill()
    child.wait()
with open(os.environ["LIMIT_SNAPSHOT"], "w") as f:
    f.write(git("diff", "HEAD"))
    for path in git("ls-files", "--others", "--exclude-standard").splitlines():
        f.write(git("diff", "--no-index", "/dev/null", path))

if os.path.basename(cli) == "claude":
    text = "API Error: Request rejected (429) · This request would exceed your account's rate limit."
    lines = [
        {"type": "assistant", "message": {"model": "<synthetic>", "content": [{"type": "text", "text": text}]},
         "parent_tool_use_id": None, "error": "rate_limit", "is_api_error_message": True, "api_error_status": 429},
        {"type": "result", "subtype": "success", "is_error": True, "api_error_status": 429,
         "terminal_reason": "api_error", "result": text},
    ]
elif os.path.basename(cli) == "codex":
    text = "You’ve hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit https://chatgpt.com/settings/usage to purchase more credits or try again later."
    lines = [{"type": "error", "message": text}, {"type": "turn.failed", "error": {"message": text}}]
else:
    text = "RESOURCE_EXHAUSTED (code 429): Resource has been exhausted (e.g. check quota)."
    lines = [{"event": "result", "result": {"status": "ERROR", "response": "", "error": text}}]
for line in lines:
    print(json.dumps(line), flush=True)
sys.exit(1)
