# `sc box archive show`, `session` and `download` (#302, slice 5), as docs/e2e-sc2.md 33e has it. They read the
# archive that 57-delete.sh left in $E2E_STATE/archive: the Box $BOX of $GITHUB_ORG/kitchen, launched with
# simulated GitHub by e2e-kitchen. kitchen-mock knows no such repository, so the launcher and a reader run these
# commands with simulated GitHub, and bob's refusal runs against kitchen-mock.
# shellcheck shell=bash

arch_id() {
  local id
  id="$(cat "$E2E_STATE/archive" 2>/dev/null || true)"
  [ -n "$id" ] || fail "no archive from 57-delete.sh (step delete-e) in $E2E_STATE/archive"
  echo "$id"
}

# arch_sc <name> <jar> <sc arguments>: sc on the client, signed in as the simulated person of the browser's cookie
# jar, who types each code sc shows. cli_sc does the same for a person of kitchen-mock.
arch_sc() {
  local name="$1" jar="$2" typed=0 shown code n=0
  cli_start "$name" "$3"
  until client "test -f cli-$name.rc" 9>/dev/null; do
    shown="$(client "grep -cE '[A-Z0-9]{4}-[A-Z0-9]{4}' cli-$name.err || true" 9>/dev/null)"
    if [ "${shown:-0}" -gt "$typed" ]; then
      code="$(client "grep -oE '[A-Z0-9]{4}-[A-Z0-9]{4}' cli-$name.err | tail -n 1" 9>/dev/null)"
      browser "post $jar /cli -d code=$code" >/dev/null
      typed="$shown"
    fi
    n=$((n + 1))
    [ "$n" -lt 400 ] || fail "sc did not end: $(client "tail -n 5 cli-$name.err")"
    sleep 1
  done
  cli_wait "$name"
}

# arch_as <jar> <login> [curl arguments]: the next sc signs in as this simulated person, whose browser signs in
# again: approving sc's sign-in takes the GitHub token out of the browser's session.
arch_as() {
  signin_kitchen >/dev/null
  cli_setup
  client "sc kitchen sign-out >/dev/null 2>&1 || true; rm -f $cli_token"
  local jar="$1" login="$2"
  shift 2
  browser "signin $jar $login $*" >/dev/null
}

arch_launcher() {
  local id
  id="$(arch_id)"
  arch_as jar e2e-kitchen -d "read=$GITHUB_ORG/kitchen"
  rc_of arch_sc arch-show jar "box archive show $id --json"
  has "$out" "rc=0" "sc box archive show"
  local shown
  shown="$(cli_stdout "$out")"
  same "$(jq -c '{id: .archive.id, machine: .archive.machine, download: .archive.download, session: ([.sessions[].id] | index("e2e-session") != null)}' <<<"$shown")" \
    "{\"id\":$id,\"machine\":\"$BOX\",\"download\":true,\"session\":true}" "the archive and its sessions"
  browser "signin jar e2e-kitchen -d read=$GITHUB_ORG/kitchen" >/dev/null
  rc_of browser "page jar /archives/$id | jq -c '[.props.sessions[].id]'"
  same "$(jq -c '[.sessions[].id]' <<<"$shown")" "$out" "the same sessions on the page"

  rc_of arch_sc arch-session jar "box archive session $id e2e-session --json"
  has "$out" "rc=0" "sc box archive session"
  same "$(cli_stdout "$out" | jq -r 'tostring | (contains("e2e archive prompt"), (contains("[secret]") and contains("[private address]")), (contains("ghp_e2e") or contains("10.11.12.13")))' | tr '\n' ' ')" \
    "true true false " "the session, redacted"
  rc_of arch_sc arch-session-text jar "box archive session $id e2e-session"
  has "$out" "Session e2e-session (claude) of Box $BOX, archive $id" "the session as text"

  client "rm -rf arch-dl && mkdir arch-dl"
  rc_of arch_sc arch-dl jar "box archive download $id -o arch-dl/a.tar.zst --json"
  has "$out" "rc=0" "sc box archive download"
  # A client set up before zstd was in up.sh's list gets it here.
  vmsh "incus exec client -- sh -c 'command -v zstd >/dev/null || DEBIAN_FRONTEND=noninteractive apt-get install -y -q zstd >/dev/null'"
  rc_of client "zstd -t -q arch-dl/a.tar.zst && tar --zstd -tf arch-dl/a.tar.zst | grep -c '\.claude/projects/-e2e/e2e-session.jsonl'; zstd -dc arch-dl/a.tar.zst | grep -ac ghp_e2e || true"
  same "$out" $'1\n1' "the downloaded archive: the session, and the token, which is the Box's own files"
  local sum
  sum="$(client "sha256sum arch-dl/a.tar.zst")"
  rc_of arch_sc arch-dl-again jar "box archive download $id -o arch-dl/a.tar.zst"
  has "$out" "rc=1" "a second download to the same file"
  has "$out" "exists already" "the refusal"
  same "$(client "sha256sum arch-dl/a.tar.zst")" "$sum" "the file, unchanged"
  rc_of client "cd arch-dl && sc box archive download $id >/dev/null 2>&1; ls"
  matches "$out" "^$BOX-[0-9TZ:-]+\.tar\.zst$" "the Kitchen's name for the file, without -o"
}
step cli-arch-a "sc box archive show, session and download for the launcher, as the archive's pages show it" arch_launcher

arch_reader() {
  local id
  id="$(arch_id)"
  arch_as reader.jar e2e-reader -d "read=$GITHUB_ORG/kitchen"
  rc_of arch_sc arch-reader reader.jar "box archive show $id --json"
  has "$out" "rc=0" "sc box archive show for a reader"
  same "$(cli_stdout "$out" | jq -c .archive.download)" false "a reader's download"
  client "rm -rf arch-rd && mkdir arch-rd"
  rc_of arch_sc arch-reader-dl reader.jar "box archive download $id -o arch-rd/a.tar.zst"
  has "$out" "rc=1" "sc box archive download for a reader"
  has "$out" "404" "the Kitchen's answer"
  same "$(client "ls arch-rd | wc -l")" 0 "files a refused download left"
  browser "signin reader.jar e2e-reader -d read=$GITHUB_ORG/kitchen" >/dev/null
  rc_of browser "code reader.jar /archives/$id/download"
  same "$out" 404 "the page's download for the reader"
}
step cli-arch-b "a reader reads the archive with sc and downloads it neither with sc nor on the page" arch_reader

arch_bob() {
  local id
  id="$(arch_id)"
  cli_as bob
  rc_of cli_sc arch-bob bob "box archive show $id"
  has "$out" "rc=1" "sc box archive show as bob"
  has "$out" "there is no such archive or session, or it is not yours to read or download" "the refusal"
  github_signin bob bob >/dev/null
  rc_of browser "code bob /archives/$id; code bob /archives/$id/download"
  same "$out" $'404\n404' "the archive's pages for bob"
}
step cli-arch-c "bob, who cannot read the archive's repository, is refused by sc and the page alike" arch_bob
