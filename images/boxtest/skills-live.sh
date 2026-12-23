#!/usr/bin/env bash
# skills-live.sh: on a real Box, after a Launch, whether every skill of pstack, mattpocock-skills, ponytail and tstack
# is where Claude Code, Codex and agy find it, with the files beside its SKILL.md, and whether each agent uses one skill
# of each pack. Not part of go test: it runs the agents against the model proxy. Prints a Markdown report on stdout.
#
#   bash images/boxtest/skills-live.sh             files, then the agents' own lists and one skill per pack each
#   bash images/boxtest/skills-live.sh --files     the files alone, without a model
#
# Each agent's answer is kept under $SKILLS_LIVE_OUT (default /tmp/skills-live).
set -uo pipefail
out=${SKILLS_LIVE_OUT:-/tmp/skills-live}
mkdir -p "$out"
fails=0

# The packs as the Box installed them. Claude Code's copy names the skills: pstack's and ponytail's skills/*/,
# mattpocock-skills' plugin.json, and tstack's list in the record the Launch keeps.
claude_path() { jq -r --arg id "$1" '.plugins[$id][0].installPath' "$HOME/.claude/plugins/installed_plugins.json"; }
codex_path() { find "$HOME/.codex/plugins/cache/$1" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -1; }
pstack_c=$(claude_path pstack@pstack-claude)
matt_c=$(claude_path mattpocock-skills@mattpocock)
pony_c=$(claude_path ponytail@ponytail)
# skill_paths <pack>   one line a skill: name, then its directory relative to the pack's root
skill_paths() {
  case $1 in
    pstack) for d in "$pstack_c"/skills/*/; do [ -f "$d/SKILL.md" ] && printf '%s\tskills/%s\n' "$(basename "$d")" "$(basename "$d")"; done ;;
    ponytail) for d in "$pony_c"/skills/*/; do [ -f "$d/SKILL.md" ] && printf '%s\tskills/%s\n' "$(basename "$d")" "$(basename "$d")"; done ;;
    mattpocock-skills) jq -r '.skills[] | sub("^\\./"; "") | "\(split("/")[-1])\t\(.)"' "$matt_c/.claude-plugin/plugin.json" ;;
    tstack) tail -n +2 "$HOME/.kitchen-setup/plugins/claude-tstack" | while read -r n; do printf '%s\t%s\n' "$n" "$n"; done ;;
  esac
}
# root <harness> <pack>   the directory the harness reads the pack from
root() {
  case $1/$2 in
    claude/pstack) echo "$pstack_c" ;;
    claude/mattpocock-skills) echo "$matt_c" ;;
    claude/ponytail) echo "$pony_c" ;;
    claude/tstack) echo "$HOME/.claude/skills" ;;
    codex/pstack) codex_path pstack-claude/pstack ;;
    codex/mattpocock-skills) codex_path mattpocock/mattpocock-skills ;;
    codex/ponytail) codex_path ponytail/ponytail ;;
    codex/tstack) echo "$HOME/.codex/skills" ;;
    agy/pstack) echo "$HOME/.gemini/config/plugins/pstack" ;;
    agy/mattpocock-skills) echo "$HOME/.gemini/config/plugins/mattpocock-skills" ;;
    agy/ponytail) echo "$HOME/.gemini/config/plugins/ponytail" ;;
    agy/tstack) echo "$HOME/.gemini/config/skills" ;;
  esac
}
# files <dir>   the skill's files, without the Box's markers
files() { (cd "$1" && find -L . -type f ! -name .kitchen-skill ! -name .sc-skill-version | LC_ALL=C sort); }

echo "# Skills on $(hostname) at $(date -u +%FT%TZ)"
echo
echo "claude $(claude --version 2>/dev/null | sed -n 1p), codex $(codex --version 2>/dev/null), agy $(agy --version 2>/dev/null)"
echo
echo "## Files: each skill's directory, as Claude Code has it"
echo
echo "agy in T3 runs with a GEMINI_HOME of T3's that links \`~/.gemini/config/skills\` and \`skills.json\` but not"
echo "\`plugins/\`: its column counts the skills that \`skills.json\` reaches, through what it inherits."
echo
echo "| Pack | Skills | Claude Code | Codex | agy | agy in T3 |"
echo "|---|---:|---|---|---|---|"
# t3_dirs   each skill directory agy in T3 reaches: ~/.gemini/config/skills/*, and the entries of skills.json and the
# files it inherits, one level deep, include_only applied
t3_dirs() {
  local cfg=$HOME/.gemini/config
  find -L "$cfg/skills" -mindepth 1 -maxdepth 1 -type d 2>/dev/null
  { jq -c '.entries[]?' "$cfg/skills.json"; jq -r '.inherits[]?.path' "$cfg/skills.json" | while read -r f; do jq -c '.entries[]?' "${f/#\~/$HOME}"; done; } 2>/dev/null |
    while read -r e; do
      d=$(jq -r .path <<<"$e")
      d=${d/#\~/$HOME}
      if jq -e .include_only >/dev/null <<<"$e"; then jq -r --arg d "$d" '.include_only[] | "\($d)/\(.)"' <<<"$e"
      else find -L "$d" -mindepth 1 -maxdepth 1 -type d; fi
    done
}
reached=$(t3_dirs | sed 's|/$||' | LC_ALL=C sort -u)
for pack in pstack mattpocock-skills ponytail tstack; do
  n=$(skill_paths "$pack" | wc -l)
  row="| $pack | $n |"
  for h in claude codex agy; do
    bad=''
    r=$(root "$h" "$pack")
    ref=$(root claude "$pack")
    while IFS=$'\t' read -r name rel; do
      [ -n "$name" ] || continue
      dir=$r/$rel
      if [ ! -f "$dir/SKILL.md" ]; then
        bad+=" $name(missing)"
      elif [ "$(files "$dir")" != "$(files "$ref/$rel")" ]; then
        bad+=" $name(files differ)"
      elif [ -n "$(diff -rq -x .kitchen-skill -x .sc-skill-version "$dir" "$ref/$rel" 2>&1)" ]; then
        bad+=" $name(content differs)"
      fi
    done < <(skill_paths "$pack")
    if [ -z "$bad" ]; then row+=" all $n, from \`${r/#"$HOME"/\~}\` |"; else row+=" **${bad# }** |"; fails=$((fails + 1)); fi
  done
  r=$(root agy "$pack")
  bad=$(skill_paths "$pack" | while IFS=$'\t' read -r name rel; do grep -qxF "$r/$rel" <<<"$reached" || echo "$name"; done | xargs)
  if [ -z "$bad" ]; then row+=" all $n |"; else row+=" **missing: $bad** |"; fails=$((fails + 1)); fi
  echo "$row"
done
[ "${1:-}" != --files ] || { echo; echo "failures: $fails"; exit $((fails > 0)); }

# ask <harness> <name> <prompt>   the agent's answer to one prompt, in print mode, from an empty directory
ask() {
  local h=$1 f=$out/$1-$2.txt dir
  dir=$(mktemp -d)
  case $h in
    claude) (cd "$dir" && timeout 300 claude -p --dangerously-skip-permissions "$3" </dev/null) > "$f" 2>&1 ;;
    codex) (cd "$dir" && timeout 300 codex exec --skip-git-repo-check --dangerously-bypass-approvals-and-sandbox "$3" </dev/null) > "$f" 2>&1 ;;
    agy) (cd "$dir" && timeout 300 agy --dangerously-skip-permissions --print-timeout 280s -p "$3" </dev/null) > "$f" 2>&1 ;;
  esac
  rm -rf "$dir"
  cat "$f"
}
# model_invoked <harness> <pack>   the skills of the pack the agent may pick itself: not disable-model-invocation, and
# for Codex not allow_implicit_invocation: false in the skill's agents/openai.yaml (pstack's principle-* skills).
model_invoked() {
  local r
  r=$(root "$1" "$2")
  skill_paths "$2" | while IFS=$'\t' read -r name rel; do
    grep -qE '^disable-model-invocation:[[:space:]]*true' "$r/$rel/SKILL.md" && continue
    [ "$1" = codex ] && grep -qE 'allow_implicit_invocation:[[:space:]]*false' "$r/$rel/agents/openai.yaml" 2>/dev/null && continue
    echo "$name"
  done
}

echo
echo "## The agents' own lists"
echo
echo "Each agent was asked for the names of every skill it can use. A skill with \`disable-model-invocation: true\` is"
echo "a command the user types and stays out of the model's list, as does one Codex may not pick itself"
echo "(\`allow_implicit_invocation: false\`). The count is of the rest, as Claude Code has them; Codex's may be fewer. A name a"
echo "long list leaves out is asked about once more, by name, before it counts as missing."
echo
echo "| Pack | Agent-invoked | Claude Code | Codex | agy |"
echo "|---|---:|---|---|---|"
# names <file>   the skill names an agent printed, one a line, sorted
names() { tr -d '`*' < "$1" | sed -E 's/^[-[:space:]]*//; s/^[a-z-]+://; s/[[:space:]].*//' | LC_ALL=C sort -u; }
list_prompt='Print the name of every skill available to you, one per line, without any plugin prefix, and nothing else. Do not use any tool.'
for h in claude codex agy; do ask "$h" list "$list_prompt" > /dev/null; done
for pack in pstack mattpocock-skills ponytail tstack; do
  row="| $pack | $(model_invoked claude "$pack" | wc -l) |"
  for h in claude codex agy; do
    want=$(model_invoked "$h" "$pack")
    missing=$(LC_ALL=C comm -23 <(LC_ALL=C sort -u <<<"$want") <(names "$out/$h-list.txt") | xargs)
    if [ -n "$missing" ]; then
      ask "$h" "again-$pack" "Of these skill names, print each one that is a skill available to you, one per line, without any plugin prefix, and nothing else: $missing. Do not use any tool." > /dev/null
      missing=$(LC_ALL=C comm -23 <(tr ' ' '\n' <<<"$missing" | LC_ALL=C sort -u) <(names "$out/$h-again-$pack.txt") | xargs)
    fi
    if [ -z "$missing" ]; then row+=" all |"; else row+=" missing: $missing |"; fails=$((fails + 1)); fi
  done
  echo "$row"
done

echo
echo "## One skill of each pack, through a file beside its SKILL.md"
echo
echo "| Pack | Skill and file | Claude Code | Codex | agy |"
echo "|---|---|---|---|---|"
# probe <pack> <skill> <file> <prompt> <expected text>
probe() {
  local row="| $1 | \`$2\`, \`$3\` |" h got
  for h in claude codex agy; do
    got=$(ask "$h" "$1" "$4")
    if grep -qF -- "$5" <<<"$got"; then row+=" yes |"; else row+=" **no** ($out/$h-$1.txt) |"; fails=$((fails + 1)); fi
  done
  echo "$row"
}
probe pstack show-me-your-work references/decision-log-template.tsv \
  'Use the show-me-your-work skill. Read its references/decision-log-template.tsv and print its first line exactly, columns separated by single spaces, and nothing else.' \
  'ts phase decision why evidence result'
probe mattpocock-skills tdd mocking.md \
  'Use the tdd skill. Its mocking.md sits beside its SKILL.md. Print the first heading of mocking.md exactly, and nothing else.' \
  'When to Mock'
# ponytail's skills have no file beside SKILL.md: its first heading stands in.
probe ponytail ponytail-help SKILL.md \
  'Use the ponytail-help skill. Print the first Markdown heading of its SKILL.md exactly, without the leading #, and nothing else.' \
  'Ponytail Help'
probe tstack babysit-pr scripts/pr-wait \
  'Use the babysit-pr skill. Run its scripts/pr-wait with --help and print the first line of its usage exactly, and nothing else.' \
  'usage: pr-wait [-h]'
echo
echo "failures: $fails"
exit $((fails > 0))
