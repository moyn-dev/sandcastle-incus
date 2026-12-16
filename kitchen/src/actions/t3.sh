# The Kitchen sends this script to a running Box on stdin with bash -s.
[ -r "$HOME/.kitchen-setup/shell.sh" ] && . "$HOME/.kitchen-setup/shell.sh"
set -eo pipefail
{
  origin=http://127.0.0.1:3773
  curl -s -m 3 -o /dev/null "$origin"
  pairings=$(t3 auth pairing list --json | jq -ce 'map({id, expiresAt})')
  devices=$(t3 auth session list --json | jq -ce 'map({
    sessionId, issuedAt, connected, lastConnectedAt,
    client: (.client | {label, deviceType, os, browser})
  })')
  token=$(t3 auth session issue --scope orchestration:read --ttl 5m --label 'Kitchen T3' --token-only | grep -v '^[[:space:]]*$' | tail -1)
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
      pendingRuntimeRequest: (.pendingRuntimeRequest | if . then {kind} else null end)
    })}')
  printf 'Pairings: %s\nDevices: %s\nThreads: %s\n' "$pairings" "$devices" "$threads"
} </dev/null 2>/dev/null
