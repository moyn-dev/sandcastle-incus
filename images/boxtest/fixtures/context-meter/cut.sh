#!/usr/bin/env bash
# cut.sh [claude|codex|agy] <transcript.jsonl> [<lines>]   a transcript of Claude Code (the default), a Codex rollout
# or an agy transcript_full.jsonl, cut to what the context meter reads: each record's type, and the usage of a record
# that has one. No text of the session stays. <lines> keeps the first lines.
set -euo pipefail
agent=claude
case $1 in claude | codex | agy) agent=$1; shift ;; esac
case $agent in
  claude) filter='{type} + (if .type == "assistant" and .message.usage != null then {message: {usage: (.message.usage
      | {input_tokens, cache_read_input_tokens, cache_creation_input_tokens, output_tokens})}} else {} end)' ;;
  codex) filter='{type, payload: ((if .payload.type? then {type: .payload.type} else {} end)
      + if .type == "token_usage_record" then {usage: (.payload.usage | {input_tokens, cached_input_tokens, output_tokens})}
        elif .payload.type? == "token_count" and .payload.info != null then {info: {last_token_usage:
          (.payload.info.last_token_usage | {input_tokens, cached_input_tokens, output_tokens})}}
        else {} end)}' ;;
  agy) filter='{type} + (if .type == "PLANNER_RESPONSE" then {input_tokens, cache_read_tokens, output_tokens} else {} end)' ;;
esac
head -n "${2:-1000000}" "$1" | jq -c "select(type == \"object\" and .type != null) | $filter"
