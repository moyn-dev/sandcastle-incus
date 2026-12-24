#!/usr/bin/env bash
# box.sh's herdr step with the real herdr (#574, README.md "herdr"): herdr installed by mise into a scratch data
# directory, a scratch HOME shaped as a Launch leaves it (the compaction hook, the model proxy for Codex) with a
# person's own hook, setting and herdr config, and box.sh's compaction and herdr steps run twice, cut from box.sh as
# it stands. The agents are stubs on PATH: herdr's integrations only write their files. Skipped when herdr does not
# install (no network).
set -uo pipefail
cd "$(dirname "$0")/../.." || exit 1
bad=0
check() { # check <name> <expected text> <command...>
  local name=$1 want=$2 out
  shift 2
  out=$("$@" 2>&1)
  if [[ $out == *"$want"* ]]; then echo "ok   $name"; else echo "FAIL $name"; echo "     ${out//$'\n'/$'\n'     }"; bad=1; fi
}
exact() { # exact <name> <expected> <command...>: the whole output, without spaces
  local name=$1 want=$2 out
  shift 2
  out=$("$@" 2>&1)
  if [ "${out//[[:space:]]/}" = "$want" ]; then echo "ok   $name"; else echo "FAIL $name"; echo "     want $want, got $out"; bad=1; fi
}
for t in mise jq; do command -v "$t" >/dev/null || { echo "skip: no $t"; exit 0; }; done
s=$(mktemp -d)
trap 'rm -rf "$s"' EXIT
if ! (cd "$s" && env -i HOME="$s" PATH="$PATH" MISE_DATA_DIR="$s/data" MISE_CACHE_DIR="$s/cache" MISE_STATE_DIR="$s/state" \
  MISE_YES=1 timeout 300 mise install --quiet aqua:herdrdev/herdr@latest >/dev/null 2>&1); then
  echo "skip: herdr did not install (no network?)"
  exit 0
fi
herdr_dir=$(cd "$s" && env -i HOME="$s" PATH="$PATH" MISE_DATA_DIR="$s/data" mise where aqua:herdrdev/herdr@latest)
H=$s/home
mkdir -p "$H/.kitchen-setup/box/bin" "$H/.claude" "$H/.codex" "$H/.config/herdr" "$H/bin" "$H/platform"
for a in claude codex agy; do printf '#!/bin/sh\necho "%s 1.0.0"\n' "$a" > "$H/bin/$a"; chmod +x "$H/bin/$a"; done
printf '#!/bin/sh\nexit 0\n' > "$H/.kitchen-setup/box/bin/compact-handoff"
chmod +x "$H/.kitchen-setup/box/bin/compact-handoff"
cat > "$H/.claude/settings.json" <<JSON
{"model": "opus", "theme": "mine", "autoCompactWindow": 400000,
 "hooks": {"PreCompact": [{"hooks": [{"type": "command", "command": "$H/.kitchen-setup/box/bin/compact-handoff"}]}],
           "Stop": [{"hooks": [{"type": "command", "command": "my-own-stop"}]}]}}
JSON
echo 400000 > "$H/.kitchen-setup/claude-compact-window"
cat > "$H/.codex/config.toml" <<'TOML'
model_provider = "proxy"

model = "my-own-model"

[model_providers.proxy]
name = "Kitchen model proxy"
base_url = "https://proxy.test/v1"
wire_api = "responses"
requires_openai_auth = false
env_key = "PROXY_API_KEY"
TOML
echo '{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "my-codex-stop"}]}]}}' > "$H/.codex/hooks.json"
echo 'theme = "mine"' > "$H/.config/herdr/config.toml"
echo 'onboarding = false' > "$H/platform/herdr.toml"
box=images/box/box.sh
{
  echo 'set -euo pipefail'
  # shellcheck disable=SC2016 # for the steps
  echo 'home=$HOME/.kitchen-setup'
  sed -n '/^end() {/,/^skipped() {/p' "$box"
  sed -n '/^put() {/,/^}/p' "$box"
  sed -n '/^compaction_step() {/,/^}/p' "$box"
  echo compaction_step
  sed -n '/^step "herdr: /,/^fi$/p' "$box"
  echo end
} > "$s/steps.sh"
launch() { env -i HOME="$H" USER=tester PATH="$H/bin:$herdr_dir:/usr/bin:/bin" KITCHEN_HERDR_CONFIG="$H/platform/herdr.toml" bash "$s/steps.sh" 2>&1; }
snap() { (cd "$H" && for d in .claude .codex .gemini .config/herdr; do [ ! -d "$d" ] || find "$d" -type f; done | sort | xargs sha256sum); }
# shellcheck disable=SC2329 # check calls it
hooks() { jq -c '.hooks | map_values([.[].hooks[].command])' "$1"; }
check "the real herdr runs" "herdr " env -i PATH="$herdr_dir:/usr/bin:/bin" HOME="$H" herdr --version
check "herdr has an integration for agy" "antigravity-cli" env -i PATH="$herdr_dir:/usr/bin:/bin" HOME="$H" herdr integration install --help
first=$(launch)
check "the first Launch installs the integrations without a warning" "$(printf -- '-- herdr: its config, and its integrations for Claude Code, Codex and agy\n   done')" echo "$first"
exact "and no !! line" "0" grep -c '^!!' <<<"$first"
snap > "$s/after1"
second=$(launch)
check "a second Launch leaves the compaction step as it was" "$(printf -- '-- compaction: Claude Code compacts in the thread, at 400k tokens and as a handoff\n   already')" echo "$second"
check "and the herdr step" "$(printf -- '-- herdr: its config, and its integrations for Claude Code, Codex and agy\n   already')" echo "$second"
snap > "$s/after2"
exact "not a byte of the agents' files" "" diff "$s/after1" "$s/after2"
check "Claude Code keeps the Kitchen's compaction hook and the person's own, beside herdr's" "{\"PreCompact\":[\"$H/.kitchen-setup/box/bin/compact-handoff\"],\"Stop\":[\"my-own-stop\"],\"SessionStart\":[\"bash '$H/.claude/hooks/herdr-agent-state.sh' session\"]}" hooks "$H/.claude/settings.json"
exact "and the person's settings and the Kitchen's window" "opus,mine,400000" jq -r '[.model, .theme, .autoCompactWindow] | join(",")' "$H/.claude/settings.json"
check "Codex keeps the person's hook beside herdr's" "\"Stop\":[\"my-codex-stop\"]" hooks "$H/.codex/hooks.json"
check "and its config the model proxy and the person's model" "$(printf 'model_provider = "proxy"\n\nmodel = "my-own-model"\n\n[model_providers.proxy]')" cat "$H/.codex/config.toml"
check "agy gets herdr's hook" "herdr-agent-state.sh' session" cat "$H/.gemini/config/hooks.json"
exact "the person's herdr config stays" 'theme="mine"' cat "$H/.config/herdr/config.toml"
exit $bad
