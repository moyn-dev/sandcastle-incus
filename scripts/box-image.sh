#!/usr/bin/env bash
# The Kitchen's Box image: built from images/box in a Sandcastle project, saved with `sc image save`, and promoted
# to the alias Launches start from. images/box/README.md says how a Launch uses it.
#
#   scripts/box-image.sh build   [--project P] [--from IMAGE] [--keep] [--dry-run]
#   scripts/box-image.sh promote [<image>] [--project P] [--dry-run]
#   scripts/box-image.sh update  [--dry-run]
#
# build     creates a machine from IMAGE (images:ubuntu/26.04/cloud), sends it images/box, runs `box.sh tools` there:
#           the packages and the latest release of each tool of images/box/mise.toml, then a check that every tool answers. It saves the
#           machine as kitchen-box-<UTC time>, describes that alias with the tool versions the machine has
#           ("kitchen-box-image tools=<mise>@<version>,…", which the Kitchen's Tools page reads), then deletes the machine.
#           Launches go on using kitchen-box-latest.
# promote   points kitchen-box-latest at <image>, a kitchen-box-<UTC time> in the project; without one, at the
#           newest. An older one is a rollback. First it creates a throwaway machine from <image> and deletes it, so
#           the storage pool unpacks the image now and not at the first Launch from it. When that fails, the alias
#           moves anyway, after a line that starts with !!.
# update    prints what a build would install today: the latest release of each tool of images/box/mise.toml, which
#           names no version (node within its major line). It changes no file for them. It moves the pins of
#           images/box/plugins.toml to the latest GitHub release of each plugin, and the commit of each set of skills
#           (tstack) to the head of its branch. Nothing is installed or committed.
#
# The project is --project, else SANDCASTLE_BOX_PROJECT, else the one `sc` is on. Build and promote in the
# Launch Project: an image belongs to one project, and `sc create --image` looks for it there.
set -euo pipefail
cd "$(dirname "$0")/.."

SC=${SC:-sc}
latest=kitchen-box-latest
build_name='^kitchen-box-[0-9]{8}-[0-9]{6}$'
die() { echo "box-image: $*" >&2; exit 1; }
# A phase is a line "== <n>. <name>", its output, and a closing line "== <n>. <name>: <outcome>, <n>s", as a
# Launch prints its phases. box.sh marks its own steps under "-- ".
end() { [ -z "${step_at:-}" ] || printf '== %s: %s, %ss\n' "$phase" "$outcome" $((SECONDS - step_at)); step_at=''; }
step() { end; phase=$* step_at=$SECONDS outcome='done'; printf '\n== %s\n' "$phase"; }
usage="usage: scripts/box-image.sh build [--project P] [--from IMAGE] [--keep] [--dry-run]
       scripts/box-image.sh promote [<image>] [--project P] [--dry-run]
       scripts/box-image.sh update [--dry-run]"

command=${1:-}
[ $# -eq 0 ] || shift
project=${SANDCASTLE_BOX_PROJECT:-} from=images:ubuntu/26.04/cloud image='' keep='' dry=''
while [ $# -gt 0 ]; do
  case $command/$1 in
    build/--project | promote/--project) [ $# -ge 2 ] || die "$1 needs a value"; project=$2; shift ;;
    build/--from) [ $# -ge 2 ] || die "$1 needs a value"; from=$2; shift ;;
    build/--keep) keep=1 ;;
    */--dry-run) dry=1 ;;
    promote/-*) die "unknown argument '$1'" ;;
    promote/*) [ -z "$image" ] || die "$usage"; image=$1 ;;
    *) die "$usage" ;;
  esac
  shift
done

if [ "$command" = update ]; then
  cd images/box
  tools=$(python3 -c 'import sys, tomllib
for k, v in tomllib.load(open(sys.argv[1], "rb"))["tools"].items():
    print(k + " " + (v["version"] if isinstance(v, dict) else v))' mise.toml)
  indent='               '
  cat <<PLAN
plan
  1. tools     what a build installs today, the latest release of each tool of images/box/mise.toml. No file changes:
               mise.toml pins no version, and every Launch moves a Box on to the latest
$indent${tools//$'\n'/$'\n'$indent}
  2. plugins   in images/box/plugins.toml, to the latest GitHub release of each: $(python3 kitchen.py plugins plugins.toml /dev/null | cut -f1 | xargs)
  3. skills    in images/box/plugins.toml, to the head of its branch: $(python3 kitchen.py skills plugins.toml /dev/null | cut -f1 | xargs)
PLAN
  [ -z "$dry" ] || exit 0
  command -v mise >/dev/null || die "needs mise"
  step "1. tools"
  # As box.sh tools looks them up (images/box/box.sh, tool_latest): mise's minimum_release_age cooldown would hide the
  # newest releases, so it is off, the versions host too, and mise lists no versions of 1Password's CLI.
  while read -r tool spec; do
    if [ "$tool" = aqua:1password/cli ]; then
      newest=$(curl -fsS -m 20 https://app-updates.agilebits.com/check/1/0/CLI2/en/2.0.0/N | jq -r '.version // empty') || newest=''
    else
      q=$tool
      [ "$spec" = latest ] || q=$tool@$spec
      newest=$(MISE_USE_VERSIONS_HOST=false MISE_MINIMUM_RELEASE_AGE=0 mise latest "$q" 2>/dev/null) || newest=''
    fi
    if [ -n "$newest" ]; then echo "$tool $newest"; else echo "!! $tool: no release known"; outcome=failed; fi
  done <<<"$tools"
  end

  # A release's tag is the plugin's version after the tag prefix of plugins.toml. gh when there is one, else curl.
  latest_release() {
    if command -v gh >/dev/null; then
      gh api "repos/$1/releases/latest" --jq .tag_name
    else
      curl -fsSL "https://api.github.com/repos/$1/releases/latest" | jq -r .tag_name
    fi
  }
  step "2. plugins"
  moved=''
  while IFS=$'\t' read -r name _ repo version prefix _; do
    [ "$prefix" != - ] || prefix=''
    tag=$(latest_release "$repo") || die "GitHub gave no latest release of $repo"
    [[ $tag == "$prefix"* ]] || die "the latest release of $repo is $tag, which does not start with the tag prefix '$prefix' of plugins.toml"
    newest=${tag#"$prefix"}
    [[ $newest =~ ^[0-9][0-9A-Za-z.+-]*$ ]] || die "the latest release of $repo, $tag, has no version in it"
    if [ "$newest" = "$version" ]; then
      echo "$name $version"
    else
      echo "$name $version -> $newest"
      awk -v t="[$name]" -v v="$newest" '/^\[/ { in_table = ($0 == t) } in_table && /^version[ ]*=/ { $0 = "version = \"" v "\"" } { print }' plugins.toml > plugins.toml.new
      mv plugins.toml.new plugins.toml
      moved=1
    fi
  done < <(python3 kitchen.py plugins plugins.toml /dev/null)
  [ -n "$moved" ] || outcome=already

  # A set of skills has no release: its pin is the commit at the head of its branch.
  head_commit() {
    if command -v gh >/dev/null; then
      gh api "repos/$1/commits/$2" --jq .sha
    else
      curl -fsSL "https://api.github.com/repos/$1/commits/$2" | jq -r .sha
    fi
  }
  step "3. skills"
  moved=''
  while IFS=$'\t' read -r name repo branch commit; do
    newest=$(head_commit "$repo" "$branch") || die "GitHub gave no head of $repo's branch $branch"
    [[ $newest =~ ^[0-9a-f]{40}$ ]] || die "GitHub gave no commit for the head of $repo's branch $branch, but '$newest'"
    if [ "$newest" = "$commit" ]; then
      echo "$name ${commit:0:7}"
    else
      echo "$name ${commit:0:7} -> ${newest:0:7}"
      awk -v t="[$name]" -v c="$newest" '/^\[/ { in_table = ($0 == t) } in_table && /^commit[ ]*=/ { $0 = "commit = \"" c "\"" } { print }' plugins.toml > plugins.toml.new
      mv plugins.toml.new plugins.toml
      moved=1
    fi
  done < <(python3 kitchen.py skills plugins.toml /dev/null)
  [ -n "$moved" ] || outcome=already
  end
  git diff --stat -- .
  echo "Commit the diff, then: mise run image:box:build-in-project"
  exit 0
fi

case $command in build | promote) ;; *) die "$usage" ;; esac
if [ -z "$project" ]; then
  project=$("$SC" project list 2>/dev/null | awk '/^\*/ && !n++ { print $2 }') || true
  [ -n "$project" ] || die "no project: pass --project <name>, set SANDCASTLE_BOX_PROJECT, or select one with sc project switch"
fi
export SANDCASTLE_PROJECT=$project

# aliases   prints the project's image aliases, "<name>,<fingerprint>" a line. `sc image list` names an image once,
# so an image that is both a build and kitchen-box-latest would show as one of them only.
aliases() {
  "$SC" image alias list --project "$project" --json |
    python3 -c 'import json, sys; [print(a["name"] + "," + a["fingerprint"]) for a in json.load(sys.stdin)]'
}
builds() { aliases | cut -d, -f1 | { grep -E "$build_name" || true; } | sort; }
fingerprint() { aliases | { grep "^$1," || true; } | cut -d, -f2; }
# readies   prints the project's throwaway machines of promote, ready<build without dashes>. `sc incus` takes the
# project from SANDCASTLE_PROJECT, as `sc create` and `sc delete` do.
readies() { "$SC" incus list --format csv --columns n | { grep -E '^readykitchenbox[0-9]{14}$' || true; }; }

if [ "$command" = build ]; then
  image=kitchen-box-$(date -u +%Y%m%d-%H%M%S)
  machine=$image-build
  cat <<PLAN
plan for the Box image $image in the project $project
  1. machine   $machine, created from $from with nesting, as a Box has it. It must not exist
  2. files     images/box goes to ~/.kitchen-setup/box on the machine
  3. tools     box.sh tools: the packages and the latest release of each tool of images/box/mise.toml, then a check. No secrets, no repo
  4. image     sc image save $machine $image, its alias described with the tool versions: kitchen-box-image tools=<mise>@<version>,…
  5. remove    sc delete $machine${keep:+, skipped: --keep}
Launches go on using $latest until: mise run image:box:promote -- $image
PLAN
  [ -z "$dry" ] || exit 0
  [ -z "$(git status --porcelain -- images/box)" ] || echo "!! images/box has changes that are not committed; the image holds them"

  step "1. machine"
  ! "$SC" incus info "$machine" >/dev/null 2>&1 || die "$machine exists. Delete it: sc delete $machine --yes"
  trap '[ $? -eq 0 ] || echo "box-image: the build machine $machine stays, to look into. Delete it: sc delete $machine --yes" >&2' EXIT
  "$SC" create "$machine" --nesting --image "$from"
  deadline=$((SECONDS + 300))
  until "$SC" incus exec "$machine" -- true </dev/null >/dev/null 2>&1; do
    [ "$SECONDS" -lt "$deadline" ] || die "$machine did not answer within 5 minutes"
    sleep 3
  done
  # Status 2 is done with recoverable errors. A machine saved before cloud-init has finished keeps it unfinished.
  rc=0
  "$SC" incus exec "$machine" -- cloud-init status --wait </dev/null >/dev/null || rc=$?
  [ "$rc" = 0 ] || [ "$rc" = 2 ] || die "cloud-init did not finish on $machine (status $rc)"

  step "2. files"
  # The same command a Launch sends the files with (images/box/README.md).
  tar --no-xattrs -C images -c box |
    "$SC" connect "$machine" -- 'mkdir -p ~/.kitchen-setup && rm -rf ~/.kitchen-setup/kitchen-setup.toml ~/.kitchen-setup/tool-bundle ~/.kitchen-setup/latest.tsv && tar -x -C ~/.kitchen-setup'

  step "3. tools"
  "$SC" connect "$machine" -- 'bash ~/.kitchen-setup/box/box.sh tools' </dev/null
  # The versions the build installed, for the description of its alias (#576), as kitchen/src/actions/box_images.rs
  # parses it: "kitchen-box-image tools=<mise>@<version>,…". A name or version with any other character, or longer
  # than 200, is left out; at most 64 tools, under 1000 characters in all. A build whose versions cannot be read is
  # saved without a description.
  described=''
  if listed=$("$SC" connect "$machine" -- 'cd && mise ls --current --json' </dev/null) &&
    described=$(python3 -c 'import json, re, sys
ok = re.compile(r"[A-Za-z0-9:/._@+-]{1,200}")
text, pairs = "kitchen-box-image tools=", []
for name, entries in json.loads(sys.stdin.read()).items():
    entry = entries[0] if isinstance(entries, list) and entries and isinstance(entries[0], dict) else {}
    version = entry.get("version")
    if not entry.get("installed") or not isinstance(version, str) or not ok.fullmatch(name) or not ok.fullmatch(version):
        continue
    if len(pairs) == 64 or len(text + ",".join(pairs + [name + "@" + version])) >= 1000:
        break
    pairs.append(name + "@" + version)
if not pairs:
    sys.exit(1)
print(text + ",".join(pairs))' <<<"$listed"); then
    echo "${described#kitchen-box-image }"
  else
    described=''
    echo "!! the build's tool versions could not be read; $image is saved without them"
  fi

  step "4. image"
  "$SC" image save "$machine" "$image"
  if [ -n "$described" ]; then
    "$SC" image alias set "$image" "$image" --description "$described" --project "$project" >/dev/null ||
      echo "!! the tool versions could not be written to $image's description"
  fi

  step "5. remove"
  if [ -n "$keep" ]; then
    echo "kept: --keep"
    outcome=skipped
  else
    "$SC" delete "$machine" --yes
  fi
  end
  cat <<DONE

The Box image $image is saved in $project. Try it, then make it what Launches start from:
  SANDCASTLE_PROJECT=$project sc create try-box --nesting --image $image
  mise run image:box:promote -- $image
DONE
  exit 0
fi

cat <<PLAN
plan for $latest in the project $project
  1. ready     a throwaway machine ready<the image's name without dashes> from it, created and deleted
  2. promote   $latest names ${image:-the newest kitchen-box-<UTC time>}, in one change of the alias
PLAN
[ -z "$dry" ] || exit 0
if [ -z "$image" ]; then
  image=$(builds | tail -1)
  [ -n "$image" ] || die "$project holds no kitchen-box-<UTC time>. mise run image:box:build-in-project saves one"
fi
[[ $image =~ $build_name ]] || die "$image is not a build: kitchen-box-<UTC time>. Builds in $project: $(builds | xargs)"
target=$(fingerprint "$image")
[ -n "$target" ] || die "$project holds no image $image. Builds in $project: $(builds | xargs)"

before=$(fingerprint "$latest")
# The storage pool unpacks an image when the first machine is created from it, which took minutes. The machine's name
# has no dash, so no Box has it; one that an interrupted promote left is deleted first.
step "1. ready"
if [ "$before" = "$target" ]; then
  echo "$latest names $image already"
  outcome=skipped
else
  ready=ready${image//-/}
  if left=$(readies); then
    for machine in $left; do
      echo "$machine is left from a promote that did not finish; it is deleted first"
      "$SC" delete "$machine" --yes || echo "!! $machine stays: sc delete $machine --yes"
    done
  else
    echo "!! the project's machines could not be listed, so a machine an earlier promote left is not looked for"
  fi
  # EXIT also runs on Ctrl-C, which then ends the script before the alias moves.
  trap '"$SC" incus info "$ready" >/dev/null 2>&1 && "$SC" delete "$ready" --yes' EXIT
  started=$SECONDS
  if "$SC" create "$ready" --image "$image" --bare --no-scratch; then
    echo "$image is ready: a machine from it was created in $((SECONDS - started))s"
  else
    echo "!! $image is not ready: no machine could be created from it. The first Launch from it unpacks it"
    outcome=failed
  fi
  trap - EXIT
  # A create that failed may still have made the machine, so it is deleted whenever Sandcastle knows it.
  if "$SC" incus info "$ready" >/dev/null 2>&1; then
    "$SC" delete "$ready" --yes || echo "!! $ready stays; the next promote deletes it first"
  fi
fi

step "2. promote"
if [ "$before" = "$target" ]; then
  echo "$latest names $image already"
  outcome=already
else
  # sc image alias set creates the alias or moves it in one update: a Launch at any moment finds the old image
  # or the new one, never none.
  "$SC" image alias set "$latest" "$target" --description "The Box image Launches start from" \
    --project "$project" >/dev/null
  if [ -z "$before" ]; then
    echo "$latest names $image, before nothing"
  else
    was=$(aliases | grep -E "^kitchen-box-[0-9]{8}-[0-9]{6},$before$" | cut -d, -f1 | tail -1) || true
    echo "$latest names $image, before ${was:-$before}"
  fi
fi
end
