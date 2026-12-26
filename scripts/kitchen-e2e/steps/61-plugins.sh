# docs/e2e-sc2.md Phase 40: pstack, mattpocock-skills and ponytail in Claude Code, Codex and agy on every Box (#390,
# #560), and sc-skills, which turns a pack on or off on one Box. 40a reads
# a Machine made from the Box image of 8f; the others launch the Box of mock-launch again, against kitchen-mock,
# whose step plugins talks to the real GitHub. Before 69-mock-last.sh, which deletes that Box.
# shellcheck shell=bash

# plugin_registry: a line per plugin of images/box/plugins.toml: name, plugin@marketplace, pin, repository, tag
# prefix ("-" for none). A section without a `plugin` key is a set of skills (tstack), not a plugin, and has no line.
plugin_registry() {
  awk -F' = ' '
    /^\[.*\]$/ { name = substr($0, 2, length($0) - 2); names[++n] = name; next }
    NF == 2 && name != "" { v = $2; gsub(/"/, "", v); f[name, $1] = v }
    END {
      for (i = 1; i <= n; i++) {
        k = names[i]; p = f[k, "tag_prefix"]
        if (f[k, "plugin"] == "") continue
        print k, f[k, "plugin"], f[k, "version"], f[k, "marketplace"], (p == "" ? "-" : p)
      }
    }' "$checkout/images/box/plugins.toml"
}

# plugin_latest <repository> <tag prefix>: the newest release, read on the Box of mock-launch as box.sh reads it.
plugin_latest() {
  box "$MOCK_BOX" "git ls-remote --tags --refs https://github.com/$1.git" </dev/null | sed -n "s|.*refs/tags/${2#-}\([0-9][0-9.]*\)\$|\1|p" | sort -V | tail -1
}

# plugins_have <machine> <lines "name plugin@marketplace version">: Claude Code has these plugins and no other, each
# at its version; Codex's cache and agy's plugins have each.
plugins_have() {
  local claude codex agy name id version
  rc_of box "$1" 'jq -r ".plugins | to_entries[] | \"\(.key) \(.value[0].version)\"" ~/.claude/plugins/installed_plugins.json'
  claude="$out"
  same "$(cut -d' ' -f1 <<<"$claude" | sort | tr '\n' ' ')" "$(cut -d' ' -f2 <<<"$2" | sort | tr '\n' ' ')" "the plugins in ~/.claude/plugins/installed_plugins.json"
  rc_of box "$1" 'cd ~/.codex/plugins/cache && ls -d */*/*'
  codex="$out"
  rc_of box "$1" 'ls ~/.gemini/config/plugins'
  agy="$out"
  while read -r name id version; do
    has "$claude" "$id $version" "Claude Code's plugins"
    has "$codex" "${id#*@}/${id%@*}/$version" "Codex's plugin cache"
    has "$agy" "$name" "agy's plugins"
  done <<<"$2"
}

# plugins_block <job json on the browser>: the Box's step plugins in the job's log, from its heading to its closing
# line.
plugins_block() {
  browser "jq -r '.props.phases[] | select(.name == \"box\") | .lines[]' $1 | awk '/^-- plugins: /{on=1} on{print} on && /^   (done|already|skipped|failed) [0-9]+s\$/{exit}'"
}

# plugins_launch <job json on the browser>: launch the issue of mock-launch again onto its Box, to the job's end.
plugins_launch() {
  github_signin alice alice >/dev/null
  rc_of browser "post alice /$MOCK_REPO/issues/1"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  rc_of browser "job_end alice $job 360 >$1; jq -r '.props.job.state, .props.job.failure // empty' $1"
  same "$out" "done" "the Launch's job"
}

# plugins_ask <kitchen-setup.toml>: the file on the branch issues/1 of the mock's repository, pushed from the Box,
# where the next Launch reads it. "-" is the file of the default branch.
plugins_ask() {
  local put
  put="printf '%s' $(printf '%q' "$1") >kitchen-setup.toml"
  [ "$1" != - ] || put="git checkout -q origin/HEAD -- kitchen-setup.toml"
  rc_of box "$MOCK_BOX" "bash ~/.kitchen-setup/box/github-token.sh renew >/dev/null && cd ~/widgets && $put && git add kitchen-setup.toml && { git diff --cached --quiet || git commit -q -m 'e2e 40g: [agents] plugins'; } && git push -q origin issues/1 2>&1"
  same "$rc" 0 "the push of kitchen-setup.toml to issues/1"
}

plugins_mock_box() {
  kitchen_mode mock
  has "$(boxes)" "$MOCK_BOX running" "Boxes (run the steps mock-* up to mock-launch first)"
}

plugins_image() {
  [ -n "$(vmsh "incus image alias list --project $KT_BOXES -f csv -c a | grep -x kitchen-box-latest || true")" ] || fail "the Launch Project has no kitchen-box-latest; run the steps 8f first"
  client "SANDCASTLE_PROJECT=boxes sc delete plugins-try --yes >/dev/null 2>&1 || true"
  rc_of client "SANDCASTLE_PROJECT=boxes sc create plugins-try --image kitchen-box-latest"
  same "$rc" 0 "sc create plugins-try --image kitchen-box-latest"
  echo "NOT RUN: with no network. Every check below reads a file or a version on the Machine, which no Launch touched."
  # sc's first connect to a new Machine waits for cloud-init and says so on stdout; this one takes that line.
  rc_of box plugins-try true
  plugins_have plugins-try "$(plugin_registry | cut -d' ' -f1-3)"
  rc_of box plugins-try 'for f in ~/.claude/pstack-models.md ~/.codex/pstack-models.md ~/.gemini/config/pstack-models.md; do echo "$f $(grep -ciE "opus|fable|sonnet|haiku" "$f" 2>&1)"; done'
  same "$(grep -c ' 0$' <<<"$out")" 3 "pstack-models.md of the three agents, each without a line naming opus, fable, sonnet or haiku"
  # images/box/mise.toml names the latest release (#574): the version is the one the image's config.toml names.
  rc_of box plugins-try 'cd && PATH=$HOME/.local/bin:$PATH mise current github:google-antigravity/antigravity-cli'
  local agy_version=$out
  [ -n "$agy_version" ] || fail "the image's ~/.config/mise/config.toml names no antigravity-cli"
  rc_of box plugins-try 'PATH=$HOME/.local/share/mise/shims:$HOME/.local/bin:$PATH agy --version'
  same "$rc" 0 "agy --version"
  has "$out" "$agy_version" "agy --version"
  rc_of client "SANDCASTLE_PROJECT=boxes sc delete plugins-try --yes"
  same "$rc" 0 "sc delete plugins-try"
}

plugins_proxy() {
  plugins_mock_box
  rc_of box "$MOCK_BOX" 'jq -r .modelProvider ~/.gemini/antigravity-cli/settings.json; grep -c "^GEMINI_API_KEY=\|^GOOGLE_GEMINI_BASE_URL=" ~/.kitchen-setup/agent.env; sed -n "s/^GOOGLE_GEMINI_BASE_URL=//p" ~/.kitchen-setup/agent.env'
  same "$out" "gemini"$'\n'"2"$'\n'"http://$MOCK_HOST:3000" "agy's provider in its settings, and the proxy's keys in agent.env"
  echo "NOT RUN: agy -p through the proxy. kitchen-mock serves no Gemini API, so agy gets no answer here."
}

plugins_relaunch() {
  plugins_mock_box
  local registry=() line name id pin repo prefix latest h moves=() close=already table=''
  mapfile -t registry < <(plugin_registry)
  for line in "${registry[@]}"; do
    read -r name id pin repo prefix <<<"$line"
    latest="$(plugin_latest "$repo" "$prefix")"
    [ -n "$latest" ] || fail "no release of $repo could be listed from the Box"
    echo "   $name: pin $pin, latest release $latest"
    table+="$name $id $latest"$'\n'
    [ "$latest" = "$pin" ] || for h in claude codex agy; do moves+=("$h: $name $pin → $latest"); done
  done
  [ ${#moves[@]} -eq 0 ] || close="done"
  # The first Launch, mock-launch's onto a Box new from the image, moved each plugin from its pin to its latest
  # release, or found it there.
  if [ -n "${KITCHEN_E2E_KEEP_BOX:-}" ]; then
    echo "NOT RUN: the first Launch's step plugins. KITCHEN_E2E_KEEP_BOX launched onto a Box that may have moved already."
  else
    rc_of plugins_block job-mock.json
    [ -n "$out" ] || fail "job-mock.json on the browser has no step plugins; run mock-launch first"
    for line in "${moves[@]}"; do has "$out" "$line" "the step plugins of the first Launch"; done
    hasnt "$out" "!! " "the step plugins of the first Launch"
    matches "$(last_line "$out")" "^   $close [0-9]+s\$" "the close of the first Launch's step plugins"
  fi
  plugins_launch job-plugins.json
  rc_of plugins_block job-plugins.json
  hasnt "$out" "!! " "the step plugins of the second Launch"
  matches "$(last_line "$out")" "^   already [0-9]+s$" "the close of the second Launch's step plugins"
  plugins_have "$MOCK_BOX" "${table%$'\n'}"
}

plugins_choose() {
  plugins_mock_box
  local registry=() line name id pin repo prefix h pstack
  mapfile -t registry < <(plugin_registry)
  # Whatever ends the step, issues/1 gets the default branch's kitchen-setup.toml back for the steps after it.
  trap 'plugins_ask - >/dev/null 2>&1 || true' EXIT
  plugins_ask $'[features]\n\n[agents]\nplugins = []\n'
  plugins_launch job-plugins-none.json
  rc_of plugins_block job-plugins-none.json
  has "$out" "no plugin is asked for" "the step plugins with plugins = []"
  for line in "${registry[@]}"; do
    read -r name _ <<<"$line"
    for h in claude codex agy; do has "$out" "$name removed ($h)" "the step plugins with plugins = []"; done
  done
  matches "$(last_line "$out")" "^   done [0-9]+s$" "the close of the step plugins that took the plugins out"
  rc_of box "$MOCK_BOX" 'jq ".plugins | length" ~/.claude/plugins/installed_plugins.json'
  same "$out" 0 "the plugins in ~/.claude/plugins/installed_plugins.json"
  plugins_launch job-plugins-none2.json
  rc_of plugins_block job-plugins-none2.json
  has "$out" "no plugin is asked for" "the step plugins with plugins = [], again"
  matches "$(last_line "$out")" "^   skipped [0-9]+s$" "the close of the step plugins with no plugin there and none asked for"

  plugins_ask $'[features]\n\n[agents]\nplugins = ["pstack"]\n'
  plugins_launch job-plugins-pstack.json
  rc_of plugins_block job-plugins-pstack.json
  read -r name id pin repo prefix <<<"$(grep '^pstack ' <<<"$(printf '%s\n' "${registry[@]}")")"
  pstack="$(plugin_latest "$repo" "$prefix")"
  # Codex may keep a removed plugin's cache, which is where box.sh reads its version: its line is not asserted, its
  # config.toml is.
  for h in claude agy; do has "$out" "$h: pstack none → $pstack" "the step plugins with plugins = [\"pstack\"]"; done
  hasnt "$out" "mattpocock" "the step plugins with plugins = [\"pstack\"]"
  hasnt "$out" "!! " "the step plugins with plugins = [\"pstack\"]"
  plugins_have "$MOCK_BOX" "pstack $id $pstack"
  rc_of box "$MOCK_BOX" 'grep -c "^\[plugins\.\"[^\"]*\"\]\$" ~/.codex/config.toml; grep -cF "[plugins.\"'"$id"'\"]" ~/.codex/config.toml'
  same "$out" $'1\n1' "Codex's plugin tables in ~/.codex/config.toml: pstack's alone"

  plugins_ask -
  plugins_launch job-plugins-all.json
  rc_of plugins_block job-plugins-all.json
  for line in "${registry[@]}"; do
    read -r name id pin repo prefix <<<"$line"
    [ "$name" != pstack ] || continue
    for h in claude agy; do matches "$out" "^$h: $name none → [0-9]" "the step plugins with the default branch's kitchen-setup.toml"; done
  done
  hasnt "$out" "!! " "the step plugins with the default branch's kitchen-setup.toml"
  plugins_have "$MOCK_BOX" "$(while read -r name id pin repo prefix; do echo "$name $id $(plugin_latest "$repo" "$prefix")"; done < <(plugin_registry))"
}

# plugins_ponytail: ponytail on the Box of mock-launch, with its defaults: always-on off and its ledger off. Codex has
# it from a local marketplace of the tag, since the tag's marketplace entry points at ponytail's main.
plugins_ponytail() {
  plugins_mock_box
  rc_of box "$MOCK_BOX" 'jq -c . ~/.config/ponytail/config.json; jq -c ".pluginConfigs[\"ponytail@ponytail\"].options.ledger" ~/.claude/settings.json'
  same "$out" '{"defaultMode":"off"}'$'\n''false' "ponytail's config.json and Claude Code's ledger for it"
  rc_of box "$MOCK_BOX" 'awk "/^\[marketplaces.ponytail\]/{on=1;next} /^\[/{on=0} on" ~/.codex/config.toml'
  has "$out" 'source_type = "local"' "Codex's marketplace of ponytail"
  has "$out" '.kitchen-setup/marketplaces/ponytail-v' "Codex's marketplace of ponytail"
}

# plugins_switch: sc-skills turns ponytail off and on in the three agents, and a Launch keeps the choice.
plugins_switch() {
  plugins_mock_box
  # shellcheck disable=SC2088 # the Box's shell expands it
  local sk='~/.kitchen-setup/box/bin/sc-skills'
  # Whatever ends the step, the Box has no choice and ponytail again for the steps after it.
  trap 'box "$MOCK_BOX" "rm -f ~/.kitchen-setup/packs.json && bash ~/.kitchen-setup/box/box.sh pack ponytail" >/dev/null 2>&1 || true' EXIT
  rc_of box "$MOCK_BOX" "$sk off ponytail 2>&1"
  same "$rc" 0 "sc-skills off ponytail"
  for h in claude codex agy; do has "$out" "ponytail removed ($h)" "sc-skills off ponytail"; done
  has "$out" "New agent sessions are without ponytail." "sc-skills off ponytail"
  rc_of box "$MOCK_BOX" "$sk"
  matches "$out" "^ponytail +off +this Box " "sc-skills"
  plugins_launch job-plugins-switch.json
  rc_of plugins_block job-plugins-switch.json
  hasnt "$out" "ponytail none" "the step plugins of a Launch after sc-skills off ponytail"
  hasnt "$out" "!! " "the step plugins of a Launch after sc-skills off ponytail"
  rc_of box "$MOCK_BOX" 'jq -r ".plugins[\"ponytail@ponytail\"] // \"none\"" ~/.claude/plugins/installed_plugins.json; ls ~/.gemini/config/plugins'
  has "$out" "none" "ponytail in ~/.claude/plugins/installed_plugins.json"
  hasnt "$out" "ponytail" "agy's plugins"
  rc_of box "$MOCK_BOX" "$sk off nope 2>&1"
  same "$rc" 2 "sc-skills off nope"
  has "$out" "known: pstack, mattpocock-skills, ponytail, tstack" "sc-skills off nope"
  rc_of box "$MOCK_BOX" "$sk on ponytail 2>&1"
  same "$rc" 0 "sc-skills on ponytail"
  for h in claude codex agy; do matches "$out" "^$h: ponytail none → [0-9]" "sc-skills on ponytail"; done
}

plugins_skills() { skip "kitchen-mock answers every model request with its one reply, so no agent can name its skills here"; }
plugins_upstream() { skip "needs a release of pstack or mattpocock-skills published between two Launches"; }

step 40a "the Box image has pstack, mattpocock-skills and ponytail in Claude Code, Codex and agy at their pins, and agy at its pin" plugins_image
step 40b "every agent on a Box lists both skill sets" plugins_skills
step 40c-config "a Launch with a model proxy points agy at it: settings.json and agent.env" plugins_proxy
step 40d "the first Launch moves the plugins to their latest release; the next is already" plugins_relaunch
step 40e "a new upstream release: a Launch moves the plugins to it" plugins_upstream
step 40g "kitchen-setup.toml's [agents] plugins: [] takes them out, then skipped; [\"pstack\"] puts pstack alone back" plugins_choose
step 40o "ponytail on the Box: always-on off, no ledger, Codex from the tag" plugins_ponytail
step 40p "sc-skills turns ponytail off and on in Claude Code, Codex and agy, and a Launch keeps it off" plugins_switch
