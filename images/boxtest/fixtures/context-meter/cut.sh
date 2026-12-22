#!/usr/bin/env bash
# cut.sh <transcript.jsonl> [<lines>]   a Claude Code transcript, cut to what the context meter reads: each record's
# type, and an assistant record's usage. No text of the session stays. <lines> keeps the first lines.
set -euo pipefail
head -n "${2:-1000000}" "$1" | jq -c 'select(type == "object" and .type != null)
  | {type} + (if .type == "assistant" and .message.usage != null then {message: {usage: (.message.usage
      | {input_tokens, cache_read_input_tokens, cache_creation_input_tokens, output_tokens})}} else {} end)'
