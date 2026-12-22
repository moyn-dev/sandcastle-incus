# The Kitchen sends this script to a running Box on stdin with bash -s, after the lines that set
# thread (the old thread's id) and note (the new thread's first message, possibly empty).
# It hands the old T3 thread off to a new one: T3 forks it, the note starts the fork, the old
# thread settles. Prints one JSON line: {"thread","from","link"}, or {"error"} and exits 1.
#
# T3 0.1.13 copies the provider's whole conversation (native_fork) when the fork keeps the old
# thread's provider instance, and seeds it with a summary of the thread (full_thread_summary) only
# when the instance differs. So the fork runs on a twin instance of the same driver and model:
# `<instance>-handoff`, created once, and a thread on a twin hands off back to its base instance.
[ -r "$HOME/.kitchen-setup/shell.sh" ] && . "$HOME/.kitchen-setup/shell.sh"
set -eo pipefail
# bash -s reads the script from stdin: the block is read whole before a command could read stdin.
{
  # After the fork the new thread exists: a failure names it, so nobody hands the thread off twice.
  fail() {
    jq -nc --arg e "$1" --arg t "${new:-}" '{error: $e} + if $t == "" then {} else {thread: $t} end'
    exit 1
  }
  origin=http://127.0.0.1:3773
  issued=$(t3 auth session issue --scope orchestration:read --scope orchestration:operate --scope providers:manage \
    --ttl 5m --label 'Kitchen handoff' --json </dev/null 2>/dev/null) || fail "T3 did not answer."
  token=$(jq -er .token <<<"$issued")
  session=$(jq -er .sessionId <<<"$issued")
  trap 't3 auth session revoke "$session" >/dev/null 2>&1 </dev/null || true' EXIT
  [[ $token =~ ^[A-Za-z0-9._~+/=-]{20,}$ ]]

  # T3 takes these commands only over its websocket RPC: each takes a one-use ticket and one Request
  # frame. Prints the call's value.
  rpc() {
    local ticket
    ticket=$(curl -fs -m 5 -X POST -H "Authorization: Bearer $token" "$origin/api/auth/websocket-ticket/rpc" | jq -er .ticket)
    node --input-type=module -e '
      const [origin, ticket, tag, payload] = process.argv.slice(1);
      const ws = new WebSocket(`${origin.replace(/^http/, "ws")}/ws?orchestrationProtocol=2&wsTicket=${encodeURIComponent(ticket)}`);
      const timer = setTimeout(() => { console.error("T3 did not answer"); process.exit(3); }, 30000);
      ws.onopen = () => ws.send(JSON.stringify({ _tag: "Request", id: "1", tag, payload: JSON.parse(payload), headers: [] }));
      ws.onerror = () => { console.error("T3 websocket failed"); process.exit(4); };
      ws.onmessage = (event) => {
        for (const frame of [].concat(JSON.parse(String(event.data)))) {
          if (frame._tag === "Ping") ws.send(JSON.stringify({ _tag: "Pong" }));
          if (frame._tag !== "Exit" && frame._tag !== "Defect") continue;
          clearTimeout(timer);
          ws.close();
          if (frame._tag === "Exit" && frame.exit._tag === "Success") console.log(JSON.stringify(frame.exit.value ?? null));
          else { console.error(JSON.stringify(frame)); process.exitCode = 1; }
        }
      };' "$origin" "$ticket" "$1" "$2"
  }
  dispatch() { rpc orchestration.dispatchCommand "$(jq -c --arg c "$(uuid)" '. + {commandId: $c}' <<<"$1")" >/dev/null; }
  uuid() { cat /proc/sys/kernel/random/uuid; }

  old=$(curl -fs -m 8 -H "Authorization: Bearer $token" -H 'x-t3-orchestration-protocol: 2' \
    "$origin/api/orchestration/threads/$(jq -rn --arg t "$thread" '$t | @uri')") || fail "No such thread."
  selection=$(jq -ce '.projection.thread.modelSelection | select(.instanceId and .model)' <<<"$old") ||
    fail "The thread has no agent to hand off from."
  instance=$(jq -r .instanceId <<<"$selection")
  if [[ $instance == *-handoff ]]; then twin=${instance%-handoff}; else twin=$instance-handoff; fi

  settings=$(rpc server.getSettings '{}')
  if [[ $twin == *-handoff ]] && ! jq -e --arg t "$twin" '.providerInstances[$t].enabled == true' <<<"$settings" >/dev/null; then
    # A twin copies its base's driver and settings; T3 hides secrets from clients, so a base whose
    # settings hold one cannot be copied.
    base=$(jq -c --arg i "$instance" '.providerInstances[$i] // {driver: $i}' <<<"$settings")
    grep -q '••' <<<"$base" && fail "The agent's T3 provider instance holds a secret; T3 cannot copy it for a handoff."
    rpc server.updateSettings "$(jq -c --arg t "$twin" '{patch: {}, providerInstanceMutation: {operation: "upsert", instanceId: $t,
      instance: (. + {enabled: true, displayName: ((.displayName // .driver) + " (handoff)")})}}' <<<"$base")" >/dev/null
  fi

  new=$(uuid)
  dispatch "$(jq -nc --arg s "$thread" --arg t "$new" '{type: "thread.fork", createdBy: "user", creationSource: "web",
    sourceThreadId: $s, targetThreadId: $t, sourcePoint: {type: "latest_stable"}}')"
  trap 'fail "The new thread was started, but the handoff stopped before the old thread settled."' ERR
  dispatch "$(jq -c --arg t "$new" --arg i "$twin" '{type: "thread.model-selection.set", threadId: $t,
    modelSelection: (. + {instanceId: $i})}' <<<"$selection")"
  # The fork resolves its context transfer on its first message.
  [ -n "${note//[[:space:]]/}" ] || note="Continue the work of the thread you were handed off from."
  sent=$(t3 thread send "$new" - --json <<<"$note")
  dispatch "$(jq -nc --arg t "$thread" '{type: "thread.settle", threadId: $t}')"
  jq -c --arg f "$thread" '{thread: .threadId, from: $f, link}' <<<"$sent"
} </dev/null
