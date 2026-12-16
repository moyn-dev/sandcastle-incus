# Stub: the real script replaces this file. It prints the shape the Kitchen reads.
import json

print(json.dumps({
    "agents": {"claude": {"input": 123, "output": 45}, "codex": {"input": 0, "output": 0}},
    "tool_calls": 140,
    "tool_errors": 7,
    "prompts": 5,
    "last_prompt": {"at": "2026-12-16T19:13:06.671Z", "text": "first line of the newest prompt"},
    "last_tool": {"at": "2026-12-16T19:35:27.281Z", "kind": "command_execution", "text": "cargo test", "failed": False},
}))
