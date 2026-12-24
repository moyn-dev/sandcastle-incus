#!/usr/bin/env bash
# scripts/box-image.sh without Sandcastle: sc and mise are scripts that note every call in $CALLS. Brought over
# from kitchen-setup's tests/setup.sh, where these checks covered the image steps.
set -uo pipefail
cd "$(dirname "$0")/../.." || exit 1
unset SANDCASTLE_BOX_PROJECT SANDCASTLE_PROJECT
bad=0
check() { # check <name> <expected text> <command...>
  local name=$1 want=$2 out
  shift 2
  out=$("$@" 2>&1)
  # A substring, not grep -F: grep reads a want of several lines as several wants, any one of which would do.
  if [[ $out == *"$want"* ]]; then echo "ok   $name"; else echo "FAIL $name"; echo "     ${out//$'\n'/$'\n'     }"; bad=1; fi
}
# exact <name> <expected> <command...>: the whole output, without spaces, is <expected>. For counts and exit codes.
exact() {
  local name=$1 want=$2 out
  shift 2
  out=$("$@" 2>&1)
  if [ "${out//[[:space:]]/}" = "$want" ]; then echo "ok   $name"; else echo "FAIL $name"; echo "     want $want, got $out"; bad=1; fi
}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/bin"
export CALLS=$tmp/calls
# sc: the project boxes is current. SAVED is the project's aliases, <name>,<fingerprint> each. MACHINE_EXISTS: the
# build machine is there already. What `sc connect` is sent goes to sent.<n>.
cat > "$tmp/bin/sc" <<'SH'
#!/usr/bin/env bash
echo "sc $* SANDCASTLE_PROJECT=${SANDCASTLE_PROJECT:-}" >> "$CALLS"
case "$1 $2" in
  "project list") if [ "${3:-}" = --json ]; then echo '{"infraProject": "sc-acme", "tenant": "acme"}'; else printf '/big/acme\n* boxes\n  other\n'; fi ;;
  "incus info") [ -n "${MACHINE_EXISTS:-}" ] || { [ -n "${MACHINES:-}" ] && grep -qx "$3" "$MACHINES"; } ;;
  "image alias") if [ "$3" = list ]; then
      sep=; printf '['
      for a in $SAVED; do printf '%s{"name":"%s","fingerprint":"%s","description":""}' "$sep" "${a%,*}" "${a#*,}"; sep=,; done
      echo ']'
    fi ;;
  "incus exec") [ -z "${CLOUD_INIT_RC:-}" ] || [ "$*" = "incus exec $3 -- true" ] || exit "$CLOUD_INIT_RC" ;;
  # MISE_JSON is what `mise ls --current --json` prints on the machine; without it the command fails.
  "connect "*) if [[ $* == *"mise ls --current --json"* ]]; then [ -n "${MISE_JSON:-}" ] || exit 1; echo "$MISE_JSON"; exit 0; fi
    cat > "$(dirname "$CALLS")/sent.$(ls "$(dirname "$CALLS")" | grep -c '^sent\.')" ;;
  # The project's machines are the lines of $MACHINES. CREATE_FAILS: a create fails, after it made the machine when
  # it is "left".
  "incus list") [ -z "${LIST_FAILS:-}" ] || exit 1; cat "${MACHINES:-/dev/null}" ;;
  "create "*) [ -z "${MACHINES:-}" ] || [ "${CREATE_FAILS:-}" = 1 ] || echo "$2" >> "$MACHINES"
    [ -z "${CREATE_FAILS:-}" ] || exit 1 ;;
  "delete "*) [ -z "${MACHINES:-}" ] || { grep -vx "$2" "$MACHINES" > "$MACHINES.new"; mv "$MACHINES.new" "$MACHINES"; } ;;
esac
SH
chmod +x "$tmp/bin/sc"
run() { PATH=$tmp/bin:$PATH "$@" 2>&1; }
b=scripts/box-image.sh
today=$(date -u +%Y%m%d)

check "the build names its image by the time, UTC" "plan for the Box image kitchen-box-$today-" run $b build --dry-run
check "the build plans in the project sc is on" "in the project boxes" run $b build --dry-run
check "the build plans in the project it is given" "in the project launch" run env SANDCASTLE_BOX_PROJECT=other $b build --project launch --dry-run
check "the build plans in SANDCASTLE_BOX_PROJECT" "in the project other" run env SANDCASTLE_BOX_PROJECT=other $b build --dry-run
check "the build starts from Ubuntu" "created from images:ubuntu/26.04/cloud" run $b build --dry-run
check "the build leaves kitchen-box-latest as it is" "Launches go on using kitchen-box-latest" run $b build --dry-run
check "an unknown argument is refused" "usage: scripts/box-image.sh build" run $b build --nope
check "a word that is no command is refused" "usage: scripts/box-image.sh" run $b frobnicate
: > "$CALLS"
exact "a plan touches nothing" "0" sh -c "PATH=$tmp/bin:\$PATH $b build --dry-run >/dev/null 2>&1; grep -vc 'project list' $CALLS"

: > "$CALLS"
out=$(run $b build --from images:debian/13/cloud </dev/null)
check "the build creates its machine in the project, from the image it is given" "sc create kitchen-box-$today-" grep "images:debian/13/cloud SANDCASTLE_PROJECT=boxes" "$CALLS"
check "the build waits for cloud-init before it sends anything" "cloud-init status --wait" sed -n '/cloud-init/{p;q};/connect/q' "$CALLS"
check "the machine is sent images/box as box/" "box/box.sh" tar -tf "$tmp/sent.0"
check "the machine is sent images/box whole" "box/1password.asc" tar -tf "$tmp/sent.0"
exact "the machine is not sent the tests" "0" grep -c boxtest <(tar -tf "$tmp/sent.0")
check "the machine unpacks it into ~/.kitchen-setup" "tar -x -C ~/.kitchen-setup" cat "$CALLS"
check "the machine runs box.sh tools" "connect kitchen-box-$today-" grep "box.sh tools" "$CALLS"
check "the build saves the image by the time" "sc image save kitchen-box-$today-" cat "$CALLS"
check "the build deletes its machine" "sc delete kitchen-box-$today-" grep -- "-build --yes" "$CALLS"
check "a build whose tool versions cannot be read says so" "!! the build's tool versions could not be read" echo "$out"
exact "and changes no alias" "0" grep -c "alias" "$CALLS"
check "the build prints each phase and its closing" "== 5. remove: done" echo "$out"
check "the build says how to promote it" "mise run image:box:promote -- kitchen-box-$today-" echo "$out"
: > "$CALLS"
check "--keep keeps the machine" "== 5. remove: skipped" run $b build --keep
exact "--keep deletes nothing" "0" grep -c "sc delete" "$CALLS"
out=$(run env MACHINE_EXISTS=1 $b build)
check "the build stops when its machine exists" "exists. Delete it: sc delete kitchen-box-$today-" echo "$out"
: > "$CALLS"
out=$(run env CLOUD_INIT_RC=1 $b build; echo "rc=$?")
check "a cloud-init that failed stops the build" "cloud-init did not finish" echo "$out"
check "a failed build says the machine stays" "the build machine kitchen-box-$today-" echo "$out"
exact "a failed build saves nothing" "0" grep -c "image save" "$CALLS"
exact "a failed build exits 1" "rc=1" tail -1 <<<"$out"
check "a cloud-init with recoverable errors goes on" "== 4. image: done" run env CLOUD_INIT_RC=2 $b build

# The build describes its alias with the tool versions the machine has (#576), as the Kitchen parses it.
: > "$CALLS"
mise_json='{"codex":[{"version":"0.180.0","installed":true}],"npm:@scope/x":[{"version":"1.0.0","installed":true}],"bad tool":[{"version":"1","installed":true}],"node":[{"version":"24.1.0;rm","installed":true}],"gh":[{"version":"2.0.0","installed":false}],"npm:t3":[{"version":"0.1.17","installed":true}]}'
out=$(run env MISE_JSON="$mise_json" $b build; echo "rc=$?")
check "the build describes its alias with the tool versions" \
  "sc image alias set kitchen-box-$today-" grep -- "--description kitchen-box-image tools=codex@0.180.0,npm:@scope/x@1.0.0,npm:t3@0.1.17 --project boxes" "$CALLS"
exact "after it saved the image" "1" sh -c "grep -n 'image save\|alias set' $CALLS | sed -n 1p | grep -c 'image save'"
exact "the description names the build's own alias" "1" sh -c "grep 'alias set' $CALLS | awk '{ print (\$5 == \$6) }'"
exact "and the build exits 0" "rc=0" tail -1 <<<"$out"
: > "$CALLS"
out=$(run env MISE_JSON='not json' $b build; echo "rc=$?")
check "versions that are not JSON are a !! line" "!! the build's tool versions could not be read" echo "$out"
exact "and the build still saves the image" "1" grep -c "image save" "$CALLS"
exact "and exits 0" "rc=0" tail -1 <<<"$out"

# Promote: kitchen-box-latest names the newest build, or the one given; a name that is no build is refused.
old=kitchen-box-20261110-090000
export SAVED="kitchen-box,f0 kitchen-box-20261109-090000,f1 $old,f2 kitchen-box-20261124-090000,f3 kitchen-box-latest,f2"
: > "$CALLS"
out=$(run $b promote)
check "promote without a name takes the newest build" "kitchen-box-latest names kitchen-box-20261124-090000, before $old" echo "$out"
check "promote moves the alias in one update, in the project" \
  'sc image alias set kitchen-box-latest f3 --description The Box image Launches start from --project boxes' cat "$CALLS"
exact "promote never deletes the alias" "0" grep -c "alias delete\|incus image" "$CALLS"
: > "$CALLS"
run $b promote kitchen-box-20261109-090000 >/dev/null
check "promote of an older build is a rollback" 'sc image alias set kitchen-box-latest f1 ' cat "$CALLS"
: > "$CALLS"
check "promote of the image latest names already changes nothing" "kitchen-box-latest names $old already" run $b promote $old
exact "and calls no alias change" "0" grep -c "alias set" "$CALLS"
: > "$CALLS"
check "promote names the alias when there is none" "kitchen-box-latest names $old, before nothing" run env SAVED="$old,f2" $b promote
check "and creates it" "sc image alias set kitchen-box-latest f2 " cat "$CALLS"
check "promote refuses an image that is not saved" "holds no image kitchen-box-20990101-000000" run $b promote kitchen-box-20990101-000000
check "promote refuses kitchen-box-latest itself" "kitchen-box-latest is not a build" run $b promote kitchen-box-latest
check "promote without builds says how to make one" "holds no kitchen-box-<UTC time>. mise run image:box:build-in-project saves one" run env SAVED="kitchen-box,f0" $b promote
check "promote plans without acting" "kitchen-box-latest names $old, in one change of the alias" run $b promote $old --dry-run

# Promote makes the image ready first (#570): a throwaway machine from it, created and deleted before the alias moves.
export MACHINES=$tmp/machines
new=kitchen-box-20261124-090000 ready=readykitchenbox20261124090000
: > "$CALLS"; : > "$MACHINES"
out=$(run $b promote $new)
check "promote creates a machine from the image before the alias moves" "sc create $ready --image $new --bare --no-scratch SANDCASTLE_PROJECT=boxes" cat "$CALLS"
exact "before it" "1" sh -c "grep -n 'create $ready\|alias set' $CALLS | sed -n 1p | grep -c create"
check "and deletes it" "sc delete $ready --yes" cat "$CALLS"
exact "no machine is left" "" cat "$MACHINES"
check "the log says the image is ready" "$new is ready: a machine from it was created in" echo "$out"
check "the ready step closes before the promote" "== 1. ready: done" echo "$out"
: > "$CALLS"; : > "$MACHINES"
out=$(run env CREATE_FAILS=1 $b promote $new; echo "rc=$?")
check "a machine that cannot be created is a !! line" "!! $new is not ready: no machine could be created from it" echo "$out"
check "and the alias moves anyway" "kitchen-box-latest names $new, before $old" echo "$out"
exact "and promote exits 0" "rc=0" tail -1 <<<"$out"
: > "$CALLS"; : > "$MACHINES"
run env CREATE_FAILS=left $b promote $new >/dev/null
exact "a create that failed after it made the machine leaves none" "" cat "$MACHINES"
: > "$CALLS"; echo readykitchenbox20261109090000 > "$MACHINES"; echo kitchen-x-box >> "$MACHINES"
out=$(run $b promote $new)
check "a machine an interrupted promote left is deleted first" "readykitchenbox20261109090000 is left from a promote that did not finish" echo "$out"
exact "no other machine is touched" "kitchen-x-box" cat "$MACHINES"
: > "$CALLS"; : > "$MACHINES"
out=$(run env LIST_FAILS=1 $b promote $new; echo "rc=$?")
check "a listing that fails is a !! line" "!! the project's machines could not be listed" echo "$out"
exact "and the machine is deleted all the same" "" cat "$MACHINES"
exact "and promote exits 0" "rc=0" tail -1 <<<"$out"
: > "$CALLS"; : > "$MACHINES"
run $b promote $old >/dev/null
exact "promote of the image latest names already creates nothing" "0" grep -c "sc create" "$CALLS"
unset MACHINES

# Update moves the pins of images/box/plugins.toml to the latest GitHub release, and tstack's to the head of main. gh
# answers for the repositories. Every update runs in a copy of the checkout, since the script writes the file.
cat > "$tmp/bin/gh" <<'SH'
#!/usr/bin/env bash
echo "gh $*" >> "$CALLS"
case $2 in
  repos/michael-denyer/pstack-claude/releases/latest) echo "${PSTACK_TAG-v9.9.9}" ;;
  repos/mattpocock/skills/releases/latest) echo v1.3.2 ;;
  repos/DietrichGebert/ponytail/releases/latest) echo v5.4.0 ;;
  repos/t3dotgg/tstack/commits/main) echo "${TSTACK_HEAD-ffffffffffffffffffffffffffffffffffffffff}" ;;
  *) exit 1 ;;
esac
SH
chmod +x "$tmp/bin/gh"
# new_copy   sets copy to a new copy of scripts and images, a git repository
new_copy() {
  copy=$(mktemp -d "$tmp/repo.XXXXXX")
  cp -r scripts images "$copy/"
  git init -q "$copy"
}
# Update prints what a build would install today: mise latest of each tool, node within its major, and op from
# 1Password's endpoint. It changes no file of the tools. mise and curl note their calls.
cat > "$tmp/bin/mise" <<'SH'
#!/usr/bin/env bash
echo "mise $* versions-host=${MISE_USE_VERSIONS_HOST:-}" >> "$CALLS"
[ "$1" != latest ] || case $2 in claude) echo 9.9.9 ;; node@24) echo 24.99.0 ;; aqua:herdrdev/herdr) exit 1 ;; *) echo 1.0.0 ;; esac
SH
chmod +x "$tmp/bin/mise"
cat > "$tmp/bin/curl" <<'SH'
#!/usr/bin/env bash
echo "curl $*" >> "$CALLS"
case "$*" in *app-updates.agilebits.com/check/1/0/CLI2/en/2.0.0/N*) echo '{"version":"2.44.0"}' ;; *) exit 22 ;; esac
SH
chmod +x "$tmp/bin/curl"
check "update includes the public jot release" "github:moyn-dev/homebrew-jot latest" run $b update --dry-run
check "update lists every tool with its spec" "node 24" run $b update --dry-run
: > "$CALLS"
new_copy
out=$(cd "$copy" && run $b update)
check "update says what a build would install" "claude 9.9.9" echo "$out"
check "node within its major" "node 24.99.0" echo "$out"
check "op from 1Password's endpoint" "aqua:1password/cli 2.44.0" echo "$out"
check "a tool mise knows no release of is a line" "!! aqua:herdrdev/herdr: no release known" echo "$out"
check "update asks with mise's versions host off, which lags" "mise latest codex versions-host=false" cat "$CALLS"
exact "update changes no file of the tools" "" sh -c "cmp images/box/mise.toml '$copy/images/box/mise.toml' && cmp images/box/tool-commands.tsv '$copy/images/box/tool-commands.tsv'"
exact "and locks nothing" "0" grep -c "mise lock" "$CALLS"

check "update plans the plugins' pins" "2. plugins   in images/box/plugins.toml, to the latest GitHub release of each: pstack mattpocock-skills ponytail" run $b update --dry-run
check "and the commits of the sets of skills" "3. skills    in images/box/plugins.toml, to the head of its branch: tstack" run $b update --dry-run
new_copy
: > "$CALLS"
out=$(cd "$copy" && run $b update)
check "update says which plugin moves" "pstack 0.9.188 -> 9.9.9" echo "$out"
check "update says which plugin stays" "mattpocock-skills 1.3.2" echo "$out"
check "ponytail's too" "ponytail 5.4.0" echo "$out"
check "update writes the new pin" 'version = "9.9.9"' sed -n '/^\[pstack\]/,/^$/p' "$copy/images/box/plugins.toml"
check "update leaves the other plugin's pin" 'version = "1.3.2"' sed -n "/^\\[mattpocock-skills\\]/,\$p" "$copy/images/box/plugins.toml"
check "update leaves the rest of the file" 'tag_prefix = "v"' cat "$copy/images/box/plugins.toml"
check "update asks GitHub for each plugin's latest release" "gh api repos/mattpocock/skills/releases/latest --jq .tag_name" cat "$CALLS"
check "ponytail's among them" "gh api repos/DietrichGebert/ponytail/releases/latest --jq .tag_name" cat "$CALLS"
check "update moves tstack to the head of main" "tstack $(python3 images/box/kitchen.py skills images/box/plugins.toml /dev/null | cut -f4 | cut -c1-7) -> fffffff" echo "$out"
check "and writes the whole commit" 'commit = "ffffffffffffffffffffffffffffffffffffffff"' sed -n "/^\\[tstack\\]/,\$p" "$copy/images/box/plugins.toml"
check "and leaves the set's branch" 'branch = "main"' sed -n "/^\\[tstack\\]/,\$p" "$copy/images/box/plugins.toml"
check "update asks GitHub for the head of tstack's branch" "gh api repos/t3dotgg/tstack/commits/main --jq .sha" cat "$CALLS"
out=$(cd "$copy" && PATH=$tmp/bin:$PATH PSTACK_TAG=v9.9.9 scripts/box-image.sh update 2>&1)
check "a second update finds the pins current" "== 2. plugins: already" echo "$out"
check "and the commits" "== 3. skills: already" echo "$out"
out=$(cd "$copy" && PATH=$tmp/bin:$PATH PSTACK_TAG=v9.9.9 TSTACK_HEAD=main scripts/box-image.sh update 2>&1; echo "rc=$?")
check "a head that is no commit stops the update" "GitHub gave no commit for the head of t3dotgg/tstack's branch main, but 'main'" echo "$out"
out=$(cd "$copy" && PATH=$tmp/bin:$PATH PSTACK_TAG=nightly scripts/box-image.sh update 2>&1; echo "rc=$?")
check "a release whose tag lacks the prefix stops the update" "does not start with the tag prefix 'v'" echo "$out"
# scripts/t3-chrome-pins.sh reads the Chrome a T3 runtime pins from its bundle, as T3 0.1.17 keeps it.
mkdir -p "$tmp/versions/9.9.9"
# shellcheck disable=SC2016 # T3's backquotes, not the shell's
printf 'junk\0cK=`158.0.8127.88`,lK={linux64:{bytes:0x7df8ec9,sha256:`%s`},"linux-arm64":{bytes:0x7bec2f9,sha256:`%s`},"mac-arm64":{}}\0junk' \
  "$(printf 'a%.0s' $(seq 64))" "$(printf 'b%.0s' $(seq 64))" > "$tmp/versions/9.9.9/t3"
check "t3-chrome-pins prints a row a Linux platform, for the runtime's T3 version" "$(printf '9.9.9\t158.0.8127.88\tlinux64\t132091593\t%s\n9.9.9\t158.0.8127.88\tlinux-arm64\t129942265\t%s' "$(printf 'a%.0s' $(seq 64))" "$(printf 'b%.0s' $(seq 64))")" scripts/t3-chrome-pins.sh "$tmp/versions/9.9.9/t3"
printf 'no pins here' > "$tmp/versions/9.9.9/t3"
check "t3-chrome-pins refuses a runtime without them" "holds no Chrome pins in the form this script knows" scripts/t3-chrome-pins.sh "$tmp/versions/9.9.9/t3"
exact "and exits 1" "1" sh -c "scripts/t3-chrome-pins.sh '$tmp/versions/9.9.9/t3' >/dev/null 2>&1; echo \$?"
exit $bad
