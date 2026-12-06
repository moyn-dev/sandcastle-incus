# Phase 33c (#302, slice 3): `sc box pair <box>` asks a running Box for a new pairing link, as the pairing page's
# button does, for the same people. A pairing link holds a token, so no step prints sc's stdout or the page's
# links: the steps compare their shape and a hash, and remove sc's files from the client.
# shellcheck shell=bash

# What sc printed, as facts that hold no token: its exit code, whether the link has the shape of a pairing link,
# the minutes it has left, and a hash of the link.
cli_pair_facts() {
  client "echo rc=\$(cat cli-$1.rc); jq -r '\"url=\(.pairing_url | test(\"^(http://[0-9.]+:3773|https://[a-z0-9.-]+)/pair#token=\")) app=\(.app_link | startswith(\"t3code://\")) minutes=\(.minutes_left)\"' cli-$1.out; jq -j .pairing_url cli-$1.out | sha256sum | cut -c1-16"
}

cli_pair_mine() {
  cli_as alice
  cli_sc pair alice "box pair $MOCK_BOX --json" >/dev/null
  rc_of cli_pair_facts pair
  client "rm -f cli-pair.*"
  same "$(sed -n 1p <<<"$out")" "rc=0" "sc box pair"
  same "$(sed -n 2p <<<"$out")" "url=true app=true minutes=15" "the links sc printed"
  local mine
  mine="$(sed -n 3p <<<"$out")"
  github_signin alice alice >/dev/null
  rc_of browser "page alice /boxes/$MOCK_BOX/pairing | jq -j .props.links.pairing_url | sha256sum | cut -c1-16"
  same "$(last_line "$out")" "$mine" "the page shows alice the link sc asked for"
}
step cli-pair-a "sc box pair gives the launcher a new pairing link, and the pairing page shows it" cli_pair_mine

cli_pair_reader() {
  cli_as bob
  rc_of cli_sc pair-bob bob "box pair $MOCK_BOX"
  client "rm -f cli-pair-bob.*"
  has "$out" "rc=1" "sc box pair for a reader"
  has "$out" "404" "the Kitchen's answer"
  same "$(cli_stdout "$out")" "" "what sc printed for a reader"
  github_signin bob bob >/dev/null
  rc_of browser "code bob /boxes/$MOCK_BOX/pairing -X POST -H 'Sec-Fetch-Site: same-origin'"
  same "$(last_line "$out")" 404 "the page's button for a reader"
}
step cli-pair-b "sc box pair refuses a person who reads the repository, as the page does" cli_pair_reader
