# The Kitchen sends this script to a running Box on stdin with bash -s.
[ -r "$HOME/.kitchen-setup/shell.sh" ] && . "$HOME/.kitchen-setup/shell.sh"
set -eo pipefail
{
  origin=http://127.0.0.1:3773
  curl -s -m 3 -o /dev/null "$origin"
  # Each t3 call starts Node, seconds on a busy Box: the three run at once.
  out=$(mktemp -d)
  # A failed call ends the read: the others stop with it rather than run on unread.
  trap 'kill $(jobs -p) 2>/dev/null || true; rm -r "$out"' EXIT
  t3 auth pairing list --json >"$out/pairings" &
  pairings_job=$!
  t3 auth session list --json >"$out/devices" &
  devices_job=$!
  t3 auth session issue --scope orchestration:read --ttl 5m --label 'Kitchen T3' --token-only >"$out/token" &
  token_job=$!
  # T3 keeps running its version after a Launch installs another, so both are read. Neither ends the read.
  running=$(curl -fs -m 3 "$origin/.well-known/t3/environment" | jq -r '.serverVersion // empty') || running=''
  # A Launch installs a newer T3 beside the one that serves and names it in t3-next (#574).
  installed=$(cat "$HOME/.kitchen-setup/t3-next" 2>/dev/null) || installed=$(cd && mise current npm:t3) || installed=''
  wait "$pairings_job"
  wait "$devices_job"
  wait "$token_job"
  pairings=$(jq -ce 'map({id, expiresAt})' "$out/pairings")
  devices=$(jq -ce 'map({
    sessionId, issuedAt, connected, lastConnectedAt,
    client: (.client | {label, deviceType, os, browser})
  })' "$out/devices")
  token=$(grep -v '^[[:space:]]*$' "$out/token" | tail -1)
  [[ $token =~ ^[A-Za-z0-9._~+/=-]{20,}$ ]]
  threads=$(curl -fs -m 8 -H "Authorization: Bearer $token" -H 'x-t3-orchestration-protocol: 2' \
    "$origin/api/orchestration/shell" | jq -ce --argjson questions "$questions" '{threads: .threads | map({
      id, title, status, activityRunStatus, blockedOnThreadWait, hasActionableProposedPlan,
      since: (if $questions then (.pendingRuntimeRequest.createdAt // .updatedAt) else null end),
      request: (if $questions then
        if .pendingRuntimeRequest.kind == "approval" then "Review the pending approval in T3."
        elif .hasActionableProposedPlan and .pendingRuntimeRequest == null then "Review the proposed plan."
        elif .latestVisibleMessage.role == "assistant" then .latestVisibleMessage.text
        else null end
      else null end),
      pendingRuntimeRequest: (.pendingRuntimeRequest | if . then {kind} else null end),
      pendingBackgroundTasks: [.pendingBackgroundTasks[]? | select(.taskId // "" | startswith("pull-request-watch:") | not) | {kind}]
    })}')
  printf 'Pairings: %s\nDevices: %s\nThreads: %s\n' "$pairings" "$devices" "$threads"
  printf 'Versions: %s\n' "$(jq -nc --arg running "$running" --arg installed "$installed" '{running: $running, installed: $installed}')"
} </dev/null 2>/dev/null
