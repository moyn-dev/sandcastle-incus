#!/usr/bin/env bash
# The Box's scripts in images/box, in a home made for the test, without Sandcastle, GitHub or T3: the token
# renewal (curl stands in for the Kitchen, gh for gh), the secrets, the repo's setup, the branch, kitchen-setup.toml,
# and a whole Launch with every program the Box would run played by a script. Brought over from kitchen-setup's
# tests/tool.sh, where these checks covered box/.
set -uo pipefail
cd "$(dirname "$0")/../.." || exit 1
unset PROXY_API_KEY GH_TOKEN GH_RENEWAL_SECRET GH_RENEWAL_URL GH_TOKEN_EXPIRES_AT GH_GIT_NAME GH_GIT_EMAIL GIT_CONFIG_GLOBAL
# A Mac's own stat and wc are not GNU's. Homebrew's coreutils has those, under their own names, here.
gnubin=/opt/homebrew/opt/coreutils/libexec/gnubin
[ ! -d "$gnubin" ] || PATH=$gnubin:$PATH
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
skip() { echo "skip $1: $2"; }
# git itself, never a Box's box/bin/git: the scripts that stand in for git run it.
real_git=$(PATH=/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin command -v git)

# kitchen-setup.toml, read by images/box/kitchen.py.
kt=$(mktemp -d)
trap 'rm -rf "$kt"' EXIT
cat > "$kt/kitchen-setup.toml" <<'TOML'
[features]
nesting = "required"
kvm = "optional"
[setup]
apt = ["incus"]
[secrets.CLOUDFLARE_TOKEN]
description = "DNS:Edit on the test zone"
required = false
TOML
# shellcheck disable=SC2329 # check calls it
kp() { python3 images/box/kitchen.py "$@"; }
check "the features of kitchen-setup.toml" "nesting required" kp features "$kt/kitchen-setup.toml"
check "the secrets of kitchen-setup.toml, a line each" "$(printf 'CLOUDFLARE_TOKEN\toptional\tDNS:Edit on the test zone')" kp secrets "$kt/kitchen-setup.toml"
for n in KITCHEN_READ_SECRET KITCHEN_READ_URL; do
  printf '[secrets.%s]\ndescription = "x"\n' "$n" > "$kt/reserved.toml"
  check "a repository may not ask for $n" "[secrets] $n is the Kitchen's own" kp box "$kt/reserved.toml"
done
check "what box.sh reads of kitchen-setup.toml" "packages=incus" kp box "$kt/kitchen-setup.toml"
check "a missing kitchen-setup.toml is an empty one" "packages=''" kp box "$kt/nope.toml"
check "this repository's own kitchen-setup.toml is read" "nesting=required" kp box kitchen-setup.toml
printf '[features]\nnesting = "yes"\n' > "$kt/bad.toml"
check "a feature need other than required or optional is refused" 'nesting must be "required" or "optional"' kp features "$kt/bad.toml"
printf '[setup]\nrun = "scripts/setup.sh"\n' > "$kt/bad.toml"
check "a setup script in the file is refused for the mise task" "[setup] run is gone: the box runs the repo's mise task setup" kp features "$kt/bad.toml"
printf '[env]\nfile = ".env.e2e"\n' > "$kt/bad.toml"
check "an env file in the clone is refused for ~/.kitchen-setup/env" "[env] is gone: the box keeps the secrets in ~/.kitchen-setup/env" kp features "$kt/bad.toml"
printf '[network]\nmode = "bridged"\n[features]\nnesting = "required"\n' > "$kt/newer.toml"
exact "an unknown table is left out and the rest is read" "nestingrequired" sh -c "python3 images/box/kitchen.py features '$kt/newer.toml' 2>/dev/null"
check "an unknown table is named on stderr" "kitchen.py: [network] is unknown to this version and left out" kp features "$kt/newer.toml"
exact "a file without unknowns warns of nothing" "" sh -c "python3 images/box/kitchen.py features '$kt/kitchen-setup.toml' 2>&1 >/dev/null"
printf '[secrets.lower]\ndescription = "x"\nrequired = true\n' > "$kt/bad.toml"
check "a secret that is no variable name is refused" "[secrets] lower is not a variable name" kp secrets "$kt/bad.toml"
printf '[secrets.GH_TOKEN]\ndescription = "x"\nrequired = false\n' > "$kt/bad.toml"
check "a secret the Kitchen hands every box itself is refused" "[secrets] GH_TOKEN is the Kitchen's own" kp secrets "$kt/bad.toml"
printf '[secrets.KITCHEN_JOT_TOKEN]\ndescription = "x"\nrequired = false\n' > "$kt/bad.toml"
check "a repository cannot set the launcher's jot token" "[secrets] KITCHEN_JOT_TOKEN is the Kitchen's own" kp secrets "$kt/bad.toml"
printf '[github]\nrepositories = ["studio", "7os"]\n' > "$kt/siblings.toml"
check "the plan names the sibling repositories the box's token is asked to reach" "github     the box's token also reaches, where its launcher may: studio, 7os" kp plan "$kt/siblings.toml"
exact "a file without [github] has no github line in its plan" "0" sh -c "python3 images/box/kitchen.py plan '$kt/kitchen-setup.toml' | grep -c github"
printf '[github]\nrepositories = ["moyn-dev/studio"]\n' > "$kt/bad.toml"
check "a sibling repository named with its owner is refused" "[github] repositories must be a list of repository names in the Kitchen's organization, without the owner, got ['moyn-dev/studio']" kp plan "$kt/bad.toml"
printf '[github]\nrepositories = ["studio", "Studio"]\n' > "$kt/bad.toml"
check "a sibling repository named twice is refused, whatever its case" "[github] repositories names Studio twice" kp plan "$kt/bad.toml"

# [image] (#472): only the default branch's file selects an image, so the Box's own calls skip it.
printf '[image]\ndockerfile = ".kitchen/Dockerfile"\nfiles = ["packages.txt", "etc/extra.list"]\n' > "$kt/image.toml"
check "kitchen.py image prints the paths from the repository's root" '{"dockerfile": ".kitchen/Dockerfile", "context": ".kitchen", "files": [{"path": "packages.txt", "repository_path": ".kitchen/packages.txt"}, {"path": "etc/extra.list", "repository_path": ".kitchen/etc/extra.list"}]}' kp image "$kt/image.toml"
check "the plan names it" 'image      from the default branch only: {"dockerfile": ".kitchen/Dockerfile"' kp plan "$kt/image.toml"
exact "a file without [image] has none" "null" kp image "$kt/kitchen-setup.toml"
exact "box.sh's assignments are the same with [image], so none selects an image" "" bash -c "diff <(python3 images/box/kitchen.py box '$kt/nope.toml') <(python3 images/box/kitchen.py box '$kt/image.toml')"
printf '[image]\ndockerfile = "Dockerfile"\nfiles = ["../secrets"]\n[agents]\nplugins = ["pstack"]\n' > "$kt/bad-image.toml"
check "a wrong [image] is refused by the full check" '[image] files "../secrets" has a . or .. component' kp plan "$kt/bad-image.toml"
check "and by kitchen.py image" '[image] files "../secrets" has a . or .. component' kp image "$kt/bad-image.toml"
check "the Box's setup skips it" "agents_plugins=pstack" kp box "$kt/bad-image.toml"
exact "without a word" "" sh -c "python3 images/box/kitchen.py box '$kt/bad-image.toml' 2>&1 >/dev/null"
exact "and so does its plugin call" "1" sh -c "python3 images/box/kitchen.py plugins images/box/plugins.toml '$kt/bad-image.toml' 2>/dev/null | grep -c ^pstack"

check "without [agents] the box has every plugin of plugins.toml" "$(printf 'mattpocock-skills\tmattpocock-skills@mattpocock\tmattpocock/skills\t')" kp plugins images/box/plugins.toml "$kt/nope.toml"
check "a plugin line has the registry's pin, tag prefix and agy source" "$(printf 'pstack\tpstack@pstack-claude\tmichael-denyer/pstack-claude\t')" kp plugins images/box/plugins.toml "$kt/nope.toml"
check "a set of skills is no plugin line" "" kp plugins images/box/plugins.toml "$kt/nope.toml"
exact "it is not among the plugins" "0" sh -c "python3 images/box/kitchen.py plugins images/box/plugins.toml '$kt/nope.toml' | grep -c tstack"
check "it is a line of kitchen.py skills: name, repository, branch, commit" "$(printf 'tstack\tt3dotgg/tstack\tmain\t')" kp skills images/box/plugins.toml "$kt/nope.toml"
exact "whose pin is a whole commit" "1" sh -c "python3 images/box/kitchen.py skills images/box/plugins.toml '$kt/nope.toml' | cut -f4 | grep -cxE '[0-9a-f]{40}'"
printf '[agents]\nplugins = ["pstack"]\n' > "$kt/agents.toml"
exact "[agents] plugins without tstack has no set of skills" "" kp skills images/box/plugins.toml "$kt/agents.toml"
printf '[agents]\nplugins = ["tstack"]\n' > "$kt/tstack.toml"
exact "[agents] plugins = [\"tstack\"] has tstack alone" "tstack" sh -c "python3 images/box/kitchen.py skills images/box/plugins.toml '$kt/tstack.toml' | cut -f1; python3 images/box/kitchen.py plugins images/box/plugins.toml '$kt/tstack.toml'"
printf '[tstack]\nskills = "t3dotgg/tstack"\nbranch = "main"\ncommit = "b4260d8"\n' > "$kt/registry.toml"
check "a pin that is not a whole commit is refused" "[tstack] commit must be a commit's 40 hex digits" kp skills "$kt/registry.toml" "$kt/nope.toml"
printf '[tstack]\nskills = "t3dotgg/tstack"\nbranch = "main"\ncommit = "%040d"\nversion = "1"\n' 0 > "$kt/registry.toml"
check "a set of skills takes no key of a plugin" "[tstack] version is not a key of a set of skills" kp skills "$kt/registry.toml" "$kt/nope.toml"
exact "[agents] plugins names the plugins the box has" "1" sh -c "python3 images/box/kitchen.py plugins images/box/plugins.toml '$kt/agents.toml' | grep -c ^pstack"
exact "and no other" "0" sh -c "python3 images/box/kitchen.py plugins images/box/plugins.toml '$kt/agents.toml' | grep -c mattpocock"
check "box.sh reads [agents] from the same file" "agents_plugins=pstack" kp box "$kt/agents.toml"
printf '[agents]\nplugins = []\n' > "$kt/agents.toml"
exact "[agents] plugins = [] has no plugin" "" kp plugins images/box/plugins.toml "$kt/agents.toml"
check "and says it asked" "agents_ask=1" kp box "$kt/agents.toml"
check "the plan says none" "agents     plugins: none" kp plan "$kt/agents.toml"
printf '[agents]\nplugins = ["pstack", "nope"]\n' > "$kt/agents.toml"
check "a plugin plugins.toml does not have is named on stderr" "[agents] plugins names nope, which images/box/plugins.toml does not have" kp plugins images/box/plugins.toml "$kt/agents.toml"
printf '[agents]\nplugins = "pstack"\n' > "$kt/bad.toml"
check "[agents] plugins that is no list is refused" "[agents] plugins must be a list of plugin names" kp plugins images/box/plugins.toml "$kt/bad.toml"
printf '[agents]\nskills = []\n' > "$kt/agents.toml"
check "an unknown key of [agents] is left out with a warning" "kitchen.py: [agents] skills is unknown to this version and left out" kp box "$kt/agents.toml"
# packs.json, the choices of sc-skills: each wins over [agents] plugins, and an entry without one follows it.
check "every entry of plugins.toml is a pack, on by default, with its plugin@marketplace" "$(printf 'pstack\ton\tdefault\tpstack@pstack-claude\nmattpocock-skills\ton\tdefault\tmattpocock-skills@mattpocock\nponytail\ton\tdefault\tponytail@ponytail\ntstack\ton\tdefault\t-')" kp packs images/box/plugins.toml "$kt/nope.toml" "$kt/nope.json"
check "ponytail is a plugin line, agy from a clone of its tag, Codex from a local marketplace" "$(printf 'ponytail\tponytail@ponytail\tDietrichGebert/ponytail\t5.4.0\tv\tgit\tlocal')" kp plugins images/box/plugins.toml "$kt/nope.toml"
check "a plugin without codex has Codex's git marketplace" "$(printf 'mattpocock-skills\tmattpocock-skills@mattpocock\tmattpocock/skills\t1.3.2\tv\tgit\t-')" kp plugins images/box/plugins.toml "$kt/nope.toml"
printf '[ponytail]\nmarketplace = "DietrichGebert/ponytail"\nversion = "5.4.0"\nplugin = "ponytail@ponytail"\ncodex = "git"\n' > "$kt/registry.toml"
check "codex is \"local\" or nothing" "[ponytail] codex must be \"local\", got 'git'" kp plugins "$kt/registry.toml" "$kt/nope.toml"
printf '[agents]\nplugins = ["pstack"]\n' > "$kt/agents.toml"
printf '{"ponytail": "on", "pstack": "off"}\n' > "$kt/packs.json"
check "a pack turned on wins over [agents] plugins, one turned off over it too" "$(printf 'pstack\toff\tthis Box\tpstack@pstack-claude\nmattpocock-skills\toff\tkitchen-setup.toml\tmattpocock-skills@mattpocock\nponytail\ton\tthis Box\tponytail@ponytail\ntstack\toff\tkitchen-setup.toml\t-')" kp packs images/box/plugins.toml "$kt/agents.toml" "$kt/packs.json"
exact "the plugins to install follow it" "ponytail" sh -c "python3 images/box/kitchen.py plugins images/box/plugins.toml '$kt/agents.toml' '$kt/packs.json' | cut -f1"
exact "without packs.json [agents] plugins decides as before" "pstack" sh -c "python3 images/box/kitchen.py plugins images/box/plugins.toml '$kt/agents.toml' '$kt/nope.json' | cut -f1"
printf '{"tstack": "off"}\n' > "$kt/packs.json"
exact "a set of skills turned off over the default is not copied" "" kp skills images/box/plugins.toml "$kt/nope.toml" "$kt/packs.json"
printf '{"nope": "on", "ponytail": "maybe", "tstack": "off"}\n' > "$kt/packs.json"
check "a pack plugins.toml does not have is a warning" "kitchen.py: $kt/packs.json names nope, which plugins.toml does not have" kp packs images/box/plugins.toml "$kt/nope.toml" "$kt/packs.json"
check "a value that is not on or off too" "kitchen.py: $kt/packs.json: ponytail must be \"on\" or \"off\", got 'maybe'" kp packs images/box/plugins.toml "$kt/nope.toml" "$kt/packs.json"
exact "and the rest is read" "tstackoffthisBox-" sh -c "python3 images/box/kitchen.py packs images/box/plugins.toml '$kt/nope.toml' '$kt/packs.json' 2>/dev/null | grep ^tstack"
printf '["ponytail"]\n' > "$kt/packs.json"
check "a packs.json that is no JSON object is a warning" "is not a JSON object, so no pack is turned on or off on this box" kp packs images/box/plugins.toml "$kt/nope.toml" "$kt/packs.json"
exact "and no choice, never a failure: three plugins, one set of skills" "31" sh -c "python3 images/box/kitchen.py plugins images/box/plugins.toml '$kt/nope.toml' '$kt/packs.json' 2>/dev/null | wc -l; python3 images/box/kitchen.py skills images/box/plugins.toml '$kt/nope.toml' '$kt/packs.json' 2>/dev/null | wc -l"
printf 'not json\n' > "$kt/packs.json"
check "nor is one that is not JSON" "could not be read, so no pack is turned on or off on this box" kp plugins images/box/plugins.toml "$kt/nope.toml" "$kt/packs.json"
exact "kitchen-setup.toml is the second argument, with or without packs.json" "pstack" sh -c "python3 images/box/kitchen.py plugins images/box/plugins.toml '$kt/agents.toml' /dev/null | cut -f1"

exact "the box makes nothing group-writable, for msb: box.sh and its shells set umask 022" "2" grep -c "^umask 022" images/box/box.sh
check "T3 starts without GH_TOKEN, so it asks box/bin/gh for the token of the moment" "env -u GH_TOKEN \"\${t3_cmd[@]}\" serve" cat images/box/box.sh
check "box.sh serve takes a port and a clone" "usage: box.sh serve <port> <clone>" bash images/box/box.sh serve x /nowhere

# The git cache (images/box/README.md, "The git cache"), against local repositories. Origin is at
# $gc/origin/owner/repo.git; the mirrors go under $gc/cache.
gc=$kt/gc
git init -q -b trunk "$gc/work"
gc_commit() { git -C "$gc/work" -c user.name=t -c user.email=t@t commit -q --allow-empty -m "$1" && git -C "$gc/work" rev-parse HEAD; }
first_commit=$(gc_commit one)
git clone -q --bare "$gc/work" "$gc/origin/owner/repo.git"
git -C "$gc/work" remote add origin "$gc/origin/owner/repo.git"
gc_url=file://$gc/origin/owner/repo.git
gc_mirror=$gc/cache/file$gc/origin/owner/repo
# shellcheck disable=SC2329 # check calls it
cache() { KITCHEN_GIT_CACHE=1 KITCHEN_GIT_CACHE_DIR=$gc/cache KITCHEN_GIT_CACHE_WAIT=1 images/box/bin/kitchen-git-cache "$@" 2>/dev/null; echo "rc=$?"; }
# shellcheck disable=SC2329 # exact calls it
cache_off() { KITCHEN_GIT_CACHE=0 KITCHEN_GIT_CACHE_DIR=$gc/cache images/box/bin/kitchen-git-cache "$@"; echo "rc=$?"; }
check "the git cache makes a mirror and prints its path" "$(printf '%s.git\nrc=0' "$gc_mirror")" cache "$gc_url"
check "the mirror has origin's commit" "$first_commit" git --git-dir="$gc_mirror.git" rev-parse trunk
check "and origin's default branch" "refs/heads/trunk" git --git-dir="$gc_mirror.git" symbolic-ref HEAD
check "and never collects garbage on its own" "0" git --git-dir="$gc_mirror.git" config gc.auto
second_commit=$(gc_commit two)
git -C "$gc/work" push -q origin trunk
cache "$gc_url" >/dev/null
check "a second call brings the mirror up to date" "$second_commit" git --git-dir="$gc_mirror.git" rev-parse trunk
git -C "$gc/work" push -q origin "$first_commit:refs/pull/1/head"
cache "$gc_url" >/dev/null
exact "the mirror takes origin's branches and tags, not GitHub's pull requests" "0" sh -c "git --git-dir='$gc_mirror.git' for-each-ref refs/pull | wc -l"
exact "with KITCHEN_GIT_CACHE other than 1 it prints nothing" "rc=0" cache_off "$gc_url"
exact "a URL it does not cache prints nothing" "rc=0" cache "https://github.com/owner/../repo.git"
exact "nor does one that names no repository" "rc=0" cache "https://github.com"
exact "an origin that does not answer prints nothing and exits 0" "rc=0" cache "file://$gc/origin/owner/missing.git"
exact "and leaves no half-made mirror" "0" sh -c "ls -d '$gc/cache/file$gc/origin/owner/'missing* 2>/dev/null | grep -vc lock"
held=$(flock "$gc_mirror.lock" sh -c "cd '$PWD' && KITCHEN_GIT_CACHE=1 KITCHEN_GIT_CACHE_DIR='$gc/cache' KITCHEN_GIT_CACHE_WAIT=1 images/box/bin/kitchen-git-cache '$gc_url'; echo rc=\$?" 2>&1)
check "a mirror another Box holds too long prints nothing and exits 0" "$(printf 'going on without it\nrc=0')" echo "$held"
echo garbage > "$gc_mirror.git/HEAD"
check "a mirror that cannot be updated is made again" "$(printf '%s.git\nrc=0' "$gc_mirror")" cache "$gc_url"
check "and has origin's commit" "$second_commit" git --git-dir="$gc_mirror.git" rev-parse trunk
mv "$gc/origin/owner/repo.git" "$gc/origin/owner/away.git"
echo garbage > "$gc_mirror.git/HEAD"
exact "a broken mirror whose origin does not answer prints nothing" "rc=0" cache "$gc_url"
exact "and stays for a later call" "garbage" cat "$gc_mirror.git/HEAD"
mv "$gc/origin/owner/away.git" "$gc/origin/owner/repo.git"
cache "$gc_url" >/dev/null
# The credential travels in -c and the URL, as a sibling's setup passes them; the mirror keeps neither.
creds=(-c "url.file://$gc/origin/.insteadOf=https://tok:URLSECRET@git.example.test/" -c 'credential.helper=!echo password=HELPERSECRET')
check "a URL with user info has its mirror under the host" "$(printf '%s/cache/git.example.test/owner/repo.git\nrc=0' "$gc")" cache "${creds[@]}" "https://tok:URLSECRET@git.example.test/owner/repo.git"
exact "the mirror holds no credential and no user info" "0" sh -c "grep -rlE 'SECRET|tok:|tok@' '$gc/cache/git.example.test' | wc -l"
check "its config names origin without the user info" "https://git.example.test/owner/repo.git" git --git-dir="$gc/cache/git.example.test/owner/repo.git" config remote.origin.url
ref=$(cache "$gc_url" | sed -n 1p)
git clone -q --reference-if-able "$ref" --dissociate "$gc_url" "$gc/clone"
check "a clone with the mirror as its reference has origin's commit" "$second_commit" git -C "$gc/clone" rev-parse HEAD
exact "and does not depend on the mirror afterwards" "0" sh -c "ls '$gc/clone/.git/objects/info/alternates' 2>/dev/null | wc -l"
touch -d '40 days ago' "$gc/cache/git.example.test/owner/repo.git/kitchen-used"
cache "$gc_url" >/dev/null
exact "a mirror no Launch used for 30 days goes" "0" sh -c "ls -d '$gc/cache/git.example.test/owner/repo.git' 2>/dev/null | wc -l"
check "the one just used stays" "kitchen-used" ls "$gc_mirror.git"
touch -d '40 days ago' "$gc_mirror.git/kitchen-used"
cp -R "$gc_mirror.git" "$gc/cache/file/held.git"
flock "$gc/cache/file/held.lock" bash -c "cd '$PWD' && KITCHEN_GIT_CACHE=1 KITCHEN_GIT_CACHE_DIR='$gc/cache' images/box/bin/kitchen-git-cache 'file://$gc/origin/owner/missing.git' 2>/dev/null"
check "an unused mirror another Box holds stays" "kitchen-used" ls "$gc/cache/file/held.git"

# box/bin/git, the wrapper: with KITCHEN_GIT_CACHE=1 a clone takes its mirror from kitchen-git-cache. Origin is
# https://git.example.test/owner/repo.git, which only the -c of $w_to turns into $gc/origin: a mirror made shows that
# the -c reached the helper. The real git is $gc/rec/git, after the wrapper on PATH, which notes what it was asked.
wbin=$PWD/images/box/bin
mkdir -p "$gc/rec" "$gc/w"
printf '#!/usr/bin/env bash\necho "$*" >> %q\nexec %q "$@"\n' "$gc/ran" "$real_git" > "$gc/rec/git"
chmod +x "$gc/rec/git"
git -C "$gc/work" push -q origin trunk:side
w_url=https://git.example.test/owner/repo.git
w_to=url.file://$gc/origin/.insteadOf=https://git.example.test/
w_mirror=$gc/wcache/git.example.test/owner/repo.git
# shellcheck disable=SC2329 # check calls it
# wgit <args>: git on a Box with the cache on (WCACHE=0 turns it off), from $gc/w; WBIN is the wrapper's directory.
wgit() {
  (cd "$gc/w" && env PATH="${WBIN:-$wbin}:$gc/rec:$PATH" KITCHEN_GIT_CACHE="${WCACHE:-1}" KITCHEN_GIT_CACHE_DIR="$gc/wcache" \
    KITCHEN_GIT_CACHE_WAIT=1 timeout 60 git "$@")
  echo "rc=$?"
}
# shellcheck disable=SC2329 # check calls them
wgit_off() { local WCACHE=0; wgit "$@"; }
# shellcheck disable=SC2329
in_bin() { local WBIN=$1; shift; wgit "$@"; }
# shellcheck disable=SC2329 # exact calls it
# by_mirror: how many clones the real git ran with the mirror as their reference since the last fresh
by_mirror() { grep -c -- "clone --reference-if-able $w_mirror --dissociate" "$gc/ran"; }
fresh() { rm -rf "$gc/wcache" "$gc/ran"; : > "$gc/ran"; }
fresh
check "a clone through the wrapper exits as git does" "rc=0" wgit -c "$w_to" clone -q "$w_url"
exact "and the real git cloned with the mirror as its reference" "1" by_mirror
check "the mirror is made from the -c before clone" "$second_commit" git --git-dir="$w_mirror" rev-parse trunk
check "the clone is in git's own target, with origin's commit" "$second_commit" git -C "$gc/w/repo" rev-parse HEAD
exact "and does not depend on the mirror afterwards" "0" sh -c "ls '$gc/w/repo/.git/objects/info/alternates' 2>/dev/null | wc -l"
check "--filter keeps the mirror" "rc=0" wgit -c "$w_to" clone -q --filter=blob:none "$w_url" filtered
check "--depth too" "rc=0" wgit -c "$w_to" clone -q --depth 1 "$w_url" shallow
exact "and the clone is shallow" "1" sh -c "git -C '$gc/w/shallow' rev-list --count HEAD"
check "-b <branch> too" "rc=0" wgit -c "$w_to" clone -q -b side "$w_url" side
check "and the clone is on that branch" "side" git -C "$gc/w/side" rev-parse --abbrev-ref HEAD
exact "each of them with the mirror as its reference" "4" by_mirror
fresh
check "a -c after clone reaches the helper too" "rc=0" wgit clone -q -c "$w_to" -c 'credential.helper=!echo password=HELPERSECRET' "$w_url" after
exact "so the mirror is made and used" "1" by_mirror
exact "and it holds no credential" "0" sh -c "grep -rl SECRET '$gc/wcache' | wc -l"
check "-C names the directory the clone goes in" "rc=0" wgit -C after -c "$w_to" clone -q "$w_url" inner
check "and git's own target is under it" "$second_commit" git -C "$gc/w/after/inner" rev-parse HEAD
fresh
check "an option the wrapper does not know is git's alone" "rc=0" wgit -c "$w_to" clone -q --no-hardlinks "$w_url" unknown
exact "so no mirror is made" "0" sh -c "ls -d '$w_mirror' 2>/dev/null | wc -l"
exact "and git ran as given" "1" grep -cxF -- "-c $w_to clone -q --no-hardlinks $w_url unknown" "$gc/ran"
check "with KITCHEN_GIT_CACHE=0 a clone is git's alone" "rc=0" wgit_off -c "$w_to" clone -q "$w_url" off
exact "and makes no mirror" "0" sh -c "ls -d '$w_mirror' 2>/dev/null | wc -l"
check "a local path is git's alone" "rc=0" wgit clone -q "$gc/origin/owner/repo.git" local
check "and file:// too" "rc=0" wgit clone -q "file://$gc/origin/owner/repo.git" file
exact "neither makes a mirror" "0" sh -c "ls -d '$w_mirror' 2>/dev/null | wc -l"
check "a command other than clone is git's" "git version" wgit --version
check "-C before another command too" "rc=0" wgit -C repo status --short
mkdir "$gc/w/full"
echo mine > "$gc/w/full/keep"
check "a clone into a directory that is not empty fails as git's does" "$(printf "already exists and is not an empty directory.\nrc=128")" wgit -c "$w_to" clone -q "$w_url" full
check "and leaves it as it was" "mine" cat "$gc/w/full/keep"
check "the wrapper twice on PATH runs git once" "rc=0" in_bin "$wbin:$wbin" -c "$w_to" clone -q "$w_url" twice
mkdir -p "$gc/copy"
cp "$wbin/git" "$wbin/kitchen-git-cache" "$gc/copy/"
check "and a copy of it before it too" "rc=0" in_bin "$gc/copy:$wbin" -c "$w_to" clone -q "$w_url" copied
# A mirror that fails the clone: kitchen-git-cache mends a broken one, so a helper here offers a file instead.
mkdir -p "$gc/broken"
cp "$wbin/git" "$gc/broken/"
printf '#!/usr/bin/env bash\necho %q\n' "$gc/not-a-mirror" > "$gc/broken/kitchen-git-cache"
chmod +x "$gc/broken/kitchen-git-cache"
echo x > "$gc/not-a-mirror"
check "a clone the mirror fails is cloned again without it" "$(printf "cloning without it\nrc=0")" in_bin "$gc/broken" -c "$w_to" clone -q "$w_url" mended
check "and has origin's commit" "$second_commit" git -C "$gc/w/mended" rev-parse HEAD
mkdir "$gc/w/empty"
check "into an empty directory that was there, the failure is git's" "rc=128" in_bin "$gc/broken" -c "$w_to" clone -q "$w_url" empty
exact "and the directory stays" "1" sh -c "ls -d '$gc/w/empty' | wc -l"

box=$(mktemp -d)
trap 'rm -rf "$box" "$kt"' EXIT
mkdir -p "$box/.kitchen-setup" "$box/stub"
cp -r images/box "$box/.kitchen-setup/box"
state=$box/.kitchen-setup
# The service: answers its calls in turn with the bodies and HTTP statuses in $box/answers, the last one for every
# call after it, as curl -w '\n%{http_code}' prints them; keeps what it was sent. A status of "down" is a
# connection that fails.
cat > "$box/stub/curl" <<'SH'
#!/usr/bin/env bash
{ echo "$*"; cat; echo; } >> "$HOME/sent"
n=$(($(cat "$HOME/answers/calls") + 1))
echo "$n" > "$HOME/answers/calls"
[ -e "$HOME/answers/$n.status" ] || n=$(ls "$HOME/answers" | grep -c status)
status=$(cat "$HOME/answers/$n.status")
[ "$status" != down ] || { echo "curl: (7) Failed to connect" >&2; exit 7; }
cat "$HOME/answers/$n.body"
printf '\n%s' "$status"
SH
# github-token.sh waits 5 seconds between two tries. The test does not: it notes the wait.
# shellcheck disable=SC2016 # the stub expands them, on the box
printf '#!/bin/sh\n[ "$1" = 5 ] || exec %s "$@"\necho "$1" >> "$HOME/slept"\n' "$(command -v sleep)" > "$box/stub/sleep"
# gh: says which token it was given.
cat > "$box/stub/gh" <<'SH'
#!/bin/sh
echo "gh $* with $GH_TOKEN"
SH
chmod +x "$box/stub/curl" "$box/stub/gh" "$box/stub/sleep"
on_box() { env -u GH_TOKEN HOME="$box" PATH="$state/box/bin:$box/stub:$PATH" "$@"; }
# shellcheck disable=SC2329 # check calls it
token() { on_box bash "$state/box/github-token.sh" "$@"; }
secrets() { printf '%s\n' "$@" | on_box bash "$state/box/box.sh" secrets; }
# answer <status> <body>: what the service answers from now on. and_then <status> <body>: its answer to the call after.
answer() { rm -rf "$box/answers" "$box/sent" "$box/slept"; mkdir "$box/answers"; echo 0 > "$box/answers/calls"; and_then "$@"; }
and_then() {
  local n=$(($(find "$box/answers" -name '*.status' | wc -l) + 1))
  printf '%s' "$2" > "$box/answers/$n.body"; echo "$1" > "$box/answers/$n.status"
}
# shellcheck disable=SC2329 # exact calls it
calls() { cat "$box/answers/calls"; }
now=$(date +%s)
renewed=$'access_token=ghs_NEW_0123456789abcdefghij\nexpires_at=4000000000\n'
# GitHub's two formats of an installation token: 40 characters, and since 2026 ghs_<app id>_<JWT>, about 520
# characters with dots and dashes. Made up: no key signed the long one.
short_token=ghs_16C7e42F292c6912E7710c838347Ae178B4a
long_token=ghs_9001_$(printf 'eyJhbGciOiJSUzI1NiJ9%.0s' 1 2).$(printf 'eyJpbnN0Ijo3N30-_%.0s' $(seq 8)).$(printf 'c2lnbmF0dXJl-_0aZ%.0s' $(seq 20))

answer 200 "$renewed"
secrets PROXY_API_KEY=pk GH_TOKEN=gho_HAND
check "by hand: the box gets no renewal secret" "no" sh -c "test -e $state/github-renewal || echo no"
check "by hand: the token is the one handed over" "gho_HAND" token get
check "by hand: gh gets the box's token, not the one its caller started with" "gh api user with gho_HAND" on_box env GH_TOKEN=gho_STALE gh api user
# mise: names the box's gh only from $HOME, where the box's own config is; mise's shim stops in any other directory.
mkdir -p "$box/.local/bin" "$box/.local/share/mise/shims"
cat > "$box/.local/bin/mise" <<'SH'
#!/bin/sh
[ "$*" = "which gh" ] && [ "$PWD" = "$HOME" ] && echo "$HOME/stub/gh" && exit 0
echo "mise ERROR Config files in $PWD/mise.toml are not trusted." >&2; exit 1
SH
printf '#!/bin/sh\necho "mise ERROR not trusted" >&2; exit 1\n' > "$box/.local/share/mise/shims/gh"
chmod +x "$box/.local/bin/mise" "$box/.local/share/mise/shims/gh"
# A systemd unit's PATH: the system's programs, without the gh and mise of a machine that has them.
mkdir -p "$box/sys"
for f in /usr/bin/* /bin/*; do case ${f##*/} in gh | mise) ;; *) ln -sf "$f" "$box/sys/" ;; esac; done
# shellcheck disable=SC2329 # check calls it
in_unit() { (cd /tmp && env -u GH_TOKEN HOME="$box" PATH="$1" bash "$state/box/bin/gh" api user); }
check "under systemd's PATH, with no gh on it, gh is the one mise installed" "gh api user with gho_HAND" in_unit "$box/sys"
check "mise's shim is passed over: it stops in a directory it does not trust" "gh api user with gho_HAND" in_unit "$box/.local/share/mise/shims:$box/sys"
rm -rf "$box/.local" "$box/sys"
check "by hand: nothing is renewed" "no" sh -c "test -e $box/sent || echo no"
check "by hand: renew says there is no renewal secret" "this box has no renewal secret" token renew

secrets PROXY_API_KEY=pk GH_TOKEN=ghs_OLD GH_RENEWAL_SECRET=kitchen_box_OLD GH_RENEWAL_URL=https://ks.test/renew "GH_TOKEN_EXPIRES_AT=$((now + 3600))"
check "the secrets are for the login user only" "600 600" xargs <<<"$(stat -c %a "$state/env" "$state/github-renewal")"
exact "the renewal secret stays out of the env that every shell exports" "0" grep -c GH_RENEWAL "$state/env"
check "a token with an hour left is not renewed" "ghs_OLD" token get
check "a token with an hour left asks the service nothing" "no" sh -c "test -e $box/sent || echo no"

secrets PROXY_API_KEY=pk GH_TOKEN=ghs_OLD GH_RENEWAL_SECRET=kitchen_box_OLD GH_RENEWAL_URL=https://ks.test/renew "GH_TOKEN_EXPIRES_AT=$((now + 60))"
answer 403 "The Kitchen knows no Box with this renewal secret."
check "a refused renewal stops with the service's reason" "did not renew the GitHub token: The Kitchen knows no Box with this renewal secret." token get
exact "a refusal is final: the service is asked once" "1" calls
exact "a refused renewal gives gh no token" "0" grep -c "gh api" <<<"$(on_box gh api user 2>/dev/null)"
check "a refused renewal leaves the token as it was" "GH_TOKEN=ghs_OLD" cat "$state/env"
not_a_token() { # not_a_token <name> <the service's token line>
  answer 200 "$2"$'\nexpires_at=4000000000\n'
  check "$1 is refused" "answered something that is not a token" token get
  check "$1 leaves the token as it was" "GH_TOKEN=ghs_OLD" cat "$state/env"
}
not_a_token "an error page" "<html>a login page</html>"
not_a_token "an empty token" "access_token="
not_a_token "no token line" "token=$short_token"
not_a_token "a token of two words" "access_token=ghs_two words"
not_a_token "a token of another kind" "access_token=gho_16C7e42F292c6912E7710c838347Ae178B4a"
not_a_token "a token with a control character" $'access_token=ghs_16C7e42F292c\tAe178B4a'
not_a_token "a token with a quote in it" 'access_token=ghs_16C7e42F292c6912E771"c838347Ae178B4a'
not_a_token "a token of fewer than 20 characters" "access_token=ghs_16C7e42F292c"
answer 200 $'access_token=ghs_9001_abcDEF0123+abcDEF0123/abcDEF0123==\nexpires_at=4000000000\n'
check "a token with the rest of base64 in it is taken whole" "ghs_9001_abcDEF0123+abcDEF0123/abcDEF0123==" token get
# A Kitchen in launcher mode renews with its launcher's GitHub App user token (#409).
secrets PROXY_API_KEY=pk GH_TOKEN=ghu_OLD GH_RENEWAL_SECRET=kitchen_box_OLD GH_RENEWAL_URL=https://ks.test/renew "GH_TOKEN_EXPIRES_AT=$((now + 60))"
answer 200 $'access_token=ghu_16C7e42F292c6912E7710c838347Ae178B4a\nexpires_at=4000000000\n'
check "a launcher's user token is taken whole" "ghu_16C7e42F292c6912E7710c838347Ae178B4a" token get
secrets PROXY_API_KEY=pk GH_TOKEN=ghs_OLD GH_RENEWAL_SECRET=kitchen_box_OLD GH_RENEWAL_URL=https://ks.test/renew "GH_TOKEN_EXPIRES_AT=$((now + 60))"
not_a_token "a token of 5000 characters" "access_token=ghs_$(printf 'a%.0s' $(seq 5000))"
answer 200 $'access_token='"$short_token"$'\nexpires_at=soon\n'
check "an expiry that is no number is refused" "answered something that is not a token" token get

# 503 is the Kitchen saying "not now": GitHub did not answer it, or its App lacks something for the moment.
answer 503 "The Kitchen could not ask GitHub what bob may do on moyn-dev/kitchen now"
and_then 200 "$renewed"
check "a renewal the Kitchen cannot answer yet is tried again" "ghs_NEW_0123456789abcdefghij" token get
exact "the second try was the one that renewed" "2" calls
check "the box waits between two tries" "5" cat "$box/slept"
secrets PROXY_API_KEY=pk GH_TOKEN=ghs_OLD GH_RENEWAL_SECRET=kitchen_box_OLD GH_RENEWAL_URL=https://ks.test/renew "GH_TOKEN_EXPIRES_AT=$((now + 60))"
answer down ""
and_then 200 "$renewed"
check "a Kitchen that does not answer is tried again" "ghs_NEW_0123456789abcdefghij" token get
secrets PROXY_API_KEY=pk GH_TOKEN=ghs_OLD GH_RENEWAL_SECRET=kitchen_box_OLD GH_RENEWAL_URL=https://ks.test/renew "GH_TOKEN_EXPIRES_AT=$((now + 60))"
answer 503 "The Kitchen could not ask GitHub what bob may do on moyn-dev/kitchen now"
check "after three tries the renewal stops with the Kitchen's reason" "did not renew the GitHub token: The Kitchen could not ask GitHub" token get
exact "the service was asked three times" "3" calls
check "three tries that failed leave the token as it was" "GH_TOKEN=ghs_OLD" cat "$state/env"

# Both of GitHub's token formats come through whole.
for format in short long; do
  wanted=${format}_token
  secrets PROXY_API_KEY=pk GH_TOKEN=ghs_OLD GH_RENEWAL_SECRET=kitchen_box_OLD GH_RENEWAL_URL=https://ks.test/renew "GH_TOKEN_EXPIRES_AT=$((now + 60))"
  answer 200 "access_token=${!wanted}"$'\nexpires_at=4000000000\n'
  exact "a $format token is renewed whole" "${!wanted}" token get
  exact "a $format token is written whole for new shells" "${!wanted}" on_box bash -c ". $state/env && echo \$GH_TOKEN"
  check "gh gets the $format token" "gh api user with ${!wanted}" on_box gh api user
done
exact "the long token is GitHub's stateless shape: about 520 characters, with dots and dashes" "yes" sh -c "[ ${#long_token} -ge 500 ] && case $long_token in *.*-*) echo yes ;; esac"

secrets PROXY_API_KEY=pk GH_TOKEN=ghs_OLD GH_RENEWAL_SECRET=kitchen_box_OLD GH_RENEWAL_URL=https://ks.test/renew "GH_TOKEN_EXPIRES_AT=$((now + 60))"
answer 200 "$renewed"
check "a token about to expire is renewed" "ghs_NEW_0123456789abcdefghij" token get
check "the Kitchen is sent the renewal secret, off the command line" "--data-urlencode secret@- https://ks.test/renew kitchen_box_OLD" xargs < "$box/sent"
check "a renewal rewrites the token for new shells" "GH_TOKEN=ghs_NEW_0123456789abcdefghij" cat "$state/env"
check "a renewal keeps the proxy key" "PROXY_API_KEY=pk" cat "$state/env"
check "a renewal keeps the renewal secret and takes the new expiry" "GH_RENEWAL_SECRET=kitchen_box_OLD GH_RENEWAL_URL=https://ks.test/renew GH_TOKEN_EXPIRES_AT=4000000000" xargs < "$state/github-renewal"
# A renewal that died after its one rename: the record is new, env is not.
sed -i 's/^GH_TOKEN=.*/GH_TOKEN=ghs_OLD/' "$state/env"
check "a renewal cut short still gives the new token" "ghs_NEW_0123456789abcdefghij" token get
check "a renewal cut short is finished by the next call" "GH_TOKEN=ghs_NEW_0123456789abcdefghij" cat "$state/env"
# The same for a token no renewal would answer: it is written as a shell word, not pasted into a pattern.
record=$(grep -v '^GH_TOKEN=' "$state/github-renewal")
printf 'GH_TOKEN=%q\n%s\n' 'odd&token' "$record" > "$state/github-renewal"
check "a token with a special character is given whole" "odd&token" token get
check "a token with a special character is copied whole" "odd&token" on_box bash -c ". $state/env && echo \$GH_TOKEN"
exact "a token with a special character leaves one GH_TOKEN line" "1" grep -c '^GH_TOKEN=' "$state/env"
sed -i 's/^GH_TOKEN=.*/GH_TOKEN=ghs_NEW_0123456789abcdefghij/' "$state/github-renewal"
check "a renewal keeps the files for the login user only" "600 600" xargs <<<"$(stat -c %a "$state/env" "$state/github-renewal")"
check "gh in a program with the old token gets the new one" "gh pr list with ghs_NEW_0123456789abcdefghij" on_box env GH_TOKEN=ghs_OLD gh pr list
answer 200 $'access_token=ghs_HAND_0123456789abcdefghi\nexpires_at=4000000001\n'
check "renew renews a token that is not due" "renewed GH_TOKEN" token renew
check "renew wrote the new token" "GH_TOKEN=ghs_HAND_0123456789abcdefghi" cat "$state/env"

secrets PROXY_API_KEY=pk GH_TOKEN=ghs_MAIN GH_RENEWAL_SECRET=kitchen_box_OLD GH_RENEWAL_URL=https://ks.test/renew "GH_TOKEN_EXPIRES_AT=$((now + 3600))"
# What `box.sh <owner>/<repo> ...` writes at a Launch: the box's repository, whose owner a bare name in an ask is in.
printf 'Moyn-Dev/kitchen\n' > "$state/repository"
# shellcheck disable=SC2329 # check calls it
sent() { xargs < "$box/sent"; }
granted=$'access_token=ghs_GRANT_0123456789abcdefghij\nexpires_at=4000000000\nrepository=Moyn-Dev/Studio-Next\npermissions=contents:write workflows:write\n'
grant_file=$state/github-grants/moyn-dev__studio-next
# shellcheck disable=SC2329 # exact calls it
token_rc() { token "$@" > /dev/null 2>&1; echo "rc=$?"; }
# shellcheck disable=SC2329 # exact calls it
quiet_rc() { local out rc; out=$(token "$@" 2>&1); rc=$?; echo "${out}rc=$rc"; }
answer 200 "$granted"
check "ask prints what the Kitchen granted" "granted contents:write workflows:write on Moyn-Dev/Studio-Next until" token ask moyn-dev/studio-next workflows:write
check "ask sends the renewal secret off the command line, the repository and the permissions to /grants" "--data-urlencode secret@- --data-urlencode repository=moyn-dev/studio-next --data-urlencode permissions=workflows:write https://ks.test/renew/grants kitchen_box_OLD" sent
check "the grant is written under the repository GitHub named, in lower case" "GRANT_TOKEN=ghs_GRANT_0123456789abcdefghij" cat "$grant_file"
check "the grant file is for the login user only" "600" stat -c %a "$grant_file"
exact "grant <repository> gives the grant's token" "ghs_GRANT_0123456789abcdefghij" token grant Moyn-Dev/Studio-Next
exact "a grant with an hour left asks the Kitchen nothing" "1" calls
exact "get gives the box's own token" "ghs_MAIN" token get
exact "grant for a repository without a grant prints nothing and exits 1" "rc=1" quiet_rc grant moyn-dev/other
exact "grant for something that is no repository too" "rc=1" quiet_rc grant ../../env
check "grants lists the repository, its permissions and its expiry" "$(printf 'Moyn-Dev/Studio-Next\tcontents:write workflows:write\t')" token grants
# A grant for a repository of the same name in another owner: a bare name is not it.
printf 'GRANT_REPOSITORY=someone/studio-next\nGRANT_PERMISSIONS=issues:write\nGRANT_TOKEN=ghs_OTHER_0123456789abcdefghij\nGRANT_EXPIRES_AT=4000000000\n' > "$state/github-grants/someone__studio-next"
answer 200 "$granted"
token ask studio-next pull_requests:read > /dev/null
check "a second ask for a held repository, by its name alone, asks for the held permissions too" "permissions=contents:write pull_requests:read workflows:write https" sent
rm "$state/github-grants/someone__studio-next"
answer 200 "$granted"
token ask moyn-dev/studio-next contents:read > /dev/null
check "a lower level asked again keeps the higher one held" "permissions=contents:write workflows:write https" sent
mv "$state/repository" "$state/repository.away"
check "a bare name on a box that does not know its repository is refused" "name it as owner/name" token ask studio-next contents:read
mv "$state/repository.away" "$state/repository"
answer 403 "moyn-dev/kitchen's default branch does not approve issues:write on moyn-dev/studio-next."
check "a refused ask for more is the Kitchen's sentence" "does not approve issues:write" token ask moyn-dev/studio-next issues:write
check "and keeps the grant held" "GRANT_PERMISSIONS=contents:write\ workflows:write" cat "$grant_file"
sed -i "s/^GRANT_EXPIRES_AT=.*/GRANT_EXPIRES_AT=$((now + 60))/" "$grant_file"
answer 200 "${granted/ghs_GRANT_/ghs_AGAIN_}"
exact "a grant about to expire is asked again" "ghs_AGAIN_0123456789abcdefghij" token grant moyn-dev/studio-next
check "with the permissions it holds" "repository=Moyn-Dev/Studio-Next --data-urlencode permissions=contents:write workflows:write" sent
answer 503 "The Kitchen could not ask GitHub now"
check "an ask the Kitchen cannot answer yet is tried three times, then stops with its sentence" "The Kitchen could not ask GitHub now" token ask moyn-dev/docs contents:read
exact "three times" "3" calls
answer 200 $'access_token=<html>\nexpires_at=4000000000\nrepository=moyn-dev/docs\npermissions=contents:read\n'
check "an answer that is no grant is refused" "answered something that is not a grant" token ask moyn-dev/docs contents:read
answer 200 $'access_token=ghs_GRANT_0123456789abcdefghij\nexpires_at=4000000000\nrepository=../../env\npermissions=contents:read\n'
check "a repository that is no owner/name is refused" "answered something that is not a grant" token ask moyn-dev/docs contents:read
exact "and writes no grant for it" "moyn-dev__studio-next" ls "$state/github-grants"
refusal="moyn-dev/kitchen's default branch does not approve workflows:write on moyn-dev/docs. Add to kitchen-setup.toml there: [[github.grants]] repository = \"docs\" permissions = [\"workflows:write\"]"
answer 403 "$refusal"
check "a refused ask prints the Kitchen's sentence" "$refusal" token ask moyn-dev/docs workflows:write
exact "and fails" "rc=1" token_rc ask moyn-dev/docs workflows:write
exact "a refusal is final: the Kitchen is asked once per ask" "2" calls
answer 400 "admin is no permission the Kitchen grants. It grants contents, pull_requests, issues, workflows, actions, checks and statuses."
check "the Kitchen judges a permission: its sentence comes through" "admin is no permission the Kitchen grants" token ask moyn-dev/docs admin
check "the permission went to the Kitchen as written" "permissions=admin https" sent
check "ask needs a permission" "usage: github-token.sh ask" token ask moyn-dev/docs
sed -i "s/^GRANT_EXPIRES_AT=.*/GRANT_EXPIRES_AT=$((now + 60))/" "$grant_file"
answer 403 "moyn-dev/kitchen's default branch no longer approves workflows:write on moyn-dev/studio-next."
check "a grant the default branch no longer approves is refused at its renewal" "no longer approves" token grant moyn-dev/studio-next
check "and taken off the box" "no" sh -c "test -e $grant_file || echo no"
exact "grant has none for it after" "rc=1" quiet_rc grant moyn-dev/studio-next
check "grants says when the box holds none" "this box holds no grant" token grants

answer 200 "$granted"
token ask moyn-dev/studio-next workflows:write > /dev/null
# shellcheck disable=SC2329 # check calls it
helper() { printf '%s\n' "${@:2}" "" | on_box git-credential-kitchen "$1"; }
check "git gets the grant's token for its repository" "$(printf 'username=x-access-token\npassword=ghs_GRANT_0123456789abcdefghij')" helper get protocol=https host=github.com path=moyn-dev/studio-next.git
check "named in another case, without .git" "password=ghs_GRANT_0123456789abcdefghij" helper get protocol=https host=github.com path=Moyn-Dev/Studio-Next
check "Git LFS, whose path goes on after the repository, gets it too" "password=ghs_GRANT_0123456789abcdefghij" helper get protocol=https host=github.com path=moyn-dev/studio-next.git/info/lfs
check "without .git too" "password=ghs_GRANT_0123456789abcdefghij" helper get protocol=https host=github.com path=moyn-dev/studio-next/info/lfs
check "a repository without a grant goes to gh, with the box's token" "gh auth git-credential get with ghs_MAIN" helper get protocol=https host=github.com path=moyn-dev/other.git
check "and gh ignores a GH_REPO that names a held grant" "gh auth git-credential get with ghs_MAIN" on_box env GH_REPO=moyn-dev/studio-next bash -c 'printf "%s\n" protocol=https host=github.com path=moyn-dev/other.git "" | git-credential-kitchen get'
check "so does a request without a path" "gh auth git-credential get with ghs_MAIN" helper get protocol=https host=github.com
check "and another host" "gh auth git-credential get with ghs_MAIN" helper get protocol=https host=gist.github.com path=moyn-dev/studio-next.git
check "store goes to gh" "gh auth git-credential store with ghs_MAIN" helper store protocol=https host=github.com path=moyn-dev/studio-next.git username=x-access-token password=p
check "erase goes to gh" "gh auth git-credential erase with ghs_MAIN" helper erase protocol=https host=github.com path=moyn-dev/studio-next.git
printf 'GH_HOST=github.example.test\n' >> "$state/env"
check "the Enterprise host GH_HOST names in env gets the grant's token" "password=ghs_GRANT_0123456789abcdefghij" helper get protocol=https host=github.example.test path=moyn-dev/studio-next.git
sed -i '/^GH_HOST=/d' "$state/env"
check "real git asks the helper with the path and takes the grant's token" "password=ghs_GRANT_0123456789abcdefghij" on_box git -c credential.helper= -c "credential.https://github.com.helper=!'$state/box/bin/git-credential-kitchen'" -c credential.https://github.com.useHttpPath=true credential fill <<<$'url=https://github.com/moyn-dev/studio-next.git\n'
check "gh -R <repository> gets the grant's token" "gh pr list -R moyn-dev/studio-next with ghs_GRANT_0123456789abcdefghij" on_box gh pr list -R moyn-dev/studio-next
check "gh --repo <repository> too" "with ghs_GRANT_0123456789abcdefghij" on_box gh pr create --repo moyn-dev/studio-next
check "gh --repo=<repository> too" "with ghs_GRANT_0123456789abcdefghij" on_box gh pr create --repo=Moyn-Dev/Studio-Next
check "gh with GH_REPO naming it too" "gh pr list with ghs_GRANT_0123456789abcdefghij" on_box env GH_REPO=moyn-dev/studio-next gh pr list
check "gh for another repository gets the box's token" "with ghs_MAIN" on_box gh pr list -R moyn-dev/other
check "gh without a repository gets the box's token" "gh api user with ghs_MAIN" on_box gh api user
secrets PROXY_API_KEY=pk GH_TOKEN=ghs_MAIN GH_RENEWAL_SECRET=kitchen_box_OLD GH_RENEWAL_URL=https://ks.test/renew "GH_TOKEN_EXPIRES_AT=$((now + 3600))"
check "a Launch takes the grants off the box: the next audience may differ" "no" sh -c "test -e $state/github-grants || echo no"
rm -rf "$state/github-grants" "$state/repository"

# A renewal under way when a launch by hand arrives: the launch waits for it, then its token stands.
# flock here tells the test that it was asked, so the test knows the launch has reached the lock.
cat > "$box/stub/flock" <<SH
#!/bin/sh
echo asked >> "\$HOME/locks"
exec $(command -v flock) "\$@"
SH
chmod +x "$box/stub/flock"
cat > "$box/stub/curl" <<'SH'
#!/usr/bin/env bash
cat > /dev/null
touch "$HOME/asked"
while [ ! -e "$HOME/go" ]; do sleep 0.05; done
cat "$HOME/answers/1.body"
printf '\n200'
SH
answer 200 "$renewed"
token renew > /dev/null 2>&1 &
while [ ! -e "$box/asked" ]; do sleep 0.05; done
secrets PROXY_API_KEY=pk GH_TOKEN=gho_HAND &
for _ in $(seq 100); do [ "$(wc -l < "$box/locks")" -ge 2 ] && break; sleep 0.05; done
exact "a launch asks for the renewal's lock" "2" wc -l < "$box/locks"
exact "a launch writes nothing while a renewal holds the lock" "0" grep -c gho_HAND "$state/env"
touch "$box/go"
wait
check "a launch during a renewal ends with the launch's token" "gho_HAND" token get
check "a launch by hand takes an earlier renewal secret off the box" "no" sh -c "test -e $state/github-renewal || echo no"
# A box launched before #296 kept its launcher's refresh token. The next Launch removes it.
printf 'GH_REFRESH_TOKEN=ghr_LAUNCHERS\n' > "$state/github-refresh"
secrets PROXY_API_KEY=pk GH_TOKEN=ghs_LAUNCH GH_RENEWAL_SECRET=kitchen_box_NEW GH_RENEWAL_URL=https://ks.test/renew "GH_TOKEN_EXPIRES_AT=$((now + 3600))"
check "a Launch takes a launcher's refresh token off a box launched before" "no" sh -c "test -e $state/github-refresh || echo no"
exact "no refresh token is left anywhere a Launch writes" "0" sh -c "cat $state/env $state/github-renewal | grep -c ghr_"

# The repo's own setup, with real mise: the task runs with what the box was handed, and its failure is no stop.
secrets PROXY_API_KEY=pk GH_TOKEN=gho_HAND GIT_MOYN_TOKEN=mirror-token
mkdir -p "$box/with" "$box/failing" "$box/without"
# shellcheck disable=SC2016 # the task expands it, on the box
printf '[tasks.setup]\nrun = "echo setup was handed $GIT_MOYN_TOKEN"\n' > "$box/with/mise.toml"
printf '[tasks.setup]\nrun = "echo no; exit 3"\n' > "$box/failing/mise.toml"
printf '[tasks.other]\nrun = "true"\n' > "$box/without/mise.toml"
# shellcheck disable=SC2329 # check calls it
setup() { (cd "$box/$1" && on_box env MISE_TRUSTED_CONFIG_PATHS="$box" bash "$state/box/box.sh" setup; echo "rc=$?"); }
check "a repo's secret is in the env every shell on the box reads" "GIT_MOYN_TOKEN=mirror-token" cat "$state/env"
if command -v mise >/dev/null; then
  check "a repo's setup task runs with the secrets the box was handed" "setup was handed mirror-token" setup with
  check "a failing setup is printed" "!! the repo's mise task setup failed" setup failing
  check "a failing setup does not stop the box" "rc=0" setup failing
  check "a repo without a setup task is left alone" "the repo has no mise task setup" setup without
else
  skip "the repo's setup task" "no mise on PATH"
fi

# The branch a box works on, with real git: origin is a bare repo in the test's home.
# gh here stands in for gh pr: $HOME/fork says whether the pull request is from a fork, its head branch is feature.
mkdir -p "$box/pr"
cat > "$box/pr/gh" <<'SH'
#!/bin/sh
case "$1 $2" in
  "pr view") cat "$HOME/fork" ;;
  "pr checkout") git fetch -q origin feature && git switch -q -c feature --track origin/feature ;;
esac
SH
chmod +x "$box/pr/gh"
git_env=(GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t GIT_CONFIG_GLOBAL=/dev/null)
in_box() { (cd "$1" && shift && env "${git_env[@]}" HOME="$box" PATH="$state/box/bin:$box/pr:$PATH" "$@"); }
# shellcheck disable=SC2329 # check calls it
branch() { in_box "$1" bash "$state/box/box.sh" branch "${@:2}"; }
git init -q --bare -b main "$box/origin.git"
in_box "$box" git clone -q origin.git seed 2>/dev/null
in_box "$box/seed" git commit -q --allow-empty -m first
in_box "$box/seed" git push -q origin main
in_box "$box/seed" git switch -q -c feature
in_box "$box/seed" git commit -q --allow-empty -m feature
in_box "$box/seed" git push -q origin feature
in_box "$box" git clone -q origin.git one
main=$(in_box "$box/seed" git rev-parse main)

check "an issue's box gets a new issues/<n>" "on branch issues/12" branch "$box/one" issues 12
check "a new issues/<n> starts from the default branch" "$main" in_box "$box/one" git rev-parse HEAD
check "a second launch keeps the box on issues/<n>" "on branch issues/12" branch "$box/one" issues 12
in_box "$box/one" git commit -q --allow-empty -m work
in_box "$box/one" git push -q origin issues/12
work=$(in_box "$box/one" git rev-parse HEAD)
in_box "$box" git clone -q origin.git two
check "issues/<n> on origin is checked out, not made again" "on branch issues/12" branch "$box/two" issues 12
check "issues/<n> from origin has origin's commits" "$work" in_box "$box/two" git rev-parse HEAD
in_box "$box/one" git switch -q main
check "a box back on main is switched to issues/<n>" "on branch issues/12" branch "$box/one" issues 12
echo false > "$box/fork"
check "a pull request's box is on its head branch" "on branch feature" branch "$box/two" pull 27
echo true > "$box/fork"
check "a pull request from a fork is refused" "pull request #27 is from a fork" branch "$box/one" pull 27
check "a refused pull request leaves the clone's branch alone" "issues/12" in_box "$box/one" git rev-parse --abbrev-ref HEAD
check "branch takes only issues or pull" "usage: box.sh branch" branch "$box/one" tree 1
# Another Box (#547) is given its own branch, box/<its name>, never issues/<n> or the head.
echo false > "$box/fork"
in_box "$box" git clone -q origin.git three
check "another box of an issue gets its own branch" "on branch box/t-kitchen-12-i2" branch "$box/three" issues 12 box/t-kitchen-12-i2
check "another box's own branch starts from the default branch" "$main" in_box "$box/three" git rev-parse HEAD
check "a second launch keeps another box on its own branch" "on branch box/t-kitchen-12-i2" branch "$box/three" issues 12 box/t-kitchen-12-i2
in_box "$box" git clone -q origin.git four
check "another box of a pull request gets its own branch" "on branch box/t-kitchen-pr27-i2" branch "$box/four" pull 27 box/t-kitchen-pr27-i2
feature=$(in_box "$box/seed" git rev-parse feature)
check "another pull request box's branch starts from the head" "$feature" in_box "$box/four" git rev-parse HEAD
check "an own branch that is no box/<name> is refused" "is no Box's own branch" branch "$box/four" issues 12 issues/12
check "a refused own branch leaves the clone's branch alone" "box/t-kitchen-pr27-i2" in_box "$box/four" git rev-parse --abbrev-ref HEAD

# kitchen on a box: dpkg says the packages are there, sudo is never needed.
cat > "$box/pr/dpkg-query" <<'SH'
#!/bin/sh
for _ in $(seq $(($# - 3))); do echo installed; done
SH
chmod +x "$box/pr/dpkg-query"
kitchen() { in_box "$box/one" bash "$state/box/box.sh" kitchen; }
cp "$kt/kitchen-setup.toml" "$state/kitchen-setup.toml"
printf '[secrets.B_TOKEN]\ndescription = "granted"\nrequired = true\n' >> "$state/kitchen-setup.toml"
echo "B_TOKEN=granted-value" >> "$state/env"
knote=$(kitchen 2>&1)
check "kitchen writes no env file into the clone" "no" sh -c "test -e $box/one/.env.e2e || echo no"
check "the note names the secrets the box has" "Its secrets, in ~/.kitchen-setup/env: B_TOKEN." echo "$knote"
check "the note names the secrets that are not set" "Not set: CLOUDFLARE_TOKEN." echo "$knote"
exact "the note holds no value" "0" grep -c granted-value <<<"$knote"
check "the note names the packages" "Its packages are installed: incus." echo "$knote"
if [ -r /dev/kvm ] && [ -w /dev/kvm ] && [ -e /dev/vsock ]; then
  check "the note names VMs on a box that can run them" "It has security.nesting (required), /dev/kvm and vsock (VMs)." echo "$knote"
else
  check "an optional kvm on a box that cannot run VMs goes on" "kitchen-setup.toml marks kvm optional" echo "$knote"
  sed -i 's/^kvm = "optional"/kvm = "required"/' "$state/kitchen-setup.toml"
  check "a required kvm stops a box that cannot run VMs" "kitchen-setup.toml requires kvm" kitchen
fi
rm "$state/kitchen-setup.toml"
check "a repo without kitchen-setup.toml gets nothing" "the repo has no kitchen-setup.toml" kitchen


# kitchen-read (README.md, "A Link Box") with the real curl, against a stand-in for the Kitchen's POST
# /api/link/read: it notes the form it got and answers the status and the body that $kr/answer holds.
kr=$(mktemp -d)
mkdir -p "$kr/.kitchen-setup" "$kr/stub"
cat > "$kr/kitchen.py" <<'PY'
import http.server, sys, urllib.parse
d = sys.argv[1]
class Kitchen(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        form = urllib.parse.parse_qs(self.rfile.read(int(self.headers["Content-Length"])).decode())
        with open(d + "/form", "w") as f:
            f.write(" ".join(f"{k}={v[0]}" for k, v in sorted(form.items())))
        status, body = open(d + "/answer").read().split(" ", 1)
        self.send_response(int(status))
        self.send_header("Content-Type", "text/plain")
        self.send_header("Location", "http://127.0.0.1:1/elsewhere")
        self.end_headers()
        self.wfile.write(body.encode())
    def log_message(self, *a):
        pass
server = http.server.HTTPServer(("127.0.0.1", 0), Kitchen)
with open(d + "/port", "w") as f:
    f.write(str(server.server_port))
server.serve_forever()
PY
python3 -I "$kr/kitchen.py" "$kr" &
kr_server=$!
for _ in $(seq 100); do [ -s "$kr/port" ] && break; sleep 0.1; done
# shellcheck disable=SC2016 # the stub expands them when it runs
printf '#!/bin/sh\nprintf "%%s\\n" "$@" >> "$HOME/argv"\nexec /usr/bin/curl "$@"\n' > "$kr/stub/curl"
chmod +x "$kr/stub/curl"
printf 'KITCHEN_READ_SECRET=kitchen_read_0123456789012345678901234567890123456789\nKITCHEN_READ_URL=http://127.0.0.1:%s/api/link/read\n' \
  "$(cat "$kr/port")" > "$kr/.kitchen-setup/env"
# shellcheck disable=SC2329 # check calls it
kread() { env -i HOME="$kr" PATH="$kr/stub:/usr/bin:/bin" bash images/box/bin/kitchen-read "$@"; echo " rc=$?"; }
printf '200 the post' > "$kr/answer"
# shellcheck disable=SC2016 # the url is sent as written
url='https://x.com/a/status/1?s=20&t=$(id)'
exact "kitchen-read prints the Kitchen's text" "thepostrc=0" kread "$url"
exact "and sends the secret and the url as form fields, as given" "secret=kitchen_read_0123456789012345678901234567890123456789url=$url" cat "$kr/form"
exact "the secret is in no command line" "0" grep -c kitchen_read_ "$kr/argv"
for answer in "403 3" "422 4" "429 5" "500 1" "302 1"; do
  printf '%s why not' "${answer% *}" > "$kr/answer"
  check "kitchen-read exits ${answer#* } on ${answer% *}, with the reason" "$(printf 'why not\nkitchen-read: the Kitchen answered %s\n rc=%s' "${answer% *}" "${answer#* }")" kread "$url"
done
exact "and prints nothing on stdout then" "" sh -c "env -i HOME='$kr' PATH=/usr/bin:/bin bash images/box/bin/kitchen-read https://x.com/a/status/1 2>/dev/null"
check "kitchen-read takes one url" "usage: kitchen-read <url>" kread
kill "$kr_server"
wait "$kr_server" 2>/dev/null
check "a Kitchen that does not answer is exit 1" "$(printf 'the Kitchen did not answer\n rc=1')" kread "$url"
: > "$kr/.kitchen-setup/env"
check "a Box without a read secret says so" "$(printf 'only a Link Box does\n rc=2')" kread "$url"
rm -rf "$kr"

# A whole Launch as the Kitchen runs it (images/box/README.md): box.sh secrets, the main form, box.sh pair, in a
# home made for the test. Every program the Box would run that changes the machine or reaches the network is a
# script here; git and python3 are real, and node, for the thread's path.
lb=$(mktemp -d)
trap 'rm -rf "$box" "$kt" "$lb"' EXIT
if ! command -v node >/dev/null; then
  skip "a whole Launch" "no node on PATH, which box.sh reads T3's threads with"
  exit $bad
fi
mkdir -p "$lb/.kitchen-setup" "$lb/stub" "$lb/.local/bin" "$lb/run/systemd"
cp -r images/box "$lb/.kitchen-setup/box"
python3 -c 'import socket, sys; socket.socket(socket.AF_UNIX).bind(sys.argv[1])' "$lb/run/systemd/private"
stub() { printf '#!/usr/bin/env bash\n%s\n' "$2" > "$lb/stub/$1"; chmod +x "$lb/stub/$1"; }
# sshd: this computer's own when it has penalties (OpenSSH 9.8 or later), with a config that includes the drop-ins
# box.sh writes under $lb/root, and a host key of the test. Else an sshd older than the option, which the test can
# drive without one: $lb/sshd-old makes the stub that too. $lb/sshd-line makes it an sshd whose -T prints that file.
real_sshd=''
mkdir -p "$lb/root/etc/ssh/sshd_config.d"
ssh-keygen -q -t ed25519 -N '' -f "$lb/hostkey" 2>/dev/null
for s in "$(command -v sshd 2>/dev/null)" /usr/sbin/sshd /usr/bin/sshd; do
  if [ -x "$s" ] && "$s" -T -f /dev/null -h "$lb/hostkey" 2>/dev/null | grep -ci '^persourcepenalties ' >/dev/null; then real_sshd=$s; break; fi
done
printf 'Include %s/root/etc/ssh/sshd_config.d/*.conf\nPidFile none\n' "$lb" > "$lb/sshd_config"
# shellcheck disable=SC2016 # the stub expands them when it runs
printf '#!/usr/bin/env bash
if [ -e "$HOME/sshd-line" ]; then
  case "$*" in *-T*) cat "$HOME/sshd-line" ;; esac
  exit 0
fi
if [ -e "$HOME/sshd-old" ] || [ -z "%s" ]; then
  case "$*" in *PerSource*) echo "command-line: line 0: Bad configuration option: PerSourcePenalties"; exit 255 ;; esac
  echo "port 22"; exit 0
fi
exec "%s" "$@" -f "$HOME/sshd_config" -h "$HOME/hostkey"
' "$real_sshd" "$real_sshd" > "$lb/stub/sshd"
chmod +x "$lb/stub/sshd"
# Each stub notes its call in calls. sudo changes nothing outside the test: tee writes under $lb/root.
# shellcheck disable=SC2016 # the stubs expand them when they run
{
  stub sudo 'echo "sudo $*" >> "$HOME/calls"
[ ! -e "$HOME/sudo-asks" ] || { echo "sudo: a password is required" >&2; exit 1; }
case "$*" in
  *"journalctl --vacuum"*) [ ! -e "$HOME/journal-fails" ] || exit 1 ;;
  *"apt-get install"*) [ ! -e "$HOME/apt-fails" ] || { echo "E: Unable to fetch some archives"; exit 100; } ;;
esac
case $1 in
  tee) mkdir -p "$HOME/root${2%/*}"; cat > "$HOME/root$2" ;;
  sshd) shift; exec sshd "$@" ;;
  env) case "$*" in *" browser setup "*) exec "$@" ;; esac ;;
  xargs) tr "\\0" "\\n" >> "$HOME/chowned"; [ ! -e "$HOME/chown-fails" ] || exit 1 ;;
esac'
  # What under ~/.t3 is not the user's: the lines of $HOME/not-mine, and a directory find cannot read. Else find.
  stub find 'case "$*" in *"! -uid"*)
  [ ! -e "$HOME/not-mine" ] || sort "$HOME/not-mine"
  echo "find: $HOME/.t3/worktrees/w/db: Permission denied" >&2; exit 1 ;;
esac
exec "$(PATH=/usr/bin:/bin command -v find)" "$@"'
  # $HOME/browser-apt-missing: the packages of T3's browser are not installed.
  stub dpkg-query 'case "$*" in *libnss3*) [ ! -e "$HOME/browser-apt-missing" ] || exit 0 ;; esac
for _ in $(seq $(($# - 3))); do echo installed; done'
  stub getent 'echo "$2:x:992:"'
  stub loginctl 'echo no'
  # The user units it enabled are lines of $HOME/enabled, the ones it started lines of $HOME/active.
  stub systemctl 'echo "systemctl $*" >> "$HOME/calls"
drop() { local f=$1 u; shift; touch "$HOME/$f"; for u in "$@"; do grep -vxF "$u" "$HOME/$f" > "$HOME/$f.new"; mv "$HOME/$f.new" "$HOME/$f"; done; }
case "$2 $3" in
  "-q enable") echo "$4" >> "$HOME/enabled" ;;
  "-q is-enabled") grep -qxF "$4" "$HOME/enabled" 2>/dev/null ;;
  "-q disable") drop enabled "${@:5}"; drop active "${@:5}" ;;
  "-q is-active") grep -qxF "$4" "$HOME/active" 2>/dev/null ;;
  # A T3 that ran before ($HOME/t3-ran) ends with any stop or restart of its unit.
  "stop "*) [[ " $* " != *" kitchen-t3.service "* ]] || rm -f "$HOME/t3-ran" ;;
  "start "*) for u in "${@:3}"; do drop active "$u"; echo "$u" >> "$HOME/active"; done; rm -f "$HOME/t3-ran" ;;
  "-q start" | "restart "*) drop active "${@: -1}"; echo "${@: -1}" >> "$HOME/active"; [ "${@: -1}" != kitchen-t3.service ] || rm -f "$HOME/t3-ran"
    # A T3 that starts writes its database: with $HOME/t3-follows, the version config.toml names.
    if [ "${@: -1}" = kitchen-t3.service ] && [ -e "$HOME/t3-follows" ] && [ -d "$HOME/.t3/userdata" ]; then
      echo "wal of $(sed -n "s/^\"npm:t3\" = \"\(.*\)\"$/\1/p" "$HOME/.config/mise/config.toml")" > "$HOME/.t3/userdata/state.sqlite-wal"
    fi ;;
  "show kitchen-t3.service") n=$(cat "$HOME/t3-shows" 2>/dev/null || echo 0); echo $((n + 1)) > "$HOME/t3-shows"
    case $(cat "$HOME/t3-unit" 2>/dev/null) in
      crashed-once) printf "ActiveState=active\nNRestarts=%s\n" $((n > 0)) ;;
      crashes) printf "ActiveState=activating\nNRestarts=%s\n" $((n + 4)) ;;
      ended) printf "ActiveState=inactive\nNRestarts=0\n" ;;
      *) printf "ActiveState=active\nNRestarts=0\n" ;;
    esac ;;
  "--no-pager status") echo "the status of $4" ;;
  # The MainPID of the unit, a process of $HOME/proc, from $HOME/t3-mainpid.
  "show -p") cat "$HOME/t3-mainpid" 2>/dev/null || echo 0 ;;
esac'
  # T3 answers, or fails for the number of asks that $HOME/t3-down holds.
  # The guest API answers the Box's default port from $HOME/default-port, or fails without it.
  stub curl 'echo "curl $*" >> "$HOME/calls"
case "$*" in
  *user.sandcastle.v2.default-port*) cat "$HOME/default-port" 2>/dev/null || exit 22 ;;
  # With $HOME/t3-follows, T3 is the one config.toml names, and answers unless $HOME/t3-broken/<its version> is there.
  *127.0.0.1:3773/.well-known/t3/environment)
    # $HOME/t3-ran: a T3 of that version still runs, whatever config.toml names, until its unit stops.
    if [ -e "$HOME/t3-ran" ]; then
      echo "{\"serverVersion\":\"$(cat "$HOME/t3-ran")\"}"
    elif [ -e "$HOME/t3-follows" ]; then
      v=$(sed -n "s/^\"npm:t3\" = \"\(.*\)\"$/\1/p" "$HOME/.config/mise/config.toml")
      [ ! -e "$HOME/t3-broken/$v" ] || exit 22
      echo "{\"serverVersion\":\"$v\"}"
    else
      cat "$HOME/t3-runs" 2>/dev/null || exit 22
    fi ;;
  *storage.googleapis.com/chrome-for-testing-public/*) while [ "$1" != -o ]; do shift; done; cp "$HOME/chrome.zip" "$2" ;;
  *127.0.0.1:3773) [ ! -e "$HOME/t3-follows" ] || [ ! -e "$HOME/t3-broken/$(sed -n "s/^\"npm:t3\" = \"\(.*\)\"$/\1/p" "$HOME/.config/mise/config.toml")" ] || exit 7
    n=$(cat "$HOME/t3-down" 2>/dev/null || echo 0)
    [ "$n" -le 0 ] || { echo $((n - 1)) > "$HOME/t3-down"; exit 7; } ;;
esac'
  # No test waits a second for a unit: each sleep is a line.
  stub sleep 'echo sleep >> "$HOME/sleeps"'
  # systemd-run runs the unit's command at once, into the file its StandardOutput appends to.
  stub systemd-run 'echo "systemd-run $*" >> "$HOME/calls"
[ ! -e "$HOME/systemd-run-fails" ] || { echo "Failed to start transient service unit" >&2; exit 1; }
log=/dev/null
while [ $# -gt 0 ] && [ "$1" != /bin/bash ]; do case $1 in StandardOutput=append:*) log=${1#StandardOutput=append:} ;; esac; shift; done
"$@" >> "$log" 2>&1'
  for c in claude codex agy msb make docker incus op; do stub "$c" 'exit 0'; done
  # herdr's integrations, as herdr 0.9.5 makes them: a hook script, and its hook beside the others in the agent's
  # settings, once. Each call is a line in calls.
  stub herdr 'echo "herdr $*" >> "$HOME/calls"
[ "$1 $2" = "integration install" ] || exit 0
case $3 in
  claude) f=$HOME/.claude/settings.json hook=$HOME/.claude/hooks/herdr-agent-state.sh ;;
  codex) f=$HOME/.codex/hooks.json hook=$HOME/.codex/herdr-agent-state.sh
    grep -qxF "[features]" "$HOME/.codex/config.toml" 2>/dev/null || printf "\n[features]\nhooks = true\n" >> "$HOME/.codex/config.toml" ;;
  antigravity-cli) f=$HOME/.gemini/config/hooks.json hook=$HOME/.gemini/config/hooks/herdr-agent-state.sh
    mkdir -p "${f%/*}" "${hook%/*}"; echo "# herdr agent state" > "$hook"
    { cat "$f" 2>/dev/null || echo "{}"; } | jq --arg c "bash $hook session" ".herdr = {PreInvocation: [{type: \"command\", command: \$c}]}" > "$f.new" && mv "$f.new" "$f"
    exit 0 ;;
  *) exit 2 ;;
esac
mkdir -p "${f%/*}" "${hook%/*}"
echo "# herdr agent state" > "$hook"
c="bash $hook session"
{ cat "$f" 2>/dev/null || echo "{}"; } | jq --arg c "$c" "if any(.hooks.SessionStart[]?.hooks[]?; .command == \$c) then . else .hooks.SessionStart += [{hooks: [{type: \"command\", command: \$c}]}] end" > "$f.new" && mv "$f.new" "$f"'
  # The step docker writes /etc/docker/daemon.json with jq.
  command -v jq >/dev/null || stub jq 'exit 0'
  # sc-port keeps its open list in $HOME/ports.d and notes each open on one line in calls. With
  # $HOME/sc-port-fails, opening fails.
  stub sc-port 'case $1 in
  open) [ ! -e "$HOME/sc-port-fails" ] || { echo "sc-port: cannot write" >&2; exit 1; }
    echo "sc-port $*" >> "$HOME/calls"
    mkdir -p "$HOME/ports.d"
    for p in "${@:2}"; do : > "$HOME/ports.d/$p"; echo "$p"; done ;;
  close) for p in "${@:2}"; do rm -f "$HOME/ports.d/$p"; done ;;
  list) ls -A "$HOME/ports.d" 2>/dev/null | sort -n ;;
  url) [ ! -e "$HOME/sc-port-fails" ] || exit 1; echo "https://$2-foo.boxes.test" ;;
esac'
  stub gh 'case "$1 $2" in
  # What GitHub answers an installation token, which is all a box holds.
  "api user") echo "gh: Resource not accessible by integration (HTTP 403)" >&2; exit 1 ;;
  # gh runs git from PATH, with its own credential helper, as gh 2.x does.
  "repo clone") echo "gh $*" >> "$HOME/calls"; git -c credential.helper= clone -q "${@:6}" "https://github.com/$3.git" "$4" ;;
  *) echo "gh $* with $GH_TOKEN, for another host ${GH_ENTERPRISE_TOKEN:-none}" >> "$HOME/calls" ;;
esac'
  stub jot '[ "$JOT_NO_AUTO_UPDATE" = 1 ] || exit 1
echo "jot $* with ${JOT_TOKEN:-none} at ${JOT_SERVER:-none}, keyring disabled ${JOT_DISABLE_KEYRING:-0}"'
  # The npm launcher: its first run downloads the installed T3's runtime, a copy of $HOME/runtime-template when there.
  stub t3 'if [ "$1 $2 ${4:-}" = "thread start -" ]; then
  echo "t3 $1 $2 $3 $(cat) ${*:5}" >> "$HOME/calls"
else
  echo "t3 $*" >> "$HOME/calls"
fi
if [ "$*" = --version ] && [ -e "$HOME/runtime-template" ]; then
  v=$(cat "$HOME/t3-installed") && mkdir -p "$HOME/.t3/runtime/versions/$v" && cp "$HOME/runtime-template" "$HOME/.t3/runtime/versions/$v/t3"
fi
case "$1 $2" in
  "serve --host") echo "links on $T3CODE_HOSTED_APP_URL, telemetry $T3CODE_TELEMETRY_ENABLED" ;;
  "thread list") if [ "${3:-}" = --json ]; then cat "$HOME/threads" 2>/dev/null || echo "[]"; fi ;;
  # Each thread under the title it was started with, numbered th-1, th-2, ... in the order they started.
  "thread start") title=""; while [ $# -gt 0 ]; do [ "$1" != --title ] || title=$2; shift; done
    jq --arg t "$title" '"'"'. + [{title: $t, link: "http://box.test:3773/threads/th-\(length + 1)"}]'"'"' \
      "$HOME/threads" 2>/dev/null > "$HOME/threads.new" || jq -n --arg t "$title" '"'"'[{title: $t, link: "http://box.test:3773/threads/th-1"}]'"'"' > "$HOME/threads.new"
    mv "$HOME/threads.new" "$HOME/threads" ;;
  "pair --ttl") [ -z "${T3_PAIR_FAILS:-}" ] || { echo "Pairing code: CODE"; exit 7; }
    printf "Pairing URL: http://box.test:3773/pair#token=T\nApp link: t3code://pair?x\n" ;;
esac'
}
cat > "$lb/.local/bin/mise" <<'SH'
#!/usr/bin/env bash
case "$1 $2" in
  "which jot") [ "$PWD" = "$HOME" ] && echo "$HOME/stub/jot" ;;
  "ls --current") [ "$3" = --missing ] || echo "gh 2.106.0" ;;
  "current npm:t3") cat "$HOME/t3-installed" 2>/dev/null ;;
  "current codex") cat "$HOME/codex-installed" 2>/dev/null ;;
  # Only the installed T3 is there: an older one that still runs was removed.
  "where npm:t3@"*) [ "$2" = "npm:t3@$(cat "$HOME/t3-installed" 2>/dev/null)" ] || exit 1 ;;
  "tasks info") exit 1 ;;
  "exec "*) shift 3; exec "$@" ;;
esac
exit 0
SH
chmod +x "$lb/.local/bin/mise"
git init -q --bare -b main "$lb/origin.git"
git -C "$lb" -c init.defaultBranch=main clone -q origin.git seed 2>/dev/null
git -C "$lb/seed" -c user.name=t -c user.email=t@t commit -q --allow-empty -m first
git -C "$lb/seed" push -q origin main
rm -rf "$lb/seed"
# The test itself may run inside T3, as an agent does, so box.sh reads a cgroup outside it: a login shell's.
echo "0::/user.slice/user-1000.slice/session-1.scope" > "$lb/cgroup"
# The processes box.sh looks at before it removes a tool's install are those of $lb/proc, and herdr's config comes from
# $lb/platform-herdr.toml.
mkdir -p "$lb/proc"
printf 'onboarding = false\n' > "$lb/platform-herdr.toml"
on_lb() { env -i HOME="$lb" USER=tester PATH="$lb/stub:/usr/bin:/bin:$(dirname "$(command -v node)")" XDG_RUNTIME_DIR="$lb/run" KITCHEN_SELF_CGROUP="$lb/cgroup" KITCHEN_PROC="$lb/proc" KITCHEN_HERDR_CONFIG="$lb/platform-herdr.toml" "$@"; }
# shellcheck disable=SC2329 # check calls it
launch() { # launch <proxy-url>: what the Kitchen sends at a Launch of moyn-dev/foo#12, as one stream
  printf 'PROXY_API_KEY=%s\nGH_TOKEN=ghs_LAUNCH\nGH_GIT_NAME=%q\nGH_GIT_EMAIL=7+tester@users.noreply.github.com\n' "${LAUNCH_KEY:-pk}" 'Test Er' |
    on_lb bash "$lb/.kitchen-setup/box/box.sh" secrets &&
    on_lb bash "$lb/.kitchen-setup/box/box.sh" moyn-dev/foo issues 12 "$1" 3773 2>&1
  echo "rc=$?"
}
# The agents' plugin commands, played by scripts that keep the state a real one keeps in the home: Claude Code's
# installed_plugins.json and known_marketplaces.json, Codex's config.toml and plugins/cache. The newest release of each
# plugin is in $HOME/upstream/<plugin>; a marketplace added with a tag has that version, else the newest. With
# $HOME/plugins-down every command fails, as without GitHub. Each notes its call in calls.
mkdir -p "$lb/upstream/moyn-dev"
# The repository the Launches clone: https://github.com/moyn-dev/foo is $lb/origin.git.
ln -s "$lb/origin.git" "$lb/upstream/moyn-dev/foo.git"
# shellcheck disable=SC2016 # the scripts expand them
fake_lib='
latest() { cat "$HOME/upstream/$1"; }
plug_of() { case $1 in pstack-claude) echo pstack ;; ponytail) echo ponytail ;; *) echo mattpocock-skills ;; esac; }
mkt_of() { case $1 in michael-denyer/pstack-claude) echo pstack-claude ;; DietrichGebert/ponytail) echo ponytail ;; *) echo mattpocock ;; esac; }
down() { [ ! -e "$HOME/plugins-down" ] || { echo "$0: could not reach github.com" >&2; exit 1; }; }
'
{
  echo '#!/usr/bin/env bash'
  echo "$fake_lib"
  cat <<'SH'
echo "claude $*" >> "$HOME/calls"
down
d=$HOME/.claude/plugins
mkdir -p "$d"
k=$d/known_marketplaces.json i=$d/installed_plugins.json
[ -e "$k" ] || echo '{}' > "$k"
[ -e "$i" ] || echo '{"version":2,"plugins":{}}' > "$i"
edit() { local f=$1; shift; jq "$@" "$f" > "$f.new" && mv "$f.new" "$f"; }
if [ "$2" = marketplace ]; then
  case $3 in
    add)
      repo=${4%%#*} ref=''
      [[ $4 != *'#'* ]] || ref=${4#*#}
      m=$(mkt_of "$repo")
      v=${ref#v}
      [ -n "$ref" ] || v=$(latest "$(plug_of "$m")")
      edit "$k" --arg m "$m" --arg r "$repo" --arg ref "$ref" --arg v "$v" \
        '.[$m] = ({source: {repo: $r}, version: $v} | if $ref != "" then .source.ref = $ref else . end)' ;;
    remove)
      edit "$k" --arg m "$4" 'del(.[$m])'
      edit "$i" --arg m "$4" '.plugins |= with_entries(select(.key | endswith("@" + $m) | not))' ;;
    update)
      [ -n "$(jq -r --arg m "$4" '.[$m].source.ref // ""' "$k")" ] ||
        edit "$k" --arg m "$4" --arg v "$(latest "$(plug_of "$4")")" '.[$m].version = $v' ;;
  esac
else
  case $2 in
    install | update)
      v=$(jq -r --arg m "${3#*@}" '.[$m].version' "$k")
      edit "$i" --arg id "$3" --arg v "$v" '.plugins[$id] = [{version: $v}]' ;;
    uninstall)
      edit "$i" --arg id "$3" 'del(.plugins[$id])' ;;
  esac
fi
SH
} > "$lb/stub/claude"
{
  echo '#!/usr/bin/env bash'
  echo "$fake_lib"
  cat <<'SH'
echo "codex $*" >> "$HOME/calls"
if [ "$*" = "mcp get kitchen --json" ]; then
  jq -n --arg bridge "$HOME/.kitchen-setup/kitchen-mcp/bridge.py" '{transport:{command:"python3",args:[$bridge]}}'
  exit 0
fi
[ "$*" != "mcp remove kitchen" ] || exit 0
down
c=$HOME/.codex cfg=$HOME/.codex/config.toml
mkdir -p "$c/.fake"
touch "$cfg"
if [ "$2 $3" = "marketplace add" ] && [ -d "$4" ]; then
  # A local marketplace: its .agents/plugins/marketplace.json names it, and the plugin is the directory as it is.
  m=$(jq -r .name "$4/.agents/plugins/marketplace.json")
  cat "$4/VERSION" > "$c/.fake/$m"
  echo "$4" > "$c/.fake/$m.ref"
  printf '\n[marketplaces.%s]\nsource_type = "local"\nsource = "%s"\n' "$m" "$4" >> "$cfg"
elif [ "$2" = marketplace ]; then
  case $3 in
    add)
      repo=$4 ref=''
      [ "${5:-}" != --ref ] || ref=$6
      m=$(mkt_of "$repo")
      v=${ref#v}
      [ -n "$ref" ] || v=$(latest "$(plug_of "$m")")
      echo "$v" > "$c/.fake/$m"
      [ -z "$ref" ] || echo "$ref" > "$c/.fake/$m.ref"
      { printf '\n[marketplaces.%s]\nsource_type = "git"\nsource = "https://github.com/%s.git"\n' "$m" "$repo"
        [ -z "$ref" ] || printf 'ref = "%s"\n' "$ref"; } >> "$cfg" ;;
    remove)
      awk -v s="[marketplaces.$4]" '$0 == s { skip = 1; next } /^\[/ { skip = 0 } !skip' "$cfg" > "$cfg.new"
      mv "$cfg.new" "$cfg"
      rm -rf "$c/.fake/$4" "$c/.fake/$4.ref" "$c/plugins/cache/$4" ;;
    upgrade)
      [ -e "$c/.fake/$4.ref" ] || latest "$(plug_of "$4")" > "$c/.fake/$4" ;;
  esac
elif [ "$2" = remove ]; then
  awk -v s="[plugins.\"$3\"]" '$0 == s { skip = 1; next } /^\[/ { skip = 0 } !skip' "$cfg" > "$cfg.new"
  mv "$cfg.new" "$cfg"
  rm -rf "$c/plugins/cache/${3#*@}/${3%@*}"
elif [ "$2" = add ]; then
  m=${3#*@} p=${3%@*}
  mkdir -p "$c/plugins/cache/$m/$p/$(cat "$c/.fake/$m")"
  grep -qF "[plugins.\"$3\"]" "$cfg" || printf '\n[plugins."%s"]\nenabled = true\n' "$3" >> "$cfg"
fi
SH
} > "$lb/stub/codex"
{
  echo '#!/usr/bin/env bash'
  echo "$fake_lib"
  cat <<'SH'
echo "agy $*" >> "$HOME/calls"
[ "$1 $2" = "plugin uninstall" ] && { down; rm -rf "$HOME/.gemini/config/plugins/$3"; exit 0; }
[ "$1 $2" = "plugin install" ] || { echo "agy ran: $*"; exit 0; }
down
echo "agy installed $(basename "$3") $(cat "$3/VERSION")" >> "$HOME/calls"
mkdir -p "$HOME/.gemini/config/plugins"
rm -rf "$HOME/.gemini/config/plugins/$(basename "$3")"
cp -R "$3" "$HOME/.gemini/config/plugins/$(basename "$3")"
SH
} > "$lb/stub/agy"
{
  echo '#!/usr/bin/env bash'
  echo "$fake_lib"
  cat <<'SH'
echo "npx $*" >> "$HOME/calls"
down
v=${2#*@}
[ "$v" != latest ] || v=$(latest pstack)
echo "agy installed pstack $v" >> "$HOME/calls"
mkdir -p "$HOME/.gemini/config/plugins/pstack/skills/poteto-mode"
echo "$v" > "$HOME/.gemini/config/plugins/pstack/skills/poteto-mode/SKILL.md"
SH
} > "$lb/stub/npx"
chmod +x "$lb/stub/claude" "$lb/stub/codex" "$lb/stub/agy" "$lb/stub/npx"
# The plugins' repositories on GitHub: local ones, which git reaches in place of github.com.
git config -f "$lb/.gitconfig" "url.file://$lb/upstream/.insteadOf" https://github.com/
# release <owner/repo> <plugin> <version>: a new release, tagged v<version>.
release() {
  local r=$lb/upstream/$1.git
  [ -d "$r" ] || git init -q -b main "$r"
  echo "$3" > "$r/VERSION"
  echo "$3" > "$lb/upstream/$2"
  git -C "$r" add VERSION
  git -C "$r" -c user.name=t -c user.email=t@t commit -q -m "$3"
  git -C "$r" tag "v$3"
}
release michael-denyer/pstack-claude pstack 0.9.188
mp=$lb/upstream/mattpocock/skills.git
git init -q -b main "$mp"
mkdir -p "$mp/.claude-plugin" "$mp/skills/engineering/tdd" "$mp/skills/engineering/triage" "$mp/skills/productivity/grilling"
printf '{"name": "mattpocock-skills", "skills": ["./skills/engineering/tdd", "./skills/productivity/grilling"]}\n' > "$mp/.claude-plugin/plugin.json"
for s in engineering/tdd engineering/triage productivity/grilling; do echo "name: ${s#*/}" > "$mp/skills/$s/SKILL.md"; done
git -C "$mp" add -A
release mattpocock/skills mattpocock-skills 1.3.2
# ponytail, as v5.4.0 has it: Codex's marketplace entry points at the url of its main branch, which is ahead of the tag.
pt=$lb/upstream/DietrichGebert/ponytail.git
git init -q -b main "$pt"
mkdir -p "$pt/.agents/plugins" "$pt/skills/ponytail" "$pt/skills/ponytail-review"
printf '{"name": "ponytail", "plugins": [{"name": "ponytail", "source": {"source": "url", "url": "https://github.com/DietrichGebert/ponytail.git", "ref": "main"}}]}\n' > "$pt/.agents/plugins/marketplace.json"
printf '{"name": "ponytail", "skills": "./skills/"}\n' > "$pt/plugin.json"
for s in ponytail ponytail-review; do echo "name: $s" > "$pt/skills/$s/SKILL.md"; done
git -C "$pt" add -A
release DietrichGebert/ponytail ponytail 5.4.0
echo main > "$pt/VERSION"
git -C "$pt" -c user.name=t -c user.email=t@t commit -q -am "main, after the tag"
# tstack: no release, a branch whose skills/ box.sh copies. The Box's plugins.toml pins its first commit.
ts=$lb/upstream/t3dotgg/tstack.git
git init -q -b main "$ts"
# skill <name> <text>: skills/<name>/SKILL.md of tstack, with the text after its front matter
skill() { mkdir -p "$ts/skills/$1"; printf -- '---\nname: %s\n---\n%s\n' "$1" "$2" > "$ts/skills/$1/SKILL.md"; }
# tstack_commit: commits tstack's tree on main and prints the commit
tstack_commit() { git -C "$ts" add -A && git -C "$ts" -c user.name=t -c user.email=t@t commit -q -m tstack && git -C "$ts" rev-parse HEAD; }
skill full-send one
skill babysit-pr one
mkdir -p "$ts/skills/babysit-pr/scripts"
printf '#!/bin/sh\necho waiting\n' > "$ts/skills/babysit-pr/scripts/pr-wait"
chmod +x "$ts/skills/babysit-pr/scripts/pr-wait"
skill gone one
echo "not a skill" > "$ts/README.md"
ts1=$(tstack_commit)
sed "s/^commit = .*/commit = \"$ts1\"/" images/box/plugins.toml > "$lb/.kitchen-setup/box/plugins.toml"
# An earlier Launch gave this Box the context meter: its hooks beside the user's own, its window, its state.
old=$lb/.kitchen-setup/box/bin/context-meter
mkdir -p "$lb/.claude" "$lb/.codex" "$lb/.gemini/config" "$lb/.kitchen-setup/meter"
jq -n --arg c "$old claude" '{theme: "dark", autoCompactWindow: 300000, hooks: {
  PostToolUse: [{matcher: "Bash", hooks: [{type: "command", command: "my-hook.sh"}]}, {hooks: [{type: "command", command: $c}]}],
  UserPromptSubmit: [{hooks: [{type: "command", command: $c}]}],
  Stop: [{hooks: [{type: "command", command: "my-stop.sh"}]}]}}' > "$lb/.claude/settings.json"
echo 300000 > "$lb/.kitchen-setup/claude-compact-window"
jq -n --arg c "$old codex" '{hooks: {
  PostToolUse: [{hooks: [{type: "command", command: $c}]}, {matcher: "Bash", hooks: [{type: "command", command: "my-codex-hook.sh"}]}],
  UserPromptSubmit: [{hooks: [{type: "command", command: $c}]}]}}' > "$lb/.codex/hooks.json"
jq -n --arg c "$old agy" '{"kitchen-context-meter": {PreInvocation: [{type: "command", command: $c}]},
  "my-hook": {PostToolUse: [{matcher: "*", hooks: [{type: "command", command: "my-agy-hook.sh"}]}]}}' > "$lb/.gemini/config/hooks.json"
first=$(launch https://proxy.test)
steps=$(grep -E '^-- [a-z0-9.-]+: ' <<<"$first" | cut -d: -f1 | xargs)
check "a Launch runs its steps in order" "-- packages -- kvm -- docker -- dhcp -- sshd -- tools -- check -- github -- repo -- kitchen-setup.toml -- plugins -- setup -- proxy -- shells -- skill -- instructions -- compaction -- herdr -- t3 -- browser -- ports -- project -- thread" echo "$steps"
check "every step has a closing line" "23 23" echo "$(grep -c '^-- ' <<<"$first") $(grep -cE '^   (done|already|skipped|failed) [0-9]+s$' <<<"$first")"
check "a Launch ends with the thread's path" "$(printf 'Thread path: /threads/th-1\n   done ')" echo "$first"
exact "a Launch exits 0" "rc=0" tail -1 <<<"$first"
check "the thread asks the agent to read the issue" "t3 thread start . please read issue 12 --title #12 --provider claudeAgent --model claude-opus-5-5" cat "$lb/calls"
check "the clone is on the issue's branch" "issues/12" git -C "$lb/foo" rev-parse --abbrev-ref HEAD
check "commits carry the launcher's GitHub name, which the Launch names" "Test Er" git config -f "$lb/.gitconfig" user.name
check "commits carry the launcher's GitHub address" "7+tester@users.noreply.github.com" git config -f "$lb/.gitconfig" user.email
check "git asks box/bin/git-credential-kitchen for the token" "!'$lb/.kitchen-setup/box/bin/git-credential-kitchen'" git config -f "$lb/.gitconfig" --get-all credential.https://github.com.helper
exact "and sends it the repository's path, for a grant" "true" git config -f "$lb/.gitconfig" credential.https://github.com.useHttpPath
check "the proxy goes to Claude Code" "ANTHROPIC_BASE_URL=https://proxy.test" cat "$lb/.kitchen-setup/agent.env"
check "the proxy goes to Codex" 'base_url = "https://proxy.test/v1"' cat "$lb/.codex/config.toml"
check "T3 runs as a user unit named for the Kitchen" "ExecStart=/bin/bash $lb/.kitchen-setup/box/box.sh serve 3773 $lb/foo" cat "$lb/.config/systemd/user/kitchen-t3.service"
check "the unit is enabled and starts at boot" "systemctl --user -q enable kitchen-t3.service" cat "$lb/calls"
check "a keeper upholds the unit, so T3 comes back after a systemctl stop (#488)" "$(printf '%s\n' "# Written by box/box.sh." "[Unit]" \
  "Description=Keeps T3 running: systemd starts kitchen-t3.service again whenever it stops" "Upholds=kitchen-t3.service" "" \
  "[Install]" "WantedBy=default.target")" cat "$lb/.config/systemd/user/kitchen-t3-keep.target"
check "T3's output is appended to t3.log, so a restart keeps what T3 printed before it" "StandardOutput=append:$lb/.kitchen-setup/t3.log" cat "$lb/.config/systemd/user/kitchen-t3.service"
# The unit's start command, as systemd hands it to the shell: \$\$ is \$ and %% is %.
t3_starts() { bash -c "$(sed -n 's/^ExecStartPre=//p' "$lb/.config/systemd/user/kitchen-t3.service" | sed 's/\$\$/$/g; s/%%/%/g')"; }
truncate -s 11M "$lb/.kitchen-setup/t3.log"
t3_starts
exact "a start moves a t3.log over 10 MiB to t3.log.1" "11534336" stat -c %s "$lb/.kitchen-setup/t3.log.1"
check "and begins the new t3.log with a dated line" "-- T3 starts $(date -u +%Y-)" cat "$lb/.kitchen-setup/t3.log"
t3_starts
exact "a start under 10 MiB appends its line to t3.log and leaves t3.log.1" "211534336" sh -c "echo \$(grep -c '^-- T3 starts ' '$lb/.kitchen-setup/t3.log') \$(stat -c %s '$lb/.kitchen-setup/t3.log.1')"
check "the keeper is enabled and starts at boot" "systemctl --user -q enable kitchen-t3-keep.target" cat "$lb/calls"
exact "a T3 that answers outside its unit gets no keeper, which would start the unit on T3's port" "0" grep -c "start kitchen-t3-keep.target" "$lb/calls"
check "the login user joins the group docker" "sudo usermod -aG docker tester" cat "$lb/calls"
# On a Kitchen Box the host file may already have the setting, so box.sh need not write a drop-in.
daemon=$lb/root/etc/docker/daemon.json
[ -f "$daemon" ] || daemon=/etc/docker/daemon.json
exact "Docker leaves the FORWARD policy alone, for the Box's other routed networks" "true" jq -r '."ip-forward-no-drop"' "$daemon"
for f in .claude/CLAUDE.md .codex/AGENTS.md; do
  check "$f holds the Box's instructions for every session" "$(printf '<!-- kitchen-box: begin, written by box/box.sh -->\n# Kitchen Box\n')" cat "$lb/$f"
  # shellcheck disable=SC2016 # the text is searched for as written
  check "$f tells the agent to take each app's origin from sc-port url" 'sc-port url "$port"' cat "$lb/$f"
  check "$f tells the agent never to stop T3, which ends its own session (#488)" "Never stop, restart or kill \`kitchen-t3.service\`,
\`kitchen-t3-keep.target\` or the \`t3\` process" cat "$lb/$f"
  check "$f tells the agent to look for a secret before it asks for one" "Look there before you ask for one" cat "$lb/$f"
  check "$f has one place for every secret, on the Box" "goes in \`~/.sc-secrets\`, and
stays on this Box" cat "$lb/$f"
  check "$f tells a test of a Box script to leave the Box's systemd alone" "Leaving the variable out is not enough" cat "$lb/$f"
done
printf 'my own line\n%s\n' "$(cat "$lb/.claude/CLAUDE.md")" > "$lb/.claude/CLAUDE.md"
# Compaction in the thread (images/box/README.md), on that Box.
cs=$lb/.claude/settings.json xh=$lb/.codex/hooks.json ah=$lb/.gemini/config/hooks.json
exact "Claude Code's compaction asks box/bin/compact-handoff what the summary holds" "$lb/.kitchen-setup/box/bin/compact-handoff" jq -r '.hooks.PreCompact[].hooks[].command' "$cs"
check "which asks for a handoff that goes on in the same thread" "the work goes on in this same thread" "$lb/.kitchen-setup/box/bin/compact-handoff"
exact "Claude Code compacts at 400k, where an earlier Launch had set 300k" "400000" jq .autoCompactWindow "$cs"
exact "no agent's hooks name the context meter any more" "0" sh -c "cat '$cs' '$xh' '$ah' | grep -c context-meter"
check "the user's own Claude Code hooks and settings stay" "my-hook.sh my-stop.sh dark" jq -r '[.hooks.PostToolUse[].hooks[].command, .hooks.Stop[0].hooks[0].command, .theme] | join(" ")' "$cs"
exact "the user's Codex hook keeps its place, by which Codex trusts it" "my-codex-hook.sh" jq -r '.hooks.PostToolUse[1].hooks[0].command' "$xh"
exact "and agy's stays, beside herdr's" "herdrmy-hook" jq -r 'keys | join(" ")' "$ah"
exact "the meter's state is gone" "" sh -c "ls -d '$lb/.kitchen-setup/meter' 2>/dev/null"
check "a Launch opens T3's port and 8000 to 8999 with sc-port" "sc-port open 3773 8000 8001 " cat "$lb/calls"
exact "in one call that names 1001 ports" "1003" sh -c "grep -m1 '^sc-port open' '$lb/calls' | wc -w"
check "the last port it opens is 8999" "8998 8999" grep -m1 "^sc-port open" "$lb/calls"
exact "a Launch writes no router" "0" sh -c "ls '$lb/.config/systemd/user/' '$lb/.kitchen-setup/' | grep -c router"
# shellcheck disable=SC2016 # the line as ~/.bashrc holds it
check "the shells source the Box's environment" '. "$HOME/.kitchen-setup/shell.sh"' head -1 "$lb/.bashrc"
# Each invocation runs from the clone as an agent would, without restarting T3.
# shellcheck disable=SC2016,SC2329 # the inner bash expands them; check calls it
jot_from_clone() { on_lb bash -c '. "$HOME/.kitchen-setup/shell.sh"; cd "$HOME/foo"; jot "$@"' bash "$@"; }
jot_secrets() { printf '%s\n' GH_TOKEN=ghs_LAUNCH "$@" | on_lb bash "$lb/.kitchen-setup/box/box.sh" secrets; }
exact "writing the launcher token prints nothing" "" jot_secrets "KITCHEN_JOT_TOKEN='first+token='"
exact "only the Box user can read the jot token" "600" stat -c %a "$lb/.kitchen-setup/jot-token"
exact "the launcher token stays out of the shell environment" "0" grep -c first+token "$lb/.kitchen-setup/env"
check "jot gets the launcher's token and server from the clone" "jot ls --mine with first+token= at https://jot.moyn.dev, keyring disabled 1" jot_from_clone ls --mine
check "the named Kitchen server gets the launcher token" "with first+token=" jot_from_clone --server https://jot.moyn.dev ls --mine
check "an explicit other server never gets the launcher token" "with none" jot_from_clone ls --server=https://other.test
check "a second server flag cannot redirect the launcher token" "with none" jot_from_clone --server=https://jot.moyn.dev ls --server https://other.test
jot_secrets KITCHEN_JOT_TOKEN=second
check "jot uses the new token without restarting T3" "jot push example with second at https://jot.moyn.dev" jot_from_clone push example
jot_secrets
check "a Launch without a token clears the previous one" "with none" jot_from_clone ls --mine
jot_secrets JOT_TOKEN=repository JOT_SERVER=https://repo.test
check "an unconfigured Box keeps the repository's jot settings" "with repository at https://repo.test" jot_from_clone ls --mine
dropin=$lb/root/etc/ssh/sshd_config.d/10-kitchen-box.conf
sshd_step="-- sshd: no penalty for connections that never authenticate, which sc connect's ssh-keyscan makes"
if [ -n "$real_sshd" ]; then
  # What this sshd shows by default, with only noauth set to nothing.
  penalties=$("$real_sshd" -T -f /dev/null -h "$lb/hostkey" | grep -i '^persourcepenalties ' | sed -E 's/noauth:1(\.0+)?( |$)/noauth:0\1\2/')
  exact "sshd's drop-in sets the noauth penalty to nothing, and no other" "PerSourcePenaltiesnoauth:0" cat "$dropin"
  check "sshd is reloaded, not restarted, so the Launch's own connection stays" "sudo systemctl try-reload-or-restart ssh" cat "$lb/calls"
  check "the check shows the penalties in effect, as $real_sshd reads the drop-in: noauth none, the others as they were" "$(printf -- '-- check: %s\ngh 2.106.0\n%s\n' "$(grep -o 'git curl jq .* sc-adm op herdr$' <<<"$first")" "$penalties")" echo "$first"
  check "this computer's sshd takes the drop-in" "rc=0" sh -c "'$real_sshd' -t -f '$lb/sshd_config' -h '$lb/hostkey'; echo rc=\$?"
else
  skip "sshd's drop-in, checked by an sshd" "no OpenSSH 9.8 or later on this computer"
fi
# Antigravity in T3, with a proxy and agy on the Box.
t3=$lb/.t3/userdata/settings.json
exact "T3 gets an Antigravity instance, enabled, signed in with the proxy's key: T3 hands agy no GEMINI_API_KEY of its environment" '{"driver":"antigravity","enabled":true,"config":{"authMethod":"gemini-api-key","apiKey":"pk"}}' jq -c .providerInstances.antigravity "$t3"
exact "T3's settings hold the key, so only the login user reads them" "600" stat -c %a "$t3"
exact "T3 takes the links of a Workstation (#612)" "true" jq .linkedEnvironmentsEnabled "$t3"
# T3 moves the key into its secret store and leaves a mask in the file.
mask='••••••'
t3_masks() { jq --arg m "$mask" '.providerInstances.antigravity.config.apiKey = $m' "$t3" > "$t3.new" && mv "$t3.new" "$t3"; }
t3_masks
jq '. + {"theme": "dark"} | .providerInstances.mine = {"driver": "codex"}' "$t3" > "$t3.new" && mv "$t3.new" "$t3"
# The sandcastle skill, where sc skill install puts it, with sc's marker.
for d in .claude .codex; do
  check "the sandcastle skill is in $d/skills" "name: sandcastle" head -3 "$lb/$d/skills/sandcastle/SKILL.md"
  exact "and the same as images/box/skills/sandcastle" "" diff -r -x .sc-skill-version images/box/skills/sandcastle "$lb/$d/skills/sandcastle"
  if [ -n "${SC_SKILL_VERSION:-}" ]; then
    check "its marker has the version sc computes for the skill" "version=$SC_SKILL_VERSION" cat "$lb/$d/skills/sandcastle/.sc-skill-version"
  else
    check "it has sc's marker" "version=" cat "$lb/$d/skills/sandcastle/.sc-skill-version"
  fi
done
# The Box skills, whole, for Claude Code, Codex and agy.
box_skills='github-access deliver-issue slice-handoff quiet-wait'
for d in .claude .codex .gemini/config; do
  for bs in $box_skills; do
    exact "the $bs skill is in $d/skills, as images/box/skills/$bs" "" diff -r "images/box/skills/$bs" "$lb/$d/skills/$bs"
  done
done
again=$(launch https://proxy.test)
if [ -n "$real_sshd" ]; then
  check "a second Launch leaves sshd's drop-in alone" "$(printf -- '%s\n   already' "$sshd_step")" echo "$again"
  exact "a second Launch does not reload sshd" "1" grep -c "try-reload-or-restart ssh" "$lb/calls"
fi
check "a second Launch keeps the thread it started" "thread #12 exists" echo "$again"
check "a second Launch leaves the instructions and the user's own line alone" "$(printf -- '-- instructions: box/session.md for every Claude Code and Codex session\n   already')" echo "$again"
check "the user's own line stays first" "my own line" head -1 "$lb/.claude/CLAUDE.md"
compaction='-- compaction: Claude Code compacts in the thread, at 400k tokens and as a handoff'
check "a second Launch leaves the compaction alone" "$(printf -- '%s\n   already' "$compaction")" echo "$again"
exact "its hook is there once" "1" jq '.hooks.PreCompact | length' "$cs"
jq '.autoCompactWindow = 500000' "$cs" > "$cs.new" && mv "$cs.new" "$cs"
check "an auto-compact window the user set stays, and the step says so" "Claude Code's autoCompactWindow in $cs is the user's own, 500000, and stays" on_lb bash "$lb/.kitchen-setup/box/box.sh" compaction
exact "as it was" "500000" jq .autoCompactWindow "$cs"
jq 'del(.autoCompactWindow)' "$cs" > "$cs.new" && mv "$cs.new" "$cs"
check "box.sh compaction runs the step alone, and puts the window back once the user's is gone" "$(printf -- '%s\n   done' "$compaction")" on_lb bash "$lb/.kitchen-setup/box/box.sh" compaction
exact "at 400k" "400000" jq .autoCompactWindow "$cs"
cp "$cs" "$cs.good" && echo 'not json' > "$cs"
check "a settings file that is not JSON is named" "!! $cs is not a JSON object" on_lb bash "$lb/.kitchen-setup/box/box.sh" compaction
check "and stays" "not json" cat "$cs"
mv "$cs.good" "$cs"
for f in .claude/CLAUDE.md .codex/AGENTS.md; do
  check "$f tells the agent to start no thread on its own" "Never start a new one on your own" cat "$lb/$f"
done
exact "the Launch's section is there once" "1" grep -c "kitchen-box: begin" "$lb/.claude/CLAUDE.md"
check "a second Launch prints the thread's path again" "Thread path: /threads/th-1" echo "$again"
check "a second Launch changes nothing in the proxy" "$(printf -- '-- proxy: https://proxy.test for Claude Code, Codex and agy\n   already')" echo "$again"
check "T3 keeps its other settings" "dark" jq -r .theme "$t3"
check "and the person's own provider instances" "codex" jq -r .providerInstances.mine.driver "$t3"
exact "and still takes the links of a Workstation" "true" jq .linkedEnvironmentsEnabled "$t3"
check "a second Launch leaves T3's mask, the key T3 holds is the Launch's" "$mask" jq -r .providerInstances.antigravity.config.apiKey "$t3"
rotated=$(LAUNCH_KEY=pk2 launch https://proxy.test)
check "a Launch with a new proxy key changes the proxy step" "$(printf -- '-- proxy: https://proxy.test for Claude Code, Codex and agy\n   done')" echo "$rotated"
check "and hands T3 the new key" "pk2" jq -r .providerInstances.antigravity.config.apiKey "$t3"
t3_masks
rotated=$(LAUNCH_KEY=pk2 launch https://proxy.test)
check "a Launch with that key again finds T3 as it left it" "$(printf -- '-- proxy: https://proxy.test for Claude Code, Codex and agy\n   already')" echo "$rotated"
check "a second Launch leaves the skills alone" "$(printf -- '-- skill: publish-port and sandcastle for Claude Code, sandcastle for Codex, github-access, deliver-issue, slice-handoff and quiet-wait for Claude Code, Codex and agy\n   already')" echo "$again"
exact "a second Launch starts no second thread" "1" grep -c "thread start" "$lb/calls"
check "a second Launch finds the Box's ports open" "$(printf -- "-- ports: T3's port 3773 and 8000 to 8999 open behind the Box's HTTPS names\n   already")" echo "$again"
exact "a second Launch opens no port" "1" grep -c "^sc-port open" "$lb/calls"
# The step plugins (images/box/README.md, "The agent plugins"). The first Launch finds no plugin: it installs the
# newest release in each agent, and the fakes above keep what a real one keeps.
# shellcheck disable=SC2329 # check calls it
plugins_of() { sed -n '/^-- plugins: /,/^   [a-z]* [0-9]*s$/p' <<<"$1"; }
# Every pack in every agent: the twelve combinations of images/box/README.md, "The agent plugins".
for h in claude codex agy; do
  check "a first Launch installs pstack in $h" "$h: pstack none → 0.9.188" plugins_of "$first"
  check "and mattpocock-skills" "$h: mattpocock-skills none → 1.3.2" plugins_of "$first"
  check "and ponytail" "$h: ponytail none → 5.4.0" plugins_of "$first"
  check "and copies tstack at the head of main" "$h: tstack none → ${ts1:0:7}" plugins_of "$first"
done
check "the step ends done" "   done " plugins_of "$first"
check "mattpocock comes from its own marketplace" "claude plugin install mattpocock-skills@mattpocock" cat "$lb/calls"
exact "and never from claude-plugins-official" "0" grep -c "claude-plugins-official" "$lb/calls"
check "agy gets pstack from npx at the release it records" "npx -y open-pstack@0.9.188 --only agy" cat "$lb/calls"
exact "never at @latest" "0" grep -c "open-pstack@latest" "$lb/calls"
check "agy gets mattpocock-skills from a clone of its release tag" "agy installed mattpocock-skills 1.3.2" cat "$lb/calls"
exact "Codex's plugin list is never called" "0" grep -c "plugin list" "$lb/calls"
check "pstack's roles run on the session's model, in Claude Code" "bug-fix: inherit-parent" cat "$lb/.claude/pstack-models.md"
check "in Codex" "arena runners: inherit-parent, inherit-parent" cat "$lb/.codex/pstack-models.md"
check "and in agy" "session hook: on" cat "$lb/.gemini/config/pstack-models.md"
exact "no pstack role names a model the proxy lacks" "0" grep -ciE "opus|fable|sonnet|haiku" "$lb/.claude/pstack-models.md"
for d in .claude .codex .gemini/config; do
  check "a first Launch copies tstack's full-send into $d/skills" "name: full-send" cat "$lb/$d/skills/full-send/SKILL.md"
  check "with the Box's marker, which names the set and the commit" "$(printf 'set=tstack\ncommit=%s\nversion=' "$ts1")" cat "$lb/$d/skills/full-send/.kitchen-skill"
  exact "and a skill's script stays executable" "waiting" "$lb/$d/skills/babysit-pr/scripts/pr-wait"
  exact "what is beside skills/ is not copied" "0" sh -c "ls '$lb/$d/skills' | grep -ci readme"
done
check "the proxy's provider comes first in Codex's config, which keeps its marketplaces" 'model_provider = "proxy"' head -1 "$lb/.codex/config.toml"
check "Codex's marketplaces stay" "[marketplaces.pstack-claude]" cat "$lb/.codex/config.toml"
check "and its enabled plugins" '[plugins."mattpocock-skills@mattpocock"]' cat "$lb/.codex/config.toml"
check "agy is told to use the proxy's key" "GEMINI_API_KEY=pk" cat "$lb/.kitchen-setup/agent.env"
check "and its base URL" "GOOGLE_GEMINI_BASE_URL=https://proxy.test" cat "$lb/.kitchen-setup/agent.env"
exact "agy's provider is the Gemini API, which the proxy serves" "gemini" jq -r .modelProvider "$lb/.gemini/antigravity-cli/settings.json"
# T3 gives agy a GEMINI_HOME of its own that links skills.json, never plugins/: the plugins' skills reach it this way.
pl=$lb/.gemini/config/plugins
exact "agy-skills.json names each agy plugin's skill directories, as its plugin.json lists them" \
  "{\"entries\":[{\"path\":\"$pl/mattpocock-skills/skills/engineering\",\"include_only\":[\"tdd\"]},{\"path\":\"$pl/mattpocock-skills/skills/productivity\",\"include_only\":[\"grilling\"]},{\"path\":\"$pl/ponytail/skills\"},{\"path\":\"$pl/pstack/skills\"}]}" \
  jq -c . "$lb/.kitchen-setup/agy-skills.json"
exact "agy's skills.json inherits it" "{\"inherits\":[{\"path\":\"$lb/.kitchen-setup/agy-skills.json\"}]}" jq -c . "$lb/.gemini/config/skills.json"
check "which the step says" "agy: $lb/.gemini/config/skills.json inherits $lb/.kitchen-setup/agy-skills.json" plugins_of "$first"
# ponytail is installed, but not always on, and without its ledger (images/box/README.md, "ponytail").
exact "ponytail's config is written with always-on off" '{"defaultMode":"off"}' jq -c . "$lb/.config/ponytail/config.json"
check "which the step says" "ponytail: $lb/.config/ponytail/config.json written, always-on off" plugins_of "$first"
exact "Claude Code's ledger for ponytail is off" "false" jq '.pluginConfigs["ponytail@ponytail"].options.ledger' "$lb/.claude/settings.json"
exact "and the user's settings stay beside it" "dark" jq -r .theme "$lb/.claude/settings.json"
# shellcheck disable=SC2329 # exact calls it
first_of() { grep -m1 -oE "$2" <<<"$1"; }
exact "ponytail's defaults come before its install" "ponytail:" first_of "$(plugins_of "$first")" '^(ponytail:|claude: ponytail)'
# Codex: the tag's marketplace entry points at ponytail's main, so Codex gets the clone of the tag as a local marketplace.
mpd=$lb/.kitchen-setup/marketplaces/ponytail-v5.4.0
check "Codex adds ponytail's tag as a local marketplace" "codex plugin marketplace add $mpd" cat "$lb/calls"
exact "whose entry is the clone itself" '{"source":"local","path":"./"}' jq -c '.plugins[0].source' "$mpd/.agents/plugins/marketplace.json"
exact "which is the tag, not main" "5.4.0" cat "$mpd/VERSION"
exact "and Codex has the tag's version" "5.4.0" ls "$lb/.codex/plugins/cache/ponytail/ponytail"
check "a plugin whose entry is local keeps the git marketplace at the tag" "codex plugin marketplace add mattpocock/skills --ref v1.3.2" cat "$lb/calls"
exact "and gets no local one" "ponytail-v5.4.0" ls "$lb/.kitchen-setup/marketplaces"

# The agy wrapper: the proxy's default model when the caller names none.
# shellcheck disable=SC2329 # check calls it
agy_wrapped() { on_lb env PATH="$lb/.kitchen-setup/box/bin:$lb/stub:/usr/bin:/bin" "$@"; }
check "agy gets the proxy's default model when none is given" "agy ran: --model gemini-api://gemini-4-neon-xhigh -p Reply with OK" agy_wrapped env GOOGLE_GEMINI_BASE_URL=https://proxy.test agy -p "Reply with OK"
check "a model of the caller stays" "agy ran: --model gemini-api://gemini-3-flash -p x" agy_wrapped env GOOGLE_GEMINI_BASE_URL=https://proxy.test agy --model gemini-api://gemini-3-flash -p x
check "also written with an equals sign" "agy ran: --model=gemini-api://gemini-3-flash -p x" agy_wrapped env GOOGLE_GEMINI_BASE_URL=https://proxy.test agy --model=gemini-api://gemini-3-flash -p x
check "without a proxy agy is left as it is" "agy ran: -p x" agy_wrapped agy -p x
check "a command that runs no model gets no model" "agy ran: plugin list" agy_wrapped env GOOGLE_GEMINI_BASE_URL=https://proxy.test agy plugin list
check "the wrapper says when there is no agy behind it" "no agy on PATH after box/bin" on_lb env PATH="$lb/.kitchen-setup/box/bin:/usr/bin:/bin" "$lb/.kitchen-setup/box/bin/agy" -p x
check "T3's agy acp gets no model, which ACP ignores" "agy ran: acp" agy_wrapped env GOOGLE_GEMINI_BASE_URL=https://proxy.test agy acp
# T3 runs agy acp --gemini-dir <its own> --app-data-dir antigravity-acp (T3 0.1.13).
check "T3's agy acp runs with its arguments" "agy ran: acp --gemini-dir $lb/t3-gemini --app-data-dir antigravity-acp" agy_wrapped agy acp --gemini-dir "$lb/t3-gemini" --app-data-dir antigravity-acp
exact "and its directory gets the user's agy hooks" "$lb/.gemini/config/hooks.json" readlink "$lb/t3-gemini/config/hooks.json"
mkdir -p "$lb/t3-own/config" && echo '{}' > "$lb/t3-own/config/hooks.json"
agy_wrapped agy acp --gemini-dir="$lb/t3-own" >/dev/null
exact "a hooks.json of the directory's own stays" "{}" cat "$lb/t3-own/config/hooks.json"

# A second Launch changes nothing.
check "a second Launch finds the plugins as they were" "$(printf -- '-- plugins: box/plugins.toml'"'"'s plugins at their latest release, for the agents on this Box\n   already')" echo "$again"

# A new release: every agent moves to it, and says so.
calls_before=$(wc -l < "$lb/calls")
release michael-denyer/pstack-claude pstack 0.9.190
echo changed >> "$lb/.codex/skills/sandcastle/SKILL.md"
for bs in $box_skills; do echo changed >> "$lb/.claude/skills/$bs/SKILL.md"; done
echo changed >> "$lb/.gemini/config/skills/quiet-wait/SKILL.md"
rm "$lb/.codex/skills/slice-handoff/SKILL.md"
echo stray > "$lb/.claude/skills/sandcastle/stray.md"
release mattpocock/skills mattpocock-skills 1.3.3
# A new commit of tstack: full-send and babysit-pr change, catch-up is new, gone is gone. Meanwhile the user changed
# Claude Code's babysit-pr, wrote a catch-up of their own there, and a skill of their own in Codex.
skill full-send two
skill babysit-pr two
skill catch-up two
rm -r "$ts/skills/gone"
ts2=$(tstack_commit)
echo mine >> "$lb/.claude/skills/babysit-pr/SKILL.md"
echo mine >> "$lb/.gemini/config/skills/babysit-pr/SKILL.md"
mkdir -p "$lb/.claude/skills/catch-up" "$lb/.codex/skills/my-own"
echo mine > "$lb/.claude/skills/catch-up/SKILL.md"
echo mine > "$lb/.codex/skills/my-own/SKILL.md"
printf '{"entries": [{"path": "~/mine"}]}\n' > "$lb/.gemini/config/skills.json"
newer=$(launch https://proxy.test)
check "a new release moves Claude Code" "claude: pstack 0.9.188 → 0.9.190" plugins_of "$newer"
exact "a skills.json of the user's keeps its entries and gains the inherit" \
  "{\"entries\":[{\"path\":\"~/mine\"}],\"inherits\":[{\"path\":\"$lb/.kitchen-setup/agy-skills.json\"}]}" jq -c . "$lb/.gemini/config/skills.json"
check "and Codex" "codex: pstack 0.9.188 → 0.9.190" plugins_of "$newer"
check "and agy" "agy: pstack 0.9.188 → 0.9.190" plugins_of "$newer"
check "and agy's other plugin, from the new tag" "agy: mattpocock-skills 1.3.2 → 1.3.3" plugins_of "$newer"
check "and mattpocock-skills in Codex" "codex: mattpocock-skills 1.3.2 → 1.3.3" plugins_of "$newer"
check "the step ends done" "   done " plugins_of "$newer"
for h in claude codex agy; do
  check "a new commit of tstack moves $h" "$h: tstack ${ts1:0:7} → ${ts2:0:7}" plugins_of "$newer"
done
for d in .claude .codex .gemini/config; do
  check "$d gets the new full-send" "two" cat "$lb/$d/skills/full-send/SKILL.md"
  exact "and loses the skill tstack dropped" "no" sh -c "test -e '$lb/$d/skills/gone' || echo no"
done
check "which the step says" "claude: tstack's gone removed" plugins_of "$newer"
check "a skill the user changed stays as it is" "mine" cat "$lb/.claude/skills/babysit-pr/SKILL.md"
check "with a line" "!! $lb/.claude/skills/babysit-pr was changed after the Box put it there, so it is left as it is" plugins_of "$newer"
check "the same skill unchanged in Codex moves" "two" cat "$lb/.codex/skills/babysit-pr/SKILL.md"
check "a skill the user changed in agy stays too" "mine" cat "$lb/.gemini/config/skills/babysit-pr/SKILL.md"
check "with its line" "!! $lb/.gemini/config/skills/babysit-pr was changed after the Box put it there, so it is left as it is" plugins_of "$newer"
exact "a skill of the user's own with a name of tstack stays" "mine" cat "$lb/.claude/skills/catch-up/SKILL.md"
check "with a line" "!! $lb/.claude/skills/catch-up has no .kitchen-skill, so it is someone's own and left as it is" plugins_of "$newer"
check "Codex gets the new skill" "name: catch-up" cat "$lb/.codex/skills/catch-up/SKILL.md"
exact "and keeps the user's own" "mine" cat "$lb/.codex/skills/my-own/SKILL.md"
check "a Launch repairs a skill that was changed" "$(printf -- '-- skill: publish-port and sandcastle for Claude Code, sandcastle for Codex, github-access, deliver-issue, slice-handoff and quiet-wait for Claude Code, Codex and agy\n   done')" echo "$newer"
for d in .claude .codex; do
  exact "$d/skills/sandcastle is as images/box/skills/sandcastle again" "" diff -r -x .sc-skill-version images/box/skills/sandcastle "$lb/$d/skills/sandcastle"
done
for d in .claude .codex .gemini/config; do
  for bs in $box_skills; do
    exact "$d/skills/$bs is as images/box/skills/$bs again" "" diff -r "images/box/skills/$bs" "$lb/$d/skills/$bs"
  done
done
check "Claude Code's marketplace goes to the release's tag, not the branch" "claude plugin marketplace add michael-denyer/pstack-claude#v0.9.190" tail -n +"$((calls_before + 1))" "$lb/calls"
check "Claude Code is told to install the plugin from it" "claude plugin install pstack@pstack-claude" tail -n +"$((calls_before + 1))" "$lb/calls"
check "Codex's marketplace goes to the tag too" "codex plugin marketplace add michael-denyer/pstack-claude --ref v0.9.190" tail -n +"$((calls_before + 1))" "$lb/calls"
check "and agy gets the package at that version" "npx -y open-pstack@0.9.190 --only agy" tail -n +"$((calls_before + 1))" "$lb/calls"
exact "Claude Code never follows the marketplace's branch" "0" sh -c "tail -n +$((calls_before + 1)) '$lb/calls' | grep -c 'marketplace update'"
exact "Codex neither" "0" sh -c "tail -n +$((calls_before + 1)) '$lb/calls' | grep -c 'marketplace upgrade'"
check "Claude Code's marketplace is at the tag" "v0.9.190" jq -r '.["pstack-claude"].source.ref' "$lb/.claude/plugins/known_marketplaces.json"
check "the Launch ends well" "rc=0" echo "$newer"
check "Claude Code holds the new version" "0.9.190" jq -r '.plugins["pstack@pstack-claude"][0].version' "$lb/.claude/plugins/installed_plugins.json"

rm "$lb/.claude/skills/sandcastle/.sc-skill-version"
echo mine > "$lb/.claude/skills/sandcastle/SKILL.md"
# A Launch without GitHub: every command fails, and the Launch still ends well.
release michael-denyer/pstack-claude pstack 0.9.191
rm -r "$lb/.codex/skills/full-send"
touch "$lb/plugins-down"
down=$(launch https://proxy.test)
check "a Launch puts back a tstack skill that went missing" "codex: tstack ${ts2:0:7}, its missing skills put back" plugins_of "$down"
check "as tstack has it" "two" cat "$lb/.codex/skills/full-send/SKILL.md"
check "a failed update is a line of its own" "!! claude plugin marketplace remove pstack-claude failed (exit 1): " plugins_of "$down"
check "agy's failure too" "!! npx open-pstack@0.9.191 --only agy failed (exit 1)" plugins_of "$down"
check "a sandcastle skill without sc's marker is left as it is, with a line" "!! $lb/.claude/skills/sandcastle has no .sc-skill-version, so it is someone's own and left as it is" echo "$down"
check "it keeps its own SKILL.md" "mine" cat "$lb/.claude/skills/sandcastle/SKILL.md"
rm -r "$lb/.claude/skills/sandcastle"
exact "agy keeps the record of the copy it had" "0.9.190" cat "$lb/.kitchen-setup/plugins/agy-pstack"
check "the step still ends done" "   done " plugins_of "$down"
check "the Launch goes on to the thread" "Thread path: /threads/th-1" echo "$down"
check "the Launch exits 0" "rc=0" echo "$down"
exact "the Box keeps the copy it had" "0.9.190" jq -r '.plugins["pstack@pstack-claude"][0].version' "$lb/.claude/plugins/installed_plugins.json"
rm "$lb/plugins-down"

# A repository chooses its plugins in kitchen-setup.toml; a Launch takes out the ones it leaves out.
printf '[agents]\nplugins = []\n' > "$lb/.kitchen-setup/kitchen-setup.toml"
calls_before=$(wc -l < "$lb/calls")
none_asked=$(launch https://proxy.test)
for h in claude codex agy; do
  check "a repository with [agents] plugins = [] has pstack taken out of $h" "pstack removed ($h)" plugins_of "$none_asked"
  check "and mattpocock-skills" "mattpocock-skills removed ($h)" plugins_of "$none_asked"
done
check "Claude Code is told to uninstall it" "claude plugin uninstall pstack@pstack-claude" tail -n +"$((calls_before + 1))" "$lb/calls"
check "Codex to remove it" "codex plugin remove mattpocock-skills@mattpocock" tail -n +"$((calls_before + 1))" "$lb/calls"
check "agy to uninstall it" "agy plugin uninstall pstack" tail -n +"$((calls_before + 1))" "$lb/calls"
check "the step ends done" "   done " plugins_of "$none_asked"
exact "Claude Code has no plugin left" "0" jq '.plugins | length' "$lb/.claude/plugins/installed_plugins.json"
exact "Codex's config has none enabled" "0" grep -c '^\[plugins\.' "$lb/.codex/config.toml"
exact "agy has no record of one" "0" sh -c "ls '$lb/.kitchen-setup/plugins' | grep -c agy-"
exact "and agy-skills.json names no plugin's skills" '{"entries":[]}' jq -c . "$lb/.kitchen-setup/agy-skills.json"
printf 'not json {\n' > "$lb/.gemini/config/skills.json"
for h in claude codex; do
  check "tstack's skills go from $h" "$h: tstack's full-send removed" plugins_of "$none_asked"
done
check "and from agy" "agy: tstack's full-send removed" plugins_of "$none_asked"
exact "every one the Box put there and nobody changed" "0" sh -c "ls -d '$lb'/.claude/skills/*/.kitchen-skill '$lb'/.codex/skills/*/.kitchen-skill '$lb'/.gemini/config/skills/*/.kitchen-skill 2>/dev/null | grep -v babysit-pr | wc -l"
check "agy's changed one stays" "mine" cat "$lb/.gemini/config/skills/babysit-pr/SKILL.md"
check "the one the user changed stays" "mine" cat "$lb/.claude/skills/babysit-pr/SKILL.md"
check "and the user's own" "mine" cat "$lb/.codex/skills/my-own/SKILL.md"
exact "pstack's model sheet, which the Launch wrote, goes in each" "0" sh -c "ls '$lb/.claude/pstack-models.md' '$lb/.codex/pstack-models.md' '$lb/.gemini/config/pstack-models.md' 2>/dev/null | wc -l"
check "and the Launch ends well" "rc=0" echo "$none_asked"
calls_before=$(wc -l < "$lb/calls")
none_asked=$(launch https://proxy.test)
check "a second Launch with none asked says a skills.json that is no JSON is left alone" \
  "!! $lb/.gemini/config/skills.json is not a JSON object with an inherits list, so it is left alone and agy in T3 has no plugin's skills" plugins_of "$none_asked"
check "and leaves it as it is" "not json {" cat "$lb/.gemini/config/skills.json"
: > "$lb/.gemini/config/skills.json"
calls_before=$(wc -l < "$lb/calls")
none_asked=$(launch https://proxy.test)
check "a Launch with none asked and an empty skills.json fills it and finds nothing else to do" "agy: $lb/.gemini/config/skills.json inherits" plugins_of "$none_asked"
exact "with the inherit" "{\"inherits\":[{\"path\":\"$lb/.kitchen-setup/agy-skills.json\"}]}" jq -c . "$lb/.gemini/config/skills.json"
calls_before=$(wc -l < "$lb/calls")
none_asked=$(launch https://proxy.test)
check "a second Launch with none asked finds nothing to do" "$(printf -- 'no plugin is asked for\n   skipped')" plugins_of "$none_asked"
exact "and runs no agent command for it" "0" sh -c "tail -n +$((calls_before + 1)) '$lb/calls' | grep -cE '^(claude|codex|npx|agy) '"
printf '[agents]\nplugins = ["mattpocock-skills"]\n' > "$lb/.kitchen-setup/kitchen-setup.toml"
calls_before=$(wc -l < "$lb/calls")
only=$(launch https://proxy.test)
check "a repository that lists a plugin gets that one" "claude plugin install mattpocock-skills@mattpocock" tail -n +"$((calls_before + 1))" "$lb/calls"
exact "and pstack is not installed" "0" sh -c "tail -n +$((calls_before + 1)) '$lb/calls' | grep -cE 'plugin (install|update|add) pstack|npx'"
check "and the Launch ends well" "rc=0" echo "$only"
printf '[agents]\nplugins = ["pstack"]\n' > "$lb/.kitchen-setup/kitchen-setup.toml"
printf 'my own roles\n' > "$lb/.claude/pstack-models.md"
only=$(launch https://proxy.test)
check "a repository that drops mattpocock-skills has it taken out of Claude Code" "mattpocock-skills removed (claude)" plugins_of "$only"
check "and out of Codex" "mattpocock-skills removed (codex)" plugins_of "$only"
check "and out of agy" "mattpocock-skills removed (agy)" plugins_of "$only"
exact "and only that one" "0" grep -c 'pstack removed' <<<"$only"
only=$(launch https://proxy.test)
check "a second Launch finds it all as it was" "$(printf -- "-- plugins: box/plugins.toml's plugins at their latest release, for the agents on this Box\n   already")" echo "$only"
printf '[agents]\nplugins = ["mattpocock-skills"]\n' > "$lb/.kitchen-setup/kitchen-setup.toml"
only=$(launch https://proxy.test)
check "pstack taken out again leaves a model sheet the user wrote" "my own roles" cat "$lb/.claude/pstack-models.md"
check "and removes the ones the Launch wrote" "pstack-models.md removed" plugins_of "$only"
exact "Codex's sheet is gone" "no" sh -c "test -e '$lb/.codex/pstack-models.md' || echo no"
rm -f "$lb/.claude/pstack-models.md"

# sc-skills: a pack turned on or off on this Box, over kitchen-setup.toml's [agents] plugins (images/box/README.md,
# "Turning a pack on or off"). The repository asks for mattpocock-skills alone.
# shellcheck disable=SC2329 # check calls it
sk() { on_lb env PATH="$lb/.kitchen-setup/box/bin:$lb/stub:/usr/bin:/bin" sc-skills "$@" 2>&1; echo "rc=$?"; }
calls_mark=$(wc -l < "$lb/calls")
listed=$(sk)
check "sc-skills lists every pack, with why it is on or off" "$(printf '%-18s %-4s %-19s' ponytail off kitchen-setup.toml)" echo "$listed"
check "and what each agent has" "$(printf '%-18s %-4s %-19s %-10s %-10s %-10s' mattpocock-skills on kitchen-setup.toml 1.3.3 1.3.3 1.3.3)" echo "$listed"
check "tstack by its commit" "$(printf '%-18s %-4s %-19s %-10s' tstack off kitchen-setup.toml -)" echo "$listed"
on=$(sk on ponytail)
for h in claude codex agy; do
  check "sc-skills on ponytail installs it in $h, which the repository left out" "$h: ponytail none → 5.4.0" echo "$on"
done
check "and says what running sessions see" "New agent sessions have ponytail; sessions already running do not." echo "$on"
check "and ends well" "rc=0" echo "$on"
exact "the choice is in packs.json" '{"ponytail":"on"}' jq -c . "$lb/.kitchen-setup/packs.json"
exact "which anyone may read" "644" stat -c %a "$lb/.kitchen-setup/packs.json"
exact "only that pack's commands run" "0" sh -c "tail -n +$((calls_mark + 1)) '$lb/calls' | grep -cE 'pstack|mattpocock|tstack'"
check "agy in T3 gets its skills" "$lb/.gemini/config/plugins/ponytail/skills" cat "$lb/.kitchen-setup/agy-skills.json"
check "the list says why" "$(printf '%-18s %-4s %-19s' ponytail on 'this Box')" sk
kept_on=$(launch https://proxy.test)
exact "a Launch keeps a pack turned on that the repository leaves out" "0" grep -c 'ponytail removed' <<<"$kept_on"
check "and finds nothing to do" "$(printf -- "-- plugins: box/plugins.toml's plugins at their latest release, for the agents on this Box\n   already")" echo "$kept_on"
off=$(sk off mattpocock-skills)
for h in claude codex agy; do
  check "sc-skills off mattpocock-skills takes it out of $h, which the repository asks for" "mattpocock-skills removed ($h)" echo "$off"
done
check "and says what running sessions see" "New agent sessions are without mattpocock-skills. Sessions already running still list its skills" echo "$off"
exact "both choices are kept" '{"ponytail":"on","mattpocock-skills":"off"}' jq -c . "$lb/.kitchen-setup/packs.json"
# A new release of each: the one turned off stays off, the one turned on moves, and Codex drops the older local
# marketplace.
release mattpocock/skills mattpocock-skills 1.3.4
release DietrichGebert/ponytail ponytail 5.4.1
calls_mark=$(wc -l < "$lb/calls")
newer=$(launch https://proxy.test)
exact "a Launch with a new release keeps a pack turned off" "0" sh -c "tail -n +$((calls_mark + 1)) '$lb/calls' | grep -c mattpocock"
exact "out of Claude Code" "null" jq '.plugins["mattpocock-skills@mattpocock"]' "$lb/.claude/plugins/installed_plugins.json"
check "and moves the one turned on" "codex: ponytail 5.4.0 → 5.4.1" plugins_of "$newer"
exact "from a local marketplace of the new tag, in place of the old one" "ponytail-v5.4.1" ls "$lb/.kitchen-setup/marketplaces"
# tstack, the set of skills, the same way. The user changed Claude Code's babysit-pr: it stays.
on=$(sk on tstack)
for h in claude codex agy; do
  check "sc-skills on tstack copies it into $h" "$h: tstack none → ${ts2:0:7}" echo "$on"
done
check "and the list has its commit" "$(printf '%-18s %-4s %-19s %-10s' tstack on 'this Box' "${ts2:0:7}")" sk
off=$(sk off tstack)
for h in claude codex agy; do
  check "sc-skills off tstack takes its copies out of $h" "$h: tstack's full-send removed" echo "$off"
done
check "but not one the user changed" "!! $lb/.claude/skills/babysit-pr was changed after the Box put it there, so it is left as it is" echo "$off"
exact "which keeps its text" "mine" sh -c "tail -1 '$lb/.claude/skills/babysit-pr/SKILL.md'"
check "an unknown pack is an error that lists the known ones" "$(printf 'sc-skills: unknown pack nope; known: pstack, mattpocock-skills, ponytail, tstack\nrc=2')" sk off nope
exact "and changes no choice" '{"ponytail":"on","mattpocock-skills":"off","tstack":"off"}' jq -c . "$lb/.kitchen-setup/packs.json"
check "a name that reads as an option is no pack either" "$(printf 'sc-skills: unknown pack -epstack; known: pstack, mattpocock-skills, ponytail, tstack\nrc=2')" sk on -epstack
exact "and changes no choice" '{"ponytail":"on","mattpocock-skills":"off","tstack":"off"}' jq -c . "$lb/.kitchen-setup/packs.json"
# shellcheck disable=SC2329 # check calls it
bp() { on_lb bash "$lb/.kitchen-setup/box/box.sh" pack "$@" 2>&1; echo "rc=$?"; }
check "box.sh pack refuses a name no entry can have" "$(printf 'box.sh pack: -epstack is not the name of an entry of box/plugins.toml\nrc=2')" bp -epstack
check "and says a name plugins.toml lacks" "!! $lb/.kitchen-setup/box/plugins.toml has no entry nope" bp nope
check "which fails the step" "rc=1" bp nope
# ponytail's config the user changed stays; one without defaultMode gets it.
printf '{"defaultMode": "full"}\n' > "$lb/.config/ponytail/config.json"
jq '.pluginConfigs["ponytail@ponytail"].options.ledger = true' "$lb/.claude/settings.json" > "$lb/s.new" && mv "$lb/s.new" "$lb/.claude/settings.json"
on=$(sk on ponytail)
exact "a defaultMode of the user's stays" '{"defaultMode":"full"}' jq -c . "$lb/.config/ponytail/config.json"
exact "and so does their ledger" "true" jq '.pluginConfigs["ponytail@ponytail"].options.ledger' "$lb/.claude/settings.json"
exact "without a line for either" "0" grep -c '^ponytail:' <<<"$on"
printf '{"quietStartup": true}\n' > "$lb/.config/ponytail/config.json"
on=$(sk on ponytail)
exact "a config without defaultMode gets it, and keeps the rest" '{"quietStartup":true,"defaultMode":"off"}' jq -c . "$lb/.config/ponytail/config.json"
check "with a line" "ponytail: $lb/.config/ponytail/config.json has defaultMode off" echo "$on"
# Without GitHub the choice holds, and ponytail's defaults are written before its install fails.
sk off ponytail >/dev/null
rm "$lb/.config/ponytail/config.json"
touch "$lb/plugins-down"
on=$(sk on ponytail)
rm "$lb/plugins-down"
check "an install that fails says the choice holds" "the on of ponytail did not finish (above); the choice holds" echo "$on"
check "and exits 1" "rc=1" echo "$on"
exact "ponytail's defaults are there all the same" '{"defaultMode":"off"}' jq -c . "$lb/.config/ponytail/config.json"
exact "and the choice is kept" "on" jq -r .ponytail "$lb/.kitchen-setup/packs.json"
retried=$(launch https://proxy.test)
check "the next Launch installs it" "claude: ponytail none → 5.4.1" plugins_of "$retried"
# The step holds plugins.lock: a second one waits for it, at most its budget.
/usr/bin/flock "$lb/.kitchen-setup/plugins.lock" /usr/bin/sleep 5 &
held=$!
/usr/bin/sleep 0.5
locked=$(on_lb env BOX_PLUGIN_BUDGET=1 bash "$lb/.kitchen-setup/box/box.sh" pack ponytail 2>&1; echo "rc=$?")
kill "$held" 2>/dev/null
wait "$held" 2>/dev/null
check "a step that finds plugins.lock held past its budget says so" "!! another plugin step held $lb/.kitchen-setup/plugins.lock for 1s, so this one is left out" echo "$locked"
check "and fails" "rc=1" echo "$locked"
# Without a choice, [agents] plugins decides as before.
rm "$lb/.kitchen-setup/packs.json"
calls_mark=$(wc -l < "$lb/calls")
back=$(launch https://proxy.test)
for h in claude codex agy; do
  check "without packs.json, the repository's list holds again: ponytail out of $h" "ponytail removed ($h)" plugins_of "$back"
  check "and mattpocock-skills back in $h" "$h: mattpocock-skills none → 1.3.4" plugins_of "$back"
done
exact "and tstack stays out" "0" grep -c "tstack none" <<<"$back"

# GitHub that does not answer costs one timeout, not one a plugin; and the step has a time budget.
printf '[agents]\n' > "$lb/.kitchen-setup/kitchen-setup.toml"
cat > "$lb/stub/git" <<'SH'
#!/usr/bin/env bash
if [ "$1" = ls-remote ]; then echo "git $*" >> "$HOME/calls"; exec /usr/bin/sleep 3; fi
exec /usr/bin/git "$@"
SH
chmod +x "$lb/stub/git"
calls_before=$(wc -l < "$lb/calls")
slow=$(on_lb env BOX_PLUGIN_TIMEOUT=1 bash "$lb/.kitchen-setup/box/box.sh" plugins 2>&1)
check "a GitHub that does not answer is one line" "!! git ls-remote michael-denyer/pstack-claude did not answer in 1s; the other plugin commands are left out" echo "$slow"
exact "and one wait for the other plugin too" "1" sh -c "tail -n +$((calls_before + 1)) '$lb/calls' | grep -c 'git ls-remote'"
exact "no other plugin command runs" "0" sh -c "tail -n +$((calls_before + 1)) '$lb/calls' | grep -cE '^(claude|codex|npx|agy) '"
calls_before=$(wc -l < "$lb/calls")
spent=$(on_lb env BOX_PLUGIN_BUDGET=0 bash "$lb/.kitchen-setup/box/box.sh" plugins 2>&1)
check "a spent budget leaves the rest of the step out, in one line" "!! the plugins' 0s are spent; the rest of the plugin step is left out" echo "$spent"
exact "and says so once" "1" grep -c "are spent" <<<"$spent"
exact "and no plugin command runs" "0" sh -c "tail -n +$((calls_before + 1)) '$lb/calls' | grep -cE '^(claude|codex|npx|agy|git) '"
rm "$lb/stub/git"
rm "$lb/.kitchen-setup/kitchen-setup.toml"
# The forwarder's contract: a port the user closed stays closed. The range is opened once per Box, T3's port at
# every Launch.
on_lb sc-port close 8123 3773
closed=$(launch https://proxy.test)
exact "a port the user closed after the first Launch stays closed" "0" sh -c "HOME='$lb' '$lb/stub/sc-port' list | grep -cx 8123"
exact "a Launch opens T3's port again when it is closed, and only that port" "sc-portopen3773" sh -c "grep '^sc-port open' '$lb/calls' | tail -1"
exact "in one more call" "2" grep -c "^sc-port open" "$lb/calls"
check "and the Launch ends well" "rc=0" echo "$closed"
printf '[Service]\nExecStart=caddy run\n' > "$lb/.config/systemd/user/kitchen-router.service"
echo "http://:3000 {}" > "$lb/.kitchen-setup/router.caddyfile"
# The old router served the Box's names on its default port 3000. It goes only once the default port is T3's.
for default_port in none 3000; do
  if [ "$default_port" = none ]; then rm -f "$lb/default-port"; else echo "$default_port" > "$lb/default-port"; fi
  kept=$(launch https://proxy.test)
  exact "a Launch on an old Box whose default port is $default_port keeps the router" "kept" sh -c "test -e '$lb/.config/systemd/user/kitchen-router.service' && test -e '$lb/.kitchen-setup/router.caddyfile' && echo kept"
  exact "and does not stop it" "0" grep -c "disable --now kitchen-router.service" "$lb/calls"
  check "and still ends well" "rc=0" echo "$kept"
done
echo 3773 > "$lb/default-port"
old=$(launch https://proxy.test)
check "a Launch on a Box with the old router and default port 3773 stops and disables it" "systemctl --user -q disable --now kitchen-router.service" cat "$lb/calls"
exact "and removes its unit and its Caddyfile" "gone" sh -c "test -e '$lb/.config/systemd/user/kitchen-router.service' || test -e '$lb/.kitchen-setup/router.caddyfile' || echo gone"
check "and still opens the ports" "rc=0" echo "$old"
# A Box from before sidecar routing (README, "Boxes created before sidecar routing"): the router on 3000, no
# default port key, forwarder-setup's open list of 3000 alone, and no ports-opened.
old_box() {
  printf '[Service]\nExecStart=caddy run\n' > "$lb/.config/systemd/user/kitchen-router.service"
  echo "http://:3000 {}" > "$lb/.kitchen-setup/router.caddyfile"
  rm -rf "$lb/ports.d" "$lb/.kitchen-setup/ports-opened" "$lb/default-port"
  mkdir "$lb/ports.d"
  : > "$lb/ports.d/3000"
}
# What sc port default <box> 3773 leaves on it: the key the guest API serves, and T3's port open.
port_default_3773() { echo 3773 > "$lb/default-port"; : > "$lb/ports.d/3773"; }
# shellcheck disable=SC2329 # exact calls it
router_gone() { test -e "$lb/.config/systemd/user/kitchen-router.service" || test -e "$lb/.kitchen-setup/router.caddyfile" || echo gone; }
# The opens since the last mark, one line each.
mark() { calls_mark=$(wc -l < "$lb/calls"); }
opens() { tail -n "+$((calls_mark + 1))" "$lb/calls" | grep '^sc-port open' || true; }
old_box
port_default_3773
mark
updated=$(launch https://proxy.test)
exact "the update of an old Box: sc port default, then a Launch removes the router" "gone" router_gone
check "and opens 8000 to 8999, T3's port being open" "sc-port open 8000 8001 " opens
exact "in one call of 1000 ports" "1002" echo "$(opens | wc -w)"
exact "and marks the range opened" "marked" sh -c "test -e '$lb/.kitchen-setup/ports-opened' && echo marked"
check "and ends well" "rc=0" echo "$updated"
settled=$(launch https://proxy.test)
check "the Launch after the update finds the Box's ports open" "$(printf -- "-- ports: T3's port 3773 and 8000 to 8999 open behind the Box's HTTPS names\n   already")" echo "$settled"
exact "and opens nothing again" "1" echo "$(opens | wc -l)"
# The other order: a Launch before sc port default keeps the router and opens the ports, the Launch after removes it.
old_box
mark
first_new=$(launch https://proxy.test)
exact "an old Box relaunched before sc port default keeps the router" "kept" sh -c "test -e '$lb/.config/systemd/user/kitchen-router.service' && echo kept"
check "and says why" "the Box's names go to its default port unknown, not T3's 3773: the router stays" echo "$first_new"
exact "and opens T3's port and 8000 to 8999" "1003" echo "$(opens | wc -w)"
port_default_3773
then_updated=$(launch https://proxy.test)
exact "after sc port default the next Launch removes the router" "gone" router_gone
exact "and opens nothing more" "1" echo "$(opens | wc -l)"
check "and ends well" "rc=0" echo "$then_updated"
# A Box whose first Launch could not open the range.
rm -rf "$lb/ports.d" "$lb/.kitchen-setup/ports-opened"
touch "$lb/sc-port-fails"
down=$(launch https://proxy.test)
rm "$lb/sc-port-fails"
check "ports sc-port cannot open fail the step and the Launch goes on" "$(printf -- "%s\n   failed" "!! sc-port could not open the Box's ports")" echo "$down"
check "a Launch whose ports failed still ends well" "rc=0" echo "$down"
launch https://proxy.test >/dev/null
exact "the Launch after a failed one opens the range" "1003" sh -c "grep '^sc-port open' '$lb/calls' | tail -1 | wc -w"
# T3's thread links name the Box, never T3's hosted app: a Box is reached on the tailnet alone.
serve_t3() { on_lb bash "$lb/.kitchen-setup/box/box.sh" serve 3773 "$lb/foo" 2>&1; }
exact "T3's thread links are on the Box's own HTTPS address, and its telemetry is off" "linksonhttps://3773-foo.boxes.test,telemetryfalse" echo "$(serve_t3)"
touch "$lb/sc-port-fails"
exact "and on its hostname, over https, when sc-port gives none" "linksonhttps://$(hostname -f),telemetryfalse" echo "$(serve_t3)"
rm "$lb/sc-port-fails"
# T3 after a restart (box.sh, unit_answers). slow <asks that fail> [unit]: a Launch, with what it slept.
slow() {
  echo "$1" > "$lb/t3-down"
  echo "${2:-}" > "$lb/t3-unit"
  rm -f "$lb/t3-shows"
  : > "$lb/sleeps"
  launch https://proxy.test
  echo "sleeps=$(grep -c . "$lb/sleeps")"
  rm -f "$lb/t3-down" "$lb/t3-unit"
}
echo "the last line of T3's log" > "$lb/.kitchen-setup/t3.log"
late=$(slow 41)
check "a T3 that answers after 40 s is waited for" "$(printf 'T3 answers on http://%s:3773 (#12)\n   done ' "$(hostname -f)")" echo "$late"
exact "the Launch with a slow T3 ends well, after 40 tries" "rc=0sleeps=40" tail -2 <<<"$late"
exact "the Launch says once that it waits for T3" "1" grep -c "^kitchen-t3.service does not answer yet: waiting up to 3 minutes while it starts$" <<<"$late"
exact "the slow T3 was restarted once" "1" grep -c "restart kitchen-t3.service" "$lb/calls"
exact "and its keeper started once T3 answered" "1" grep -c "systemctl --user -q start kitchen-t3-keep.target" "$lb/calls"
launch https://proxy.test >/dev/null
exact "a Launch with T3 and its keeper running starts the keeper no second time" "1" grep -c "systemctl --user -q start kitchen-t3-keep.target" "$lb/calls"
crashing=$(slow 1000 crashes)
check "a T3 that keeps crashing stops the Launch with the unit's status and the log's tail" "$(printf "!! kitchen-t3.service keeps failing: systemd has started it again 3 times\nthe status of kitchen-t3.service\nthe last line of T3's log\nrc=1")" echo "$crashing"
exact "a T3 that keeps crashing is not waited out" "sleeps=3" tail -1 <<<"$crashing"
exact "a T3 that crashed once and then answers is waited for" "rc=0sleeps=4" tail -2 <<<"$(slow 5 crashed-once)"
ended=$(slow 1000 ended)
check "a T3 whose unit ended stops the Launch at once" "$(printf "!! kitchen-t3.service is inactive: it ended\nthe status of kitchen-t3.service\nthe last line of T3's log\nrc=1\nsleeps=0")" echo "$ended"
silent=$(slow 1000)
check "a T3 that runs and never answers stops the Launch after three minutes of tries" "$(printf "!! kitchen-t3.service runs and did not answer in 180 tries, ")" echo "$silent"
check "and the Launch shows the unit's status and the log's tail" "$(printf " s\nthe status of kitchen-t3.service\nthe last line of T3's log\nrc=1\nsleeps=180")" echo "$silent"
# A Launch run from T3's own process, whose T3 does not answer (#488): its restart would end the Launch.
restarts_before=$(grep -c "restart kitchen-t3.service" "$lb/calls")
cp "$lb/cgroup" "$lb/cgroup.outside"
echo "0::/user.slice/user-1000.slice/user@1000.service/app.slice/kitchen-t3.service" > "$lb/cgroup"
inside=$(slow 1)
mv "$lb/cgroup.outside" "$lb/cgroup"
check "a Launch inside T3 refuses to restart a T3 that does not answer, and exits 1" "$(printf '%s\nrc=1' "!! Restarting kitchen-t3.service stops T3, and this shell runs inside T3, so it would end with it: run it from a shell outside T3, such as sc connect")" echo "$inside"
exact "and restarts nothing" "$restarts_before" grep -c "restart kitchen-t3.service" "$lb/calls"
# A T3 that answers and runs another version than the installed one: only KITCHEN_UPDATE_T3=1 restarts it.
t3_restarts() { grep -c "restart kitchen-t3.service" "$lb/calls"; }
update_t3() { # update_t3 <KITCHEN_UPDATE_T3>: the Launch's second command, as the Kitchen sends it
  on_lb env KITCHEN_UPDATE_T3="$1" bash "$lb/.kitchen-setup/box/box.sh" moyn-dev/foo issues 12 https://proxy.test 3773 2>&1
  echo "rc=$?"
}
echo '{"serverVersion":"0.1.13"}' > "$lb/t3-runs"
echo 0.1.17 > "$lb/t3-installed"
restarts_before=$(t3_restarts)
kept=$(update_t3 '')
check "a Launch says that another T3 is installed than the one that runs" "T3 0.1.13 runs and 0.1.17 is installed: it runs from T3's next start, or from Update on the Kitchen's Dashboard" echo "$kept"
exact "and leaves the T3 that answers running" "$restarts_before" t3_restarts
updated=$(update_t3 1)
check "a Launch asked to update T3 restarts it" "T3 0.1.13 runs and 0.1.17 is installed: restarting T3" echo "$updated"
exact "once, and ends well" "$((restarts_before + 1))rc=0" sh -c "grep -c 'restart kitchen-t3.service' '$lb/calls'; echo '$(tail -1 <<<"$updated")'"
cp "$lb/cgroup" "$lb/cgroup.outside"
echo "0::/user.slice/user-1000.slice/user@1000.service/app.slice/kitchen-t3.service" > "$lb/cgroup"
check "an update from inside T3 is refused" "!! Updating T3 stops T3, and this shell runs inside T3" echo "$(update_t3 1)"
mv "$lb/cgroup.outside" "$lb/cgroup"
echo '{"serverVersion":"0.1.17"}' > "$lb/t3-runs"
update_t3 1 >/dev/null
exact "a T3 that runs the installed version is not restarted" "$((restarts_before + 1))" t3_restarts
# A T3 started through its shim keeps the Codex of its start on its PATH, before mise's shims: Update T3 restarts it
# also when its version is the newest. box.sh serve's T3 has the shims first and is not restarted.
t3_proc() { # t3_proc <PATH>: kitchen-t3.service's bash (pid 200), with_docker's sudo, node and the T3 server
  local pid program child m=$lb/.local/share/mise
  rm -rf "${lb:?}"/proc/20[0-3]
  for pid in 200 201 202 203; do
    case $pid in 200) program=/usr/bin/bash ;; 201) program=/nonexistent/sudo ;; 202) program=$m/installs/node/24.23.0/bin/node ;; 203) program=$lb/.t3/runtime/versions/0.1.17/t3 ;; esac
    child=$((pid + 1))
    [ "$pid" != 203 ] || child=''
    mkdir -p "$lb/proc/$pid/task/$pid"
    ln -s "$program" "$lb/proc/$pid/exe"
    echo "$child" > "$lb/proc/$pid/task/$pid/children"
    printf 'PROXY_API_KEY=pk-secret\0PATH=%s\0' "$1" > "$lb/proc/$pid/environ"
  done
  echo 200 > "$lb/t3-mainpid"
}
echo 0.180.0 > "$lb/codex-installed"
t3_proc "$lb/.kitchen-setup/box/bin:$lb/.local/share/mise/installs/codex/0.174.0/bin:$lb/.local/share/mise/shims:/usr/bin"
kept=$(update_t3 '')
exact "a plain Launch leaves a T3 with an older Codex running" "$((restarts_before + 1))" t3_restarts
pinned=$(update_t3 1)
check "Update T3 restarts a T3 of the newest version that keeps an older Codex" "T3 0.1.17 runs with Codex 0.174.0 (0.180.0 installed): restarting T3" echo "$pinned"
exact "once, and ends well" "$((restarts_before + 2))rc=0" sh -c "grep -c 'restart kitchen-t3.service' '$lb/calls'; echo '$(tail -1 <<<"$pinned")'"
exact "and prints nothing else of T3's environment" "" grep -o pk-secret <<<"$kept$pinned"
t3_proc "$lb/.kitchen-setup/box/bin:$lb/.local/share/mise/shims:$lb/.local/share/mise/installs/codex/0.174.0/bin:/usr/bin"
update_t3 1 >/dev/null
exact "a T3 box.sh serve started, with the shims first, is not restarted" "$((restarts_before + 2))" t3_restarts
rm -rf "${lb:?}"/proc/20[0-3] "$lb/t3-mainpid" "$lb/codex-installed"
# T3's browser (#561). A runtime's `t3 browser setup` finds the host ready unless $HOME/browser-missing-<version> is
# there. As the user it then asks for root, and under sudo, which the stub runs, it installs and removes the file.
# $HOME/browser-fails fails it as the user, $HOME/browser-root-fails as root, and $HOME/browser-root-noop makes the root
# run end well and change nothing. systemd-run runs the background setup at once, into its log.
t3_runtime() { # t3_runtime <version>
  mkdir -p "$lb/.t3/runtime/versions/$1"
  cat > "$lb/.t3/runtime/versions/$1/t3" <<'SH'
#!/usr/bin/env bash
v=$(basename "$(dirname "$0")")
who=user
[ -z "${DEBIAN_FRONTEND:-}" ] || who=root
echo "runtime $v $* in $PWD as $who" >> "$HOME/calls"
[ ! -e "$HOME/browser-fails" ] || { echo "the setup broke"; exit 3; }
[ -e "$HOME/browser-missing-$v" ] || { echo "This host is ready for T3's browser."; exit 0; }
if [ -z "${DEBIAN_FRONTEND:-}" ]; then
  printf "T3's browser is missing libnss3.so; setup installs them.\n\nThis needs root. Run:\n\n  sudo %s browser setup --base-dir %s\n\n" "$0" "$4"
  exit 0
fi
[ ! -e "$HOME/browser-root-fails" ] || { echo "E: Could not get lock /var/lib/dpkg/lock-frontend"; exit 100; }
[ -e "$HOME/browser-root-noop" ] || rm "$HOME/browser-missing-$v"
[ ! -e "$HOME/browser-root-leaves" ] || echo "$4/userdata/made by root" >> "$HOME/not-mine"
printf "Installed the browser's libraries.\nThis host is ready for T3's browser.\n"
SH
  chmod +x "$lb/.t3/runtime/versions/$1/t3"
}
# A Chrome made for the test stands in for T3's, served by curl from $HOME/chrome.zip; box/browser.tsv in the test's
# box pins it for T3 0.1.17. $HOME/chrome-broken makes it fail to start, as without a library.
case $(uname -m) in x86_64 | amd64) plat=linux64 ;; *) plat=linux-arm64 ;; esac
python3 - "$lb/chrome.zip" "$plat" <<'PY'
import sys, zipfile
z = zipfile.ZipFile(sys.argv[1], "w")
def add(name, data, mode):
    i = zipfile.ZipInfo(name); i.external_attr = mode << 16; z.writestr(i, data)
add(f"chrome-headless-shell-{sys.argv[2]}/chrome-headless-shell", '#!/bin/sh\n[ ! -e "$HOME/chrome-broken" ] || { echo "error while loading shared libraries: libnss3.so" >&2; exit 127; }\necho "Google Chrome for Testing 158.0.8127.88"\n', 0o100755)
add(f"chrome-headless-shell-{sys.argv[2]}/icudtl.dat", "icu", 0o100644)
z.close()
PY
chrome_row() { printf '0.1.17\t158.0.8127.88\t%s\t%s\t%s\n' "$plat" "$(stat -c %s "$lb/chrome.zip")" "${1:-$(sha256sum "$lb/chrome.zip" | cut -c1-64)}"; }
chrome_row > "$lb/.kitchen-setup/box/browser.tsv"
chrome=$lb/.t3/tools/chrome-headless-shell/$plat/158.0.8127.88
browser_line="-- browser: T3's built-in browser, set up for the T3 that serves and the one installed"
blog=$lb/.kitchen-setup/browser.log
note=$lb/.kitchen-setup/browser-ready
# shellcheck disable=SC2329 # exact calls it
as_root() { grep -c "sudo env DEBIAN_FRONTEND=noninteractive $lb/.t3/runtime/versions/$1/t3 browser setup --base-dir $lb/.t3" "$lb/calls"; }
# shellcheck disable=SC2329 # exact calls it
runtime_calls() { grep -c "^runtime $1 " "$lb/calls"; }
# shellcheck disable=SC2329 # check calls it
last_run() { awk '/^-- browser /{run = ""} {run = run $0 "\n"} END {printf "%s", run}' "$blog"; }
check "a Box with no note starts the setup in the background" "$(printf '%s\nits setup runs in the background: %s\n   done' "$browser_line" "$blog")" echo "$first"
check "as a transient user unit, into its log" "systemd-run --user --quiet --collect --unit=kitchen-browser -p StandardOutput=append:$blog -p StandardError=inherit /bin/bash $lb/.kitchen-setup/box/box.sh browser 3773" cat "$lb/calls"
check "which says when no T3 is installed" "!! no T3 is installed" cat "$blog"
update_t3 '' >/dev/null
check "a T3 whose runtime is not there yet is said in the log" "!! T3 0.1.17 has no runtime in ~/.t3/runtime/versions yet" last_run
exact "and leaves no note" "0" sh -c "ls '$note' 2>/dev/null | wc -l"
t3_runtime 0.1.17
touch "$lb/browser-missing-0.1.17"
calls_before=$(wc -l < "$lb/calls")
browser=$(update_t3 '')
check "the Launch reports what the run before could not do" "$(printf '%s\n%s' "$browser_line" "!! the last setup in the background: T3 0.1.17 has no runtime in ~/.t3/runtime/versions yet")" echo "$browser"
check "and does not wait for this one" "$(printf 'its setup runs in the background: %s\n   done' "$blog")" echo "$browser"
exact "the setup of the T3 that serves runs as the user, as root, then as the user again" "userrootuser" sh -c "tail -n +$((calls_before + 1)) '$lb/calls' | sed -n 's/^runtime 0.1.17 browser setup --base-dir .* in \\/ as //p'"
check "the log says what the setup finds missing" "T3 0.1.17: T3's browser is missing libnss3.so; setup installs them. " last_run
exact "then runs it as root, once" "1" as_root 0.1.17
check "and says when it is ready" "$(printf "This host is ready for T3's browser.\nT3's browser is ready for T3 0.1.17")" last_run
check "the background run fetches the Chrome T3 pins, as the image build does" "Chrome 158.0.8127.88 for T3 0.1.17 in ~/.t3/tools" cat "$blog"
check "the note names the package list, the T3 it was set up for and its Chrome" "$(printf 'packages %s\nt3 0.1.17\nchrome %s/chrome-headless-shell' "$(printf '%s' "$(sed -n "s/^browser_packages='\(.*\)'/\1/p" images/box/box.sh)" | sha256sum | cut -c1-64)" "$chrome")" cat "$note"
exact "and the Launch ends well" "rc=0" tail -1 <<<"$browser"
exact "the setup left nothing under ~/.t3 to the root, so nothing is chowned" "0" grep -c chown "$lb/calls"
calls_before=$(runtime_calls 0.1.17)
again=$(update_t3 '')
check "a second Launch reads only the note: already" "$(printf '%s\n   already ' "$browser_line")" echo "$again"
exact "and runs no setup" "$calls_before" runtime_calls 0.1.17
exact "and starts nothing" "0" sh -c "tail -5 '$lb/calls' | grep -c systemd-run"
# A Chrome that is gone: the Box sets up again, and fetches it.
mv "$chrome" "$chrome.away"
check "a note whose Chrome is gone starts the setup" "its setup runs in the background" echo "$(update_t3 '')"
check "which fetches it again" "Chrome 158.0.8127.88 for T3 0.1.17 in ~/.t3/tools" last_run
rm -rf "$chrome.away"
touch "$lb/chrome-broken"
rm -rf "$chrome"
update_t3 '' >/dev/null
check "a Chrome that does not start is a warning in the log" "$(printf '%s\n%s' "Chrome 158.0.8127.88 for T3 0.1.17 in ~/.t3/tools" "!! Chrome 158.0.8127.88 does not start: a library is missing")" last_run
notready=$(update_t3 '')
check "and the next Launch reports it and starts the setup again" "$(printf '%s\n%s' "!! the last setup in the background: Chrome 158.0.8127.88 does not start: a library is missing" "its setup runs in the background")" echo "$notready"
rm "$lb/chrome-broken"
update_t3 '' >/dev/null
# The package list changed since the note: the Box sets up again.
sed -i 's/^packages .*/packages 0000/' "$note"
check "a note of another package list starts the setup" "its setup runs in the background" echo "$(update_t3 '')"
check "which installs the browser's packages without recommends, as t3 browser setup does, waiting for apt's lock" "sudo env DEBIAN_FRONTEND=noninteractive sh -c apt-get update -q && apt-get install -y -q --no-install-recommends -o DPkg::Lock::Timeout=300 libnss3 " sh -c "touch '$lb/browser-apt-missing'; sed -i 's/^packages .*/packages 0000/' '$note'; env -i HOME='$lb' USER=tester PATH='$lb/stub:/usr/bin:/bin' XDG_RUNTIME_DIR='$lb/run' bash '$lb/.kitchen-setup/box/box.sh' browser 3773 >/dev/null 2>&1; rm '$lb/browser-apt-missing'; cat '$lb/calls'"
touch "$lb/browser-apt-missing" "$lb/apt-fails"
sed -i 's/^packages .*/packages 0000/' "$note"
update_t3 '' >/dev/null
check "packages that fail to install are a warning in the log" "!! the packages of T3's browser did not install: the next Launch tries again" last_run
check "which the next Launch reports" "!! the last setup in the background: the packages of T3's browser did not install" echo "$(update_t3 '')"
rm "$lb/apt-fails" "$lb/browser-apt-missing"
update_t3 '' >/dev/null
check "the run after it sets the Box up" "T3's browser is ready for T3 0.1.17" last_run
# T3 moves on: 0.1.18 is installed and 0.1.17 still serves. 0.1.18's Chrome needs more.
t3_runtime 0.1.18
echo 0.1.18 > "$lb/t3-installed"
touch "$lb/browser-missing-0.1.18"
newer=$(update_t3 '')
check "after T3 moves to a new version, the Launch starts the setup" "its setup runs in the background" echo "$newer"
check "which sets up the installed T3 too" "T3 0.1.18: T3's browser is missing" last_run
exact "as root" "1" as_root 0.1.18
check "and notes both" "$(printf 't3 0.1.17\nchrome %s/chrome-headless-shell\nt3 0.1.18' "$chrome")" cat "$note"
exact "the path of no runtime is fixed in box.sh" "0" grep -c "runtime/versions/0\." images/box/box.sh
# A T3 installed while another serves has no runtime yet: the background run downloads it, as Update T3 does.
cp "$lb/.t3/runtime/versions/0.1.17/t3" "$lb/runtime-template"
echo 0.1.19 > "$lb/t3-installed"
update_t3 '' >/dev/null
check "the background run downloads the runtime of an installed T3 that has none" "t3 --version" sh -c "tail -40 '$lb/calls'"
check "and sets that T3 up too" "T3's browser is ready for T3 0.1.17 0.1.19" last_run
rm -rf "$lb/runtime-template" "$lb/.t3/runtime/versions/0.1.19"
echo 0.1.18 > "$lb/t3-installed"
update_t3 '' >/dev/null
check "the Launch after it is already" "$(printf '%s\n   already ' "$browser_line")" echo "$(update_t3 '')"
# Failures: each is a !! line in the log, leaves the note as it was, and the next Launch reports it and tries again.
# newnote   the note without 0.1.18, so the next Launch sets it up again
newnote() { [ ! -e "$note" ] || sed -i '/^t3 0.1.18$/d' "$note"; }
newnote
touch "$lb/browser-missing-0.1.18" "$lb/browser-root-fails"
update_t3 '' >/dev/null
check "a setup that fails as root is a warning" "$(printf '%s\n%s' "T3 0.1.18: T3's browser is missing libnss3.so; setup installs them. " "!! t3 browser setup of T3 0.1.18 as root failed (exit 100): E: Could not get lock /var/lib/dpkg/lock-frontend")" last_run
exact "and leaves no note, so the next Launch tries again" "0" sh -c "ls '$note' 2>/dev/null | wc -l"
failed=$(update_t3 '')
check "the next Launch reports it" "!! the last setup in the background: t3 browser setup of T3 0.1.18 as root failed (exit 100)" echo "$failed"
exact "and ends well" "rc=0" tail -1 <<<"$failed"
rm "$lb/browser-root-fails" "$lb/browser-missing-0.1.18"
newnote
touch "$lb/browser-fails"
update_t3 '' >/dev/null
check "a setup that fails as the user is a warning" "$(printf '%s\n%s\n' "!! t3 browser setup of T3 0.1.17 failed (exit 3): the setup broke" "!! t3 browser setup of T3 0.1.18 failed (exit 3): the setup broke")" last_run
rm "$lb/browser-fails"
# A worktree's database is another user's and unreadable; the root run leaves a file of root's behind.
newnote
echo "$lb/.t3/worktrees/w/db" > "$lb/not-mine"
touch "$lb/browser-missing-0.1.18" "$lb/browser-root-leaves"
update_t3 '' >/dev/null
check "what the root run left goes back to the user, and an unreadable directory stops nothing" "$(printf "what the setup left under ~/.t3 belongs to %s again\nThis host is ready for T3's browser." "$(id -un)")" last_run
exact "only what it left, a name with a space too" "$lb/.t3/userdata/madebyroot" cat "$lb/chowned"
newnote
echo "$lb/.t3/worktrees/w/db" > "$lb/not-mine"
touch "$lb/browser-missing-0.1.18" "$lb/chown-fails"
update_t3 '' >/dev/null
check "a chown that fails is a warning, without the setup's ready line" "$(printf "!! what the setup left under ~/.t3 is not %s's: %s\n" "$(id -un)" "$lb/.t3/userdata/made by root")" last_run
exact "and the run is not ready" "0" sh -c "last_run() { awk '/^-- browser /{run = \"\"} {run = run \$0 \"\\\\n\"} END {printf \"%s\", run}' '$blog'; }; last_run | grep -c 'is ready for T3'"
rm "$lb/chown-fails" "$lb/browser-root-leaves" "$lb/not-mine" "$lb/chowned"
newnote
touch "$lb/browser-missing-0.1.18" "$lb/browser-root-noop"
update_t3 '' >/dev/null
check "a root run that leaves something missing is a warning" "!! t3 browser setup of T3 0.1.18 ran as root and still finds the above missing: This host is ready for T3's browser." last_run
rm "$lb/browser-root-noop" "$lb/browser-missing-0.1.18"
newnote
echo kitchen-browser.service >> "$lb/active"
check "a setup still running is not started again" "$(printf '%s\nits setup runs in the background already: %s\n   done' "$browser_line" "$blog")" echo "$(update_t3 '')"
sed -i '/^kitchen-browser.service$/d' "$lb/active"
touch "$lb/systemd-run-fails"
started=$(update_t3 '')
check "a setup that does not start is a warning" "$(printf "!! the setup of T3's browser did not start: the next Launch tries again\n   failed")" echo "$started"
exact "and the Launch ends well" "rc=0" tail -1 <<<"$started"
rm "$lb/systemd-run-fails"
update_t3 '' >/dev/null
# words_of <file> <variable>: the words of a list in single quotes, which may span lines, one a line.
words_of() { awk -v v="$2" 'index($0, v "='"'"'") == 1 { on = 1; $0 = substr($0, length(v) + 3) }
  on { if (sub(/'"'"'.*/, "")) { print; exit } print }' "$1" | tr -s ' ' '\n' | grep .; }
exact "box.sh's browser packages are those of the Kitchen base image" "" diff <(words_of images/box/box.sh browser_packages) <(words_of images/kitchen-base/bootstrap.sh browser)
exact "and the list is not empty" "19" echo "$(words_of images/kitchen-base/bootstrap.sh browser | wc -l)"
# The image build's step browser: the packages, T3's runtime, the Chrome box/browser.tsv pins, the setup and the note.
# A Chrome made for the test stands in, served by curl from $HOME/chrome.zip; box/browser.tsv in the test's box pins it.
# box/mise.toml pins no T3: box/browser.tsv names the Chrome of the T3s it knows, each for both platforms, and a newer T3
# has its Chrome read from its runtime.
for p in linux64 linux-arm64; do
  exact "box/browser.tsv names a Chrome, its size and sha256 for every T3 it has, for $p" "0" sh -c "awk -F'\t' -v p='$p' '\$3 == p && !(\$4 ~ /^[0-9]+\$/ && \$5 ~ /^[0-9a-f]{64}\$/)' images/box/browser.tsv | wc -l; cut -f1 images/box/browser.tsv | sort -u | while read -r t; do awk -F'\t' -v t=\"\$t\" -v p='$p' '\$1 == t && \$3 == p' images/box/browser.tsv | grep -c . | grep -vx 1; done"
done
echo 0.1.17 > "$lb/t3-installed"
rm -f "$note"
rm -rf "$lb/.t3/tools"
image=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
check "the image build sets the browser up" "$(printf -- "-- browser: T3's built-in browser, complete: its packages, T3's runtime, the Chrome it pins and t3 browser setup\nChrome 158.0.8127.88 for T3 0.1.17 in ~/.t3/tools")" echo "$image"
exact "and ends well" "rc=0" tail -1 <<<"$image"
check "it downloads the Chrome T3 pins, from where T3 does" "-o /tmp" sh -c "grep 'curl -fsSL --retry 3 --speed-limit 10000 --speed-time 60 -o .* https://storage.googleapis.com/chrome-for-testing-public/158.0.8127.88/$plat/chrome-headless-shell-$plat.zip' '$lb/calls'"
check "into the place T3 finds it, unpacked as T3 unpacks it" "Google Chrome for Testing 158.0.8127.88" "$chrome/chrome-headless-shell" --version
exact "with the rest of the archive beside it" "icu" cat "$chrome/icudtl.dat"
exact "and the user's" "0" sh -c "find '$lb/.t3/tools' ! -uid $(id -u) | wc -l"
check "the image notes the T3 it set up" "t3 0.1.17" cat "$note"
calls_before=$(grep -c 'chrome-for-testing-public' "$lb/calls")
image=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
exact "a second build downloads no Chrome" "$calls_before" grep -c 'chrome-for-testing-public' "$lb/calls"
exact "and ends well" "rc=0" tail -1 <<<"$image"
touch "$lb/chrome-broken"
image=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
check "a Chrome that does not start stops the build" "$(printf "Chrome 158.0.8127.88 does not start: a library is missing\nbox.sh: T3's browser is not in the image (above)\nrc=1")" echo "$image"
rm "$lb/chrome-broken"
rm -rf "$lb/.t3/tools"
chrome_row 0000000000000000000000000000000000000000000000000000000000000000 > "$lb/.kitchen-setup/box/browser.tsv"
image=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
check "a download that is not the pinned Chrome stops the build" "is not the Chrome T3 0.1.17 pins: its size or sha256 differ" echo "$image"
exact "and leaves no Chrome" "0" sh -c "ls -A '$lb/.t3/tools/chrome-headless-shell/$plat' 2>/dev/null | wc -l"
exact "and exits 1" "rc=1" tail -1 <<<"$image"
: > "$lb/.kitchen-setup/box/browser.tsv"
rm -rf "$lb/.t3/tools"
image=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
check "a T3 newer than box/browser.tsv, whose runtime names no Chrome either, downloads its own on first use" "!! neither box/browser.tsv nor T3 0.1.17's runtime names its Chrome: T3 downloads it on first use" echo "$image"
exact "and the build ends well" "rc=0" tail -1 <<<"$image"
# A T3 newer than box/browser.tsv: its runtime names its Chrome, as T3 keeps it.
cp "$lb/.t3/runtime/versions/0.1.17/t3" "$lb/runtime.saved"
printf '%s\n' "chromium=\`158.0.8127.88\`,pins={linux64:{bytes:0x$(printf %x "$(stat -c %s "$lb/chrome.zip")"),sha256:\`$(sha256sum "$lb/chrome.zip" | cut -c1-64)\`},\"linux-arm64\":{bytes:0x$(printf %x "$(stat -c %s "$lb/chrome.zip")"),sha256:\`$(sha256sum "$lb/chrome.zip" | cut -c1-64)\`}}" >> "$lb/.t3/runtime/versions/0.1.17/t3"
image=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
check "a T3 newer than box/browser.tsv gets the Chrome its runtime names" "Chrome 158.0.8127.88 for T3 0.1.17 in ~/.t3/tools" echo "$image"
exact "and the build ends well" "rc=0" tail -1 <<<"$image"
mv "$lb/runtime.saved" "$lb/.t3/runtime/versions/0.1.17/t3"
chrome_row > "$lb/.kitchen-setup/box/browser.tsv"
touch "$lb/browser-apt-missing" "$lb/apt-fails"
image=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
check "packages that do not install stop the build" "$(printf 'box.sh: the packages of T3'"'"'s browser did not install (above)\nrc=1')" echo "$image"
rm "$lb/apt-fails" "$lb/browser-apt-missing"
image=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
exact "the build after it ends well" "rc=0" tail -1 <<<"$image"
# The rest of the tests run on a Box set up for T3 0.1.17: their Launches find the browser ready.
rm "$lb/t3-runs"
mv "$lb/stub/sc-port" "$lb/sc-port.off"
noscport=$(launch https://proxy.test)
mv "$lb/sc-port.off" "$lb/stub/sc-port"
if [ -e /.sc/platform/bin/sc-port ] || [ -w /etc/sandcastle/ports.d ]; then
  skip "a Box without sc-port" "this computer has sc-port or a writable /etc/sandcastle/ports.d"
else
  check "a Box without sc-port and without a writable open list fails the step with a warning" "$(printf -- "%s\n   failed" "!! no sc-port and no writable /etc/sandcastle/ports.d on this box: its HTTPS names reach none of its ports")" echo "$noscport"
fi
enterprise=$(printf 'PROXY_API_KEY=pk\nGH_TOKEN=gho_ENT\nGH_HOST=github.example.test\n' | on_lb bash "$lb/.kitchen-setup/box/box.sh" secrets &&
  on_lb bash "$lb/.kitchen-setup/box/box.sh" moyn-dev/foo issues 12 https://proxy.test 3773 2>&1; echo "rc=$?")
exact "a Launch for a GitHub Enterprise host exits 0" "rc=0" tail -1 <<<"$enterprise"
check "git asks box/bin/git-credential-kitchen for that host's token too" "!'$lb/.kitchen-setup/box/bin/git-credential-kitchen'" git config -f "$lb/.gitconfig" --get-all credential.https://github.example.test.helper
exact "with the repository's path" "true" git config -f "$lb/.gitconfig" credential.https://github.example.test.useHttpPath
on_lb bash "$lb/.kitchen-setup/box/bin/gh" auth status
check "gh gets the token under the name it reads for another host" "gh auth status with gho_ENT, for another host gho_ENT" cat "$lb/calls"
t3_masks
none=$(launch -)
check "a Launch without a model proxy skips the proxy step" "$(printf -- '-- proxy: none, Claude Code, Codex and agy sign in on their own\n   skipped')" echo "$none"
exact "a Launch without a model proxy takes the proxy out of Codex" "0" grep -c "proxy" "$lb/.codex/config.toml"
check "and leaves the marketplaces Codex wrote" "[marketplaces.pstack-claude]" cat "$lb/.codex/config.toml"
check "and takes the Gemini provider out of agy's settings, which holds nothing else" "no" sh -c "test -e $lb/.gemini/antigravity-cli/settings.json || echo no"
exact "and the keys out of agent.env" "0" grep -c GEMINI "$lb/.kitchen-setup/agent.env"
exact "a Launch without a model proxy leaves agent.env empty" "0" wc -c < "$lb/.kitchen-setup/agent.env"
check "a Launch without a model proxy still ends well" "rc=0" echo "$none"
exact "a Launch without a model proxy takes Antigravity out of T3, also with T3's mask in place of the key" "null" jq .providerInstances.antigravity "$t3"
check "and forgets the key it handed T3" "no" sh -c "test -e $lb/.kitchen-setup/t3-antigravity-key || echo no"
check "and keeps T3's other settings" "dark" jq -r .theme "$t3"
check "and the person's own instances" "codex" jq -r .providerInstances.mine.driver "$t3"
exact "and T3 still takes the links of a Workstation" "true" jq .linkedEnvironmentsEnabled "$t3"
none=$(launch -)
check "a second Launch without a model proxy is skipped too" "$(printf -- '-- proxy: none, Claude Code, Codex and agy sign in on their own\n   skipped')" echo "$none"
# Codex's own provider and agy's own settings, which the proxy step merges with.
mkdir -p "$lb/.gemini/antigravity-cli"
printf 'not json {\n' > "$lb/.gemini/antigravity-cli/settings.json"
printf 'not json {\n' > "$t3"
printf 'model_provider = "openai"\nmodel = "x"\n\n[marketplaces.keep]\nsource = "k"\n\n[profiles.p]\nmodel_provider = "proxy"\n' > "$lb/.codex/config.toml"
merged=$(launch https://proxy.test)
check "a settings file of agy that is no JSON is a line of the Launch" "!! $lb/.gemini/antigravity-cli/settings.json is not a JSON object, so it is left alone" echo "$merged"
check "the Launch goes on after it" "-- shells: " echo "$merged"
check "and ends well" "rc=0" echo "$merged"
check "the file is as it was" "not json {" cat "$lb/.gemini/antigravity-cli/settings.json"
check "T3's settings that are no JSON are a line of the Launch" "!! $t3 is not a JSON object, so it is left alone and T3 offers no Antigravity" echo "$merged"
check "and a line for the linked environments flag" "!! $t3 is not a JSON object, so it is left alone and T3 takes no Workstation link until it is fixed" echo "$merged"
check "and stay as they were" "not json {" cat "$t3"
exact "Codex has one top-level model_provider, the proxy's" "model_provider=\"proxy\"" sh -c "awk '/^\\[/ { exit } /^model_provider/' '$lb/.codex/config.toml' | tr -d ' '"
exact "the user's model_provider = openai is gone" "0" grep -c '"openai"' "$lb/.codex/config.toml"
exact "a profile's model_provider stays" "1" sh -c "sed -n '/^\\[profiles.p\\]/,\$p' '$lb/.codex/config.toml' | grep -c 'model_provider = \"proxy\"'"
exact "the proxy's table is there once" "1" grep -c '^\[model_providers.proxy\]' "$lb/.codex/config.toml"
check "the user's other tables and keys stay" 'model = "x"' cat "$lb/.codex/config.toml"
check "the user's marketplace stays" "[marketplaces.keep]" cat "$lb/.codex/config.toml"
codex_sum=$(cksum < "$lb/.codex/config.toml")
merged=$(launch https://proxy.test)
exact "a second Launch changes nothing in Codex's file" "$(tr -d ' ' <<<"$codex_sum")" sh -c "cksum < '$lb/.codex/config.toml' | tr -d ' '"
none=$(launch -)
check "a Launch without a proxy takes out the proxy's key and table" "0" grep -c 'model_provider = "proxy"$' <(sed '/^\[profiles/,$d' "$lb/.codex/config.toml")
exact "and the proxy's table" "0" grep -c '^\[model_providers.proxy\]' "$lb/.codex/config.toml"
exact "but not a profile's own model_provider" "1" grep -c '^model_provider = "proxy"' "$lb/.codex/config.toml"
check "and the user's marketplace" "[marketplaces.keep]" cat "$lb/.codex/config.toml"
rm -f "$lb/.gemini/antigravity-cli/settings.json" "$lb/.codex/config.toml"
printf '{"providerInstances": {"antigravity": {"driver": "antigravity", "enabled": true, "config": {"authMethod": "oauth-personal"}}}}\n' > "$t3"
repo=$(printf 'GH_TOKEN=gho_LAUNCH\n' | on_lb bash "$lb/.kitchen-setup/box/box.sh" secrets &&
  on_lb bash "$lb/.kitchen-setup/box/box.sh" moyn-dev/foo repo - - 3773 2>&1; echo "rc=$?")
exact "a Launch for the repo starts no thread" "0" grep -c '^-- thread' <<<"$repo"
check "a Launch for the repo ends after the project" "rc=0" echo "$repo"
# The launcher's first thread (#438): the Launch sends thread/ beside the Box files.
mkdir -p "$lb/.kitchen-setup/thread"
printf -- '- Build the sessions explorer\n' > "$lb/.kitchen-setup/thread/message"
printf 'Sessions' > "$lb/.kitchen-setup/thread/title"
printf 'codex' > "$lb/.kitchen-setup/thread/provider"
printf 'gpt-5.5' > "$lb/.kitchen-setup/thread/model"
starts=$(grep -c "thread start" "$lb/calls")
repo=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" moyn-dev/foo repo - - 3773 2>&1; echo "rc=$?")
check "a Launch for the repo with a message starts that thread" "-- thread: Sessions, for an agent to read the launcher's message" echo "$repo"
check "with the message, the launcher's title and model" "t3 thread start . - Build the sessions explorer" cat "$lb/calls"
check "and the launcher's title and model" "--title Sessions --provider codex --model gpt-5.5" cat "$lb/calls"
check "and ends with that thread's path" "Thread path: /threads/th-2" echo "$repo"
repo=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" moyn-dev/foo repo - - 3773 2>&1; echo "rc=$?")
check "a second Launch keeps the launcher's thread" "thread Sessions exists" echo "$repo"
exact "and does not warn: the message was started before" "0" grep -c "^!! the launcher's message" <<<"$repo"
exact "and starts none" "$((starts + 1))" grep -c "thread start" "$lb/calls"
rm "$lb/.kitchen-setup/thread/title" "$lb/.kitchen-setup/thread/started"
issue=$(launch -)
check "an issue's thread with a message but no title is titled as the default one, so a rerun keeps it" "thread #12 exists" echo "$issue"
check "and the Launch says the message started no thread" "!! the launcher's message started no thread: a thread titled #12 exists" echo "$issue"
exact "and starts none" "$((starts + 1))" grep -c "thread start" "$lb/calls"
rm -r "$lb/.kitchen-setup/thread"
# A read-only Box (#407): the Launch sends GH_PUSH=0 when the Box's token cannot push to its repository. Without
# GH_FORK or GH_FORK_FIRST (#458) its way out is a patch.
read_only_launch() { # read_only_launch <issue> <extra secret lines>: a read-only Launch of moyn-dev/foo#<issue>
  printf 'PROXY_API_KEY=pk\nGH_TOKEN=ghs_LAUNCH\nGH_PUSH=0\nGH_GIT_NAME=t\nGH_GIT_EMAIL=t@t\n%s' "$2" |
    on_lb bash "$lb/.kitchen-setup/box/box.sh" secrets &&
    on_lb bash "$lb/.kitchen-setup/box/box.sh" moyn-dev/foo issues "$1" - 3773 2>&1
  echo "rc=$?"
}
ro=$(read_only_launch 13 '')
check "a read-only Launch ends well" "rc=0" tail -1 <<<"$ro"
exact "and has no step fork" "0" grep -c "^-- fork:" <<<"$ro"
for f in .claude/CLAUDE.md .codex/AGENTS.md; do
  check "a read-only Box's $f says so, for its repository" "$(printf '## This Box is read-only\n\nThis Box can read moyn-dev/foo but cannot push to it')" cat "$lb/$f"
  check "and names the patch" "Hand the change to the person as a patch that they apply where they can push: \`git format-patch origin/HEAD..\`" cat "$lb/$f"
  exact "and no fork" "0" grep -ci "fork" "$lb/$f"
  exact "and keeps no placeholder" "0" grep -c "OWNER/REPO\|FORK_\|GITHUB_HOST\|BASE_BRANCH" "$lb/$f"
  exact "inside the Launch's section" "1" sh -c "sed -n '/kitchen-box: begin/,/kitchen-box: end/p' '$lb/$f' | grep -c '^## This Box is read-only'"
done
check "a read-only Box's first thread opens with it" "t3 thread start . This Box can read moyn-dev/foo but cannot push to it: hand over a change as a patch, as the section \"This Box is read-only\" of your instructions says." cat "$lb/calls"
check "before the default prompt" "$(printf 'of your instructions says.\n\nplease read issue 13')" cat "$lb/calls"
exact "and gh repo fork is advice no more" "0" sh -c "cat '$lb/.claude/CLAUDE.md' images/box/read-only*.md | grep -c 'gh repo fork'"
# GH_FORK: the launcher's fork the Box's token can push to.
ro=$(read_only_launch 14 'GH_FORK=lena/foo
')
check "a read-only Launch with a fork ends well" "rc=0" tail -1 <<<"$ro"
check "and adds the remote fork" "-- fork: the remote fork of $lb/foo is lena/foo" echo "$ro"
check "which is the launcher's fork" "https://github.com/lena/foo.git" git -C "$lb/foo" config remote.fork.url
check "its instructions say to push there" "Push the branch to lena/foo, the launcher's fork of moyn-dev/foo, which is this repository's git remote \`fork\`" cat "$lb/.claude/CLAUDE.md"
check "and give the person the compare link" "https://github.com/moyn-dev/foo/compare/main...lena:<branch>?expand=1" cat "$lb/.codex/AGENTS.md"
check "with the patch as the fallback" "Hand the change to the person as a patch" cat "$lb/.claude/CLAUDE.md"
exact "and keep no placeholder" "0" grep -c "OWNER/REPO\|FORK_\|GITHUB_HOST\|BASE_BRANCH" "$lb/.claude/CLAUDE.md"
check "its first thread opens with the fork" "This Box can read moyn-dev/foo but cannot push to it: push a change to the fork lena/foo and give the person the link that opens its pull request, as" cat "$lb/calls"
ro=$(read_only_launch 14 'GH_FORK=lena/foo
')
check "a second Launch with the fork ends well" "rc=0" tail -1 <<<"$ro"
check "and keeps the remote as it is" "$(printf -- '-- fork: the remote fork of %s is lena/foo\n   already' "$lb/foo")" echo "$ro"
exact "with one remote fork" "1" sh -c "git -C '$lb/foo' remote | grep -c '^fork$'"
ro=$(read_only_launch 14 'GH_FORK=lena/foo-renamed
GH_HOST=ghe.test
')
check "a fork under a new name moves the remote" "https://ghe.test/lena/foo-renamed.git" git -C "$lb/foo" config remote.fork.url
check "and the link takes the Enterprise host" "https://ghe.test/moyn-dev/foo/compare/main...lena:<branch>?expand=1" cat "$lb/.claude/CLAUDE.md"
# GH_FORK_FIRST: the App is on the launcher's account, which has no fork yet.
ro=$(read_only_launch 15 'GH_FORK_FIRST=1
')
check "a read-only Launch that asks for a fork first ends well" "rc=0" tail -1 <<<"$ro"
check "its instructions give the fork link" "\`https://github.com/moyn-dev/foo/fork\`" cat "$lb/.claude/CLAUDE.md"
check "and say the next Launch gives the fork" "the next Launch gives this Box the fork as the git remote \`fork\`" cat "$lb/.claude/CLAUDE.md"
check "and use a patch until then" "Hand the change to the person as a patch" cat "$lb/.claude/CLAUDE.md"
check "its first thread asks for the fork" "This Box can read moyn-dev/foo but cannot push to it: ask the person to fork it on GitHub, and hand over a change as a patch until then, as" cat "$lb/calls"
exact "and says nothing of installing the App" "0" grep -c "install the Kitchen's GitHub App" "$lb/.claude/CLAUDE.md"
# GH_APP_INSTALL_URL (#407): installing the Kitchen's App would let the next Launch's Box push.
ro=$(read_only_launch 16 'GH_APP_INSTALL_URL=https://github.com/apps/kitchen-acme/installations/new
')
check "a read-only Launch with the App's install link ends well" "rc=0" tail -1 <<<"$ro"
for f in .claude/CLAUDE.md .codex/AGENTS.md; do
  check "its $f says where to install the App, before the patch" "$(printf "Tell the person that they can install the Kitchen's GitHub App at https://github.com/apps/kitchen-acme/installations/new and launch this Box again: on\nmoyn-dev if they can push to moyn-dev/foo, which lets this Box push there, else on their own account, which lets it\npush to their fork of moyn-dev/foo.\n\nHand the change to the person as a patch")" cat "$lb/$f"
  exact "and keeps no placeholder" "0" grep -c "OWNER\|INSTALL_URL" "$lb/$f"
done
git -C "$lb/foo" remote remove fork
writable=$(launch -)
check "a Box that can push again ends well" "rc=0" tail -1 <<<"$writable"
exact "and its instructions say nothing of read-only" "0" grep -c "read-only" "$lb/.claude/CLAUDE.md"
check "and the user's own line stays first" "my own line" head -1 "$lb/.claude/CLAUDE.md"
check "a Launch without a proxy leaves an Antigravity instance the person changed" "oauth-personal" jq -r .providerInstances.antigravity.config.authMethod "$t3"
check "the pairing prints T3's links" "$(printf 'Pairing URL: http://box.test:3773/pair#token=T\nApp link: t3code://pair?x')" on_lb bash "$lb/.kitchen-setup/box/box.sh" pair
check "the pairing is labelled for the Kitchen" 't3 pair --ttl 15m --label Kitchen launch' cat "$lb/calls"
exact "a pairing prints no router line" "0" grep -c "^Router: " <<<"$(on_lb bash "$lb/.kitchen-setup/box/box.sh" pair)"
paired=$(on_lb env T3_PAIR_FAILS=1 bash "$lb/.kitchen-setup/box/box.sh" pair 2>&1; echo "rc=$?")
check "a failed pairing says so on a line of its own and exits with T3's code" "$(printf '!! t3 pair failed (exit 7)\nrc=7')" echo "$paired"
# The contract in images/box/README.md names the same commands the build and the test run.
send=$(grep -o "'mkdir -p ~/.kitchen-setup && rm -rf[^']*'" scripts/box-image.sh)
check "the README sends the files as the image build does" "sc connect <machine> -- $send" cat images/box/README.md
order=${steps#-- }
check "the README lists the steps of the main form in order" "${order// -- /\`, \`}" tr '\n' ' ' < images/box/README.md
# box.sh generalize, before a Box is saved as a Repository image: after a Launch with a proxy, the agents and shells
# have used the Box, and generalize leaves nothing of that Launch or its launcher.
launch https://proxy.test >/dev/null
check "a Launch writes the Box's repository, whose owner a bare name in a grant's ask is in" "moyn-dev/foo" cat "$lb/.kitchen-setup/repository"
mkdir -p "$lb/.claude/projects/foo" "$lb/.claude/todos" "$lb/.claude/shell-snapshots" "$lb/.claude/statsig" \
  "$lb/.codex/sessions/2026" "$lb/.codex/log" "$lb/.t3/runtime/versions" "$lb/.config/gh" "$lb/.docker" \
  "$lb/.config/incus/servercerts"
for f in .claude/projects/foo/s.jsonl .claude/history.jsonl .claude/todos/t.json .claude/shell-snapshots/s.sh \
  .claude/statsig/s .claude.json .claude/.credentials.json .codex/sessions/2026/s.jsonl .codex/history.jsonl \
  .codex/log/codex.log .codex/auth.json .codex/state_5.sqlite .bash_history .zsh_history .python_history \
  .node_repl_history .lesshst .config/gh/hosts.yml .t3/runtime/versions/v .kitchen-setup/github-refresh \
  .kitchen-setup/.env .kitchen-setup/ghcr-login .kitchen-setup/env.new .kitchen-setup/github-renewal .kitchen-setup/jot-token \
  .config/incus/client.crt .config/incus/client.key .config/incus/config.yml .config/incus/servercerts/other.crt \
  .sc-secrets; do
  echo secret > "$lb/$f"
done
mkdir -p "$lb/.kitchen-setup/github-grants" "$lb/.kitchen-setup/kitchen-mcp"
echo secret > "$lb/.kitchen-setup/kitchen-mcp/connection.json"
touch "$lb/.kitchen-setup/kitchen-mcp/bridge.py"
echo secret > "$lb/.kitchen-setup/github-grants/moyn-dev__studio-next"
cp "$lb/.kitchen-setup/env" "$lb/.kitchen-setup/kitchen-setup.toml"
printf '\n[marketplaces.keep]\nsource = "k"\n' >> "$lb/.codex/config.toml"
printf '{"auths":{"quay.io":{"auth":"cTpy"}},"credsStore":"pass","credHelpers":{"ghcr.io":"kitchen"}}\n' > "$lb/.docker/config.json"
jq '. + {"theme": "mine"}' "$lb/.gemini/antigravity-cli/settings.json" > "$lb/agy.new" && mv "$lb/agy.new" "$lb/.gemini/antigravity-cli/settings.json"
generalize() { on_lb bash "$lb/.kitchen-setup/box/box.sh" generalize 2>&1; echo "rc=$?"; }
# A choice of sc-skills is the launcher's, not the image's.
echo '{"ponytail": "off"}' > "$lb/.kitchen-setup/packs.json"
# An agent's shell, inside T3's tree (#488): the stop would end it.
cp "$lb/cgroup" "$lb/cgroup.outside"
echo "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-t3code.slice/app-t3code-agents.slice/t3code-claude-1.scope" > "$lb/cgroup"
calls_before=$(wc -l < "$lb/calls")
gen=$(generalize)
mv "$lb/cgroup.outside" "$lb/cgroup"
exact "generalize from inside T3 prints one line" "1" grep -c . <<<"${gen%rc=*}"
check "which refuses, and generalize exits 1" "$(printf '%s\nrc=1' "!! box.sh generalize stops T3, and this shell runs inside T3, so it would end with it: run it from a shell outside T3, such as sc connect")" echo "$gen"
exact "and stops, disables and removes nothing" "0enabledkept" sh -c "echo \$(tail -n +$((calls_before + 1)) '$lb/calls' | grep -c systemctl) \$(grep -qxF kitchen-t3.service '$lb/enabled' && echo enabled) \$(test -d '$lb/.t3/userdata' && echo kept)"
gen=$(generalize)
check "generalize from a shell outside T3 ends well" "rc=0" echo "$gen"
check "generalize stops T3 first and keeps it from starting at the image's first boot" "$(printf -- "-- t3: kitchen-t3-keep.target and kitchen-t3.service stopped and disabled, T3's userdata removed; its runtime stays\nkitchen-t3-keep.target kitchen-t3.service stopped and disabled")" echo "$gen"
check "it stops the keeper in the same job, so the keeper does not start T3 again" "systemctl --user -q disable --now kitchen-t3-keep.target kitchen-t3.service" cat "$lb/calls"
exact "T3's unit and its keeper are no longer enabled, nor running" "0" sh -c "cat '$lb/enabled' '$lb/active' | grep -c kitchen-t3"
check "generalize removes the managed Kitchen MCP entry" "codex mcp remove kitchen" cat "$lb/calls"
check "generalize names what it removed" "removed $lb/.kitchen-setup/github-renewal" echo "$gen"
check "generalize empties the journal, with sudo" "sudo -n journalctl --vacuum-time=1s" cat "$lb/calls"
# Every path a Launch, T3, the agents or the shells left that names the launcher or holds a secret.
left=''
for f in .kitchen-setup/.env .kitchen-setup/github-renewal .kitchen-setup/github-refresh \
  .kitchen-setup/jot-token .kitchen-setup/kitchen-mcp .kitchen-setup/t3-antigravity-key .kitchen-setup/ports-opened .kitchen-setup/t3.log .kitchen-setup/t3.log.1 \
  .kitchen-setup/ghcr-login .kitchen-setup/kitchen-setup.toml .kitchen-setup/env.new .kitchen-setup/github-token.lock \
  .kitchen-setup/github-grants .kitchen-setup/repository .kitchen-setup/packs.json .kitchen-setup/plugins.lock .t3/userdata .claude/projects .claude/history.jsonl .claude/todos .claude/shell-snapshots .claude/statsig \
  .claude.json .claude/.credentials.json .codex/sessions .codex/history.jsonl .codex/log .codex/auth.json \
  .codex/state_5.sqlite .bash_history .zsh_history .python_history .node_repl_history .lesshst .config/gh/hosts.yml \
  .config/incus .sc-secrets; do
  [ ! -e "$lb/$f" ] || left+=" $f"
done
exact "generalize leaves none of the Launch's secrets, records, sessions or histories" "" echo "$left"
check "nor the Incus client key an infra repository's setup wrote" "removed $lb/.config/incus" echo "$gen"
exact "env and agent.env stay for shell.sh, empty" "00" sh -c "echo \$(wc -c < '$lb/.kitchen-setup/env') \$(wc -c < '$lb/.kitchen-setup/agent.env')"
exact "nor the launcher's git name" "" git config -f "$lb/.gitconfig" user.name
exact "nor their git address" "" git config -f "$lb/.gitconfig" user.email
check "git still asks box/bin/git-credential-kitchen for the token" "!'$lb/.kitchen-setup/box/bin/git-credential-kitchen'" git config -f "$lb/.gitconfig" --get-all credential.https://github.com.helper
exact "nor the proxy in Codex's config, whose own tables stay" "01" sh -c "echo \$(grep -c proxy '$lb/.codex/config.toml') \$(grep -c '^\[marketplaces.keep\]' '$lb/.codex/config.toml')"
exact "nor the proxy in agy's settings, whose other keys stay" '{"theme":"mine"}' jq -c . "$lb/.gemini/antigravity-cli/settings.json"
exact "nor Docker's auths, whose credential helpers stay" '{"credsStore":"pass","credHelpers":{"ghcr.io":"kitchen"}}' jq -c . "$lb/.docker/config.json"
kept=''
for f in .kitchen-setup/box/box.sh .kitchen-setup/shell.sh .t3/runtime/versions/v .claude/plugins/installed_plugins.json \
  .claude/skills/sandcastle/SKILL.md .claude/CLAUDE.md .claude/pstack-models.md .codex/AGENTS.md .codex/pstack-models.md \
  .codex/skills/sandcastle/SKILL.md .kitchen-setup/marketplaces/ponytail-v5.4.1 .config/ponytail/config.json \
  .claude/skills/full-send/SKILL.md .codex/skills/full-send/.kitchen-skill .config/systemd/user/kitchen-t3.service .config/systemd/user/kitchen-t3-keep.target foo/.git; do
  [ -e "$lb/$f" ] || kept+=" $f"
done
for d in .claude .codex .gemini/config; do
  for bs in $box_skills; do
    [ -e "$lb/$d/skills/$bs/SKILL.md" ] || kept+=" $d/skills/$bs/SKILL.md"
  done
done
exact "generalize keeps the setup: box, shell.sh, T3's runtime, plugins, skills, instructions, the clone" "" echo "$kept"
again=$(generalize)
exact "a second generalize finds every step already" "77" echo "$(grep -c '^-- ' <<<"$again") $(grep -cE '^   already [0-9]+s$' <<<"$again")"
exact "and removes nothing" "0" grep -c '^removed ' <<<"$again"
# A Box whose Launch was before the keeper: systemctl would stop nothing if it named the keeper without its file.
mv "$lb/.config/systemd/user/kitchen-t3-keep.target" "$lb/keep.off"
echo kitchen-t3.service > "$lb/enabled"
generalize >/dev/null
exact "on a Box without the keeper, generalize stops the unit alone" "systemctl--user-qdisable--nowkitchen-t3.service" sh -c "grep '^systemctl --user -q disable' '$lb/calls' | tail -1"
mv "$lb/keep.off" "$lb/.config/systemd/user/kitchen-t3-keep.target"
# An image must not keep a journal with what a program printed: a journal generalize cannot empty fails it, and the
# bake then saves no image.
touch "$lb/journal-fails"
gen=$(generalize)
check "a journal that journalctl cannot vacuum fails generalize" "$(printf -- '!! journalctl could not rotate or vacuum the journal\n   failed')" echo "$gen"
check "and generalize exits non-zero" "rc=1" echo "$gen"
rm "$lb/journal-fails"
touch "$lb/sudo-asks"
gen=$(generalize)
check "a journal sudo cannot reach without a password fails generalize" "$(printf -- '!! sudo asks for a password here, so the journal cannot be emptied\n   failed')" echo "$gen"
check "and generalize exits non-zero then too" "rc=1" echo "$gen"
rm "$lb/sudo-asks"
exact "generalize removes the browser's log and keeps its note" "kept" sh -c "test ! -e '$lb/.kitchen-setup/browser.log' && test -e '$lb/.kitchen-setup/browser-ready' && echo kept"
# T3's browser setup in the background may be in the middle of apt: generalize waits, and fails when it does not end.
echo kitchen-browser.service >> "$lb/active"
gen=$(generalize)
check "generalize waits for T3's browser setup, and fails when it does not end" "$(printf '%s\n%s' "waiting for T3's browser setup, kitchen-browser.service, to end" "!! kitchen-browser.service still runs after 10 minutes: an image now could hold a half-done apt")" echo "$gen"
check "so the bake saves no image" "rc=1" echo "$gen"
sed -i '/^kitchen-browser.service$/d' "$lb/active"
# The image build (box.sh tools): each plugin at its pin, in a home that has none, and the next Launch moves off the pin.
rm -rf "$lb/.claude/plugins" "$lb/.claude/pstack-models.md" "$lb/.codex" "$lb/.kitchen-setup/plugins" "$lb/.gemini/config"
calls_before=$(wc -l < "$lb/calls")
image=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
check "the image build installs pstack in Claude Code at its pin" "claude: pstack none → 0.9.188" plugins_of "$image"
check "and in Codex" "codex: pstack none → 0.9.188" plugins_of "$image"
check "and in agy" "agy: pstack none → 0.9.188" plugins_of "$image"
check "and mattpocock-skills at its pin" "codex: mattpocock-skills none → 1.3.2" plugins_of "$image"
check "and tstack at its pinned commit, not the head of main" "codex: tstack none → ${ts1:0:7}" plugins_of "$image"
check "in agy too" "agy: tstack none → ${ts1:0:7}" plugins_of "$image"
check "agy's full-send is the pinned one" "one" cat "$lb/.gemini/config/skills/full-send/SKILL.md"
check "Codex's full-send is the pinned one" "one" cat "$lb/.codex/skills/full-send/SKILL.md"
check "the plugins come after the check of the tools" "$(printf -- '-- check: ')" echo "$image"
check "and the build ends well" "rc=0" echo "$image"
check "Claude Code's marketplace is pinned to the release's tag" "claude plugin marketplace add michael-denyer/pstack-claude#v0.9.188" tail -n +"$((calls_before + 1))" "$lb/calls"
check "Codex's too" "codex plugin marketplace add michael-denyer/pstack-claude --ref v0.9.188" tail -n +"$((calls_before + 1))" "$lb/calls"
check "pstack for agy is the package at the pin" "npx -y open-pstack@0.9.188 --only agy" tail -n +"$((calls_before + 1))" "$lb/calls"
check "mattpocock-skills for agy is a clone at the pin" "agy installed mattpocock-skills 1.3.2" tail -n +"$((calls_before + 1))" "$lb/calls"
check "pstack's roles are on the session's model in the image" "judgment and prose: inherit-parent" cat "$lb/.claude/pstack-models.md"
image=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
check "a second build finds the plugins at their pins" "$(printf -- "-- plugins: box/plugins.toml's plugins at their pins, for the agents on this Box\n   already")" echo "$image"
calls_before=$(wc -l < "$lb/calls")
moved=$(launch https://proxy.test)
check "a Launch moves a pinned Claude Code to the newest release" "claude: pstack 0.9.188 → 0.9.191" plugins_of "$moved"
check "by moving the marketplace to the newest tag" "claude plugin marketplace add michael-denyer/pstack-claude#v0.9.191" tail -n +"$((calls_before + 1))" "$lb/calls"
exact "Codex's marketplaces are on the newest tag too" "2" grep -c '^ref = "v' "$lb/.codex/config.toml"
check "agy's pinned plugin moves too" "agy: mattpocock-skills 1.3.2 → 1.3.4" plugins_of "$moved"
check "and tstack to the head of main" "codex: tstack ${ts1:0:7} → ${ts2:0:7}" plugins_of "$moved"
check "in agy too" "agy: tstack ${ts1:0:7} → ${ts2:0:7}" plugins_of "$moved"
# The git cache at a Launch: gh's git clone goes through box/bin/git, which takes the mirror.
exact "a Launch without KITCHEN_GIT_CACHE clones as before" "1" grep -cxF "gh repo clone moyn-dev/foo $lb/foo" "$lb/calls"
rm -rf "$lb/foo"
# git, after box/bin/git on the Launch's PATH: notes every clone in git-clones.
stub git "case \" \$* \" in *' clone '*) echo \"git \$*\" >> \"\$HOME/git-clones\" ;; esac
exec $(printf %q "$real_git") \"\$@\""
cached=$(printf 'PROXY_API_KEY=pk\nGH_TOKEN=ghs_LAUNCH\nGH_GIT_NAME=t\nGH_GIT_EMAIL=t@t\nKITCHEN_GIT_CACHE=1\nKITCHEN_GIT_CACHE_DIR=%s\n' "$lb/workspace-git" |
  on_lb bash "$lb/.kitchen-setup/box/box.sh" secrets &&
  on_lb bash "$lb/.kitchen-setup/box/box.sh" moyn-dev/foo issues 12 https://proxy.test 3773 2>&1
  echo "rc=$?")
exact "a Launch with KITCHEN_GIT_CACHE=1 exits 0" "rc=0" tail -1 <<<"$cached"
check "and gh clones the repo as before" "gh repo clone moyn-dev/foo $lb/foo" tail -n 30 "$lb/calls"
check "where git clones it with the Launch Project's mirror as its reference" "git -c credential.helper= clone --reference-if-able $lb/workspace-git/github.com/moyn-dev/foo.git --dissociate -q https://github.com/moyn-dev/foo.git $lb/foo" cat "$lb/git-clones"
check "the clone is on the issue's branch" "issues/12" git -C "$lb/foo" rev-parse --abbrev-ref HEAD
exact "and does not depend on the mirror" "0" sh -c "ls '$lb/foo/.git/objects/info/alternates' 2>/dev/null | wc -l"
rm "$lb/stub/git"
rm -rf "$lb/.claude/plugins" "$lb/.codex" "$lb/.kitchen-setup/plugins"
touch "$lb/plugins-down"
image=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
rm "$lb/plugins-down"
check "a build whose plugins do not install says so" "!! claude plugin marketplace add michael-denyer/pstack-claude#v0.9.188 failed" echo "$image"
check "and fails" "$(printf 'box.sh: a plugin did not install (above)\nrc=1')" echo "$image"
mkdir -p "$lb/.docker"
echo '{"auths":{"ghcr.io":{"auth":"eDp5"},"quay.io":{"auth":"cTpy"}},"credsStore":"pass"}' > "$lb/.docker/config.json"
tools=$(rm "$lb/.kitchen-setup/env"; on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
helper=$lb/.kitchen-setup/box/bin/docker-credential-kitchen
: > "$lb/.kitchen-setup/env"
exact "Docker asks the Box's helper for ghcr.io, and the file's other keys stay" '{"auths":{"quay.io":{"auth":"cTpy"}},"credsStore":"pass","credHelpers":{"ghcr.io":"kitchen"}}' jq -c . "$lb/.docker/config.json"
check "the helper is linked where Docker finds it without box/bin on PATH" "sudo ln -sfn $lb/.kitchen-setup/box/bin/docker-credential-kitchen /usr/local/bin/docker-credential-kitchen" cat "$lb/calls"
exact "a docker login Docker kept in the file moves into the helper and still wins" '{"ServerURL":"ghcr.io","Username":"x","Secret":"y"}' on_lb bash -c "printf ghcr.io | '$helper' get"
printf 'GHCR_PULL_USER=moyn-pull\nGHCR_PULL_TOKEN=ghp_PULL\n' > "$lb/.kitchen-setup/env"
exact "a login wins over the Kitchen's pull token" '{"ServerURL":"ghcr.io","Username":"x","Secret":"y"}' on_lb bash -c "printf ghcr.io | '$helper' get"
on_lb bash -c "echo ghcr.io | '$helper' erase"
exact "after docker logout the helper hands out the Kitchen's pull token" '{"ServerURL":"ghcr.io","Username":"moyn-pull","Secret":"ghp_PULL"}' on_lb bash -c "printf ghcr.io | '$helper' get"
on_lb bash -c "echo '{\"ServerURL\":\"ghcr.io\",\"Username\":\"me\",\"Secret\":\"ghp_MINE\"}' | '$helper' store"
check "docker login keeps its login in the helper, readable by the user alone" "600 me" on_lb bash -c "stat -c %a '$lb/.kitchen-setup/ghcr-login' | tr '\n' ' '; '$helper' list | jq -r '.[\"ghcr.io\"]'"
on_lb bash -c "echo ghcr.io | '$helper' erase"
: > "$lb/.kitchen-setup/env"
check "without a login or a pull token Docker pulls without credentials" "credentials not found in native keychain" on_lb bash -c "printf ghcr.io | '$helper' get"
check "box.sh tools needs no secrets" "rc=0" echo "$tools"
check "box.sh tools ends on the check of every pinned tool" "-- check: git curl jq make python3 mise gh claude codex agy node t3 msb jot docker incus sc sc-adm op herdr" echo "$tools"
if [ -n "$real_sshd" ]; then
  # A Box launched by an earlier version has the exempt list in the drop-in. The same file is written again.
  echo "PerSourcePenaltyExemptList 10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,100.64.0.0/10,fc00::/7" > "$dropin"
  tools=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
  exact "a Box with the earlier drop-in gets this one in its place" "PerSourcePenaltiesnoauth:0" cat "$dropin"
  exact "and its sshd is reloaded" "2" grep -c "try-reload-or-restart ssh" "$lb/calls"
  check "and it passes the check" "rc=0" echo "$tools"
  # A drop-in read before box.sh's sets the penalty first, and sshd keeps the first value.
  echo "PerSourcePenalties noauth:5" > "$lb/root/etc/ssh/sshd_config.d/05-other.conf"
  tools=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
  rm "$lb/root/etc/ssh/sshd_config.d/05-other.conf"
  check "an image whose sshd keeps the noauth penalty in effect fails the check" "$(printf 'box.sh: sshd penalises connections that never authenticate (noauth)\nrc=1')" echo "$tools"
  echo "PerSourcePenalties no" > "$lb/root/etc/ssh/sshd_config.d/05-other.conf"
  rm "$dropin"
  tools=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
  rm "$lb/root/etc/ssh/sshd_config.d/05-other.conf"
  check "an sshd with its penalties turned off needs no drop-in" "$(printf -- '%s\n   already' "$sshd_step")" echo "$tools"
  exact "and gets none" "0" sh -c "ls '$dropin' 2>/dev/null | wc -l"
  check "and passes the check" "rc=0" echo "$tools"
  touch "$dropin"
  rm "$dropin"
  echo "PermitRootLogin" > "$lb/root/etc/ssh/sshd_config.d/05-other.conf"
  tools=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
  rm "$lb/root/etc/ssh/sshd_config.d/05-other.conf"
  check "an sshd that refuses its configuration is left as it is, with that as the warning" "$(printf -- '%s\n!! sshd refuses its configuration, so it is left as it is: ' "$sshd_step")" echo "$tools"
  exact "the warning does not blame the option" "0" grep -c "refuses PerSourcePenalties" <<<"$tools"
  check "an sshd that refuses its configuration fails the image" "box.sh: sshd refuses its configuration" echo "$tools"
  check "and the image check exits 1" "rc=1" echo "$tools"
  exact "an sshd that refuses its configuration gets no drop-in" "0" sh -c "ls '$dropin' 2>/dev/null | wc -l"
fi
touch "$lb/sshd-old"
rm -f "$dropin"
old=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
rm "$lb/sshd-old"
check "an sshd older than the option is left as it is, with a warning" "$(printf -- '!! sshd refuses PerSourcePenalties noauth:0, so it is left as it is: command-line: line 0: Bad configuration option: PerSourcePenalties\n   skipped')" echo "$old"
exact "an sshd older than the option gets no drop-in" "0" sh -c "ls '$dropin' 2>/dev/null | wc -l"
check "an sshd without penalties passes the check" "rc=0" echo "$old"
# OpenSSH 9.8 to 10.2 print whole seconds, where later ones print 0.000000.
line='persourcepenalties crash:90 authfail:5 noauth:%s grace-exceeded:10 refuseconnection:10 max:600 min:15 max-sources4:65536 max-sources6:65536 overflow:permissive overflow6:permissive\n'
# shellcheck disable=SC2059 # line is the format
printf "$line" 0 > "$lb/sshd-line"
tools=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
check "an sshd that prints noauth:0 in whole seconds has the setting" "$(printf -- '%s\n   already' "$sshd_step")" echo "$tools"
check "and passes the check" "rc=0" echo "$tools"
for v in 1 10 0.5; do
  # shellcheck disable=SC2059
  printf "$line" "$v" > "$lb/sshd-line"
  tools=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
  check "an sshd that prints noauth:$v fails the check" "$(printf 'box.sh: sshd penalises connections that never authenticate (noauth)\nrc=1')" echo "$tools"
done
rm "$lb/sshd-line" "$dropin"
rm "$lb/stub/msb"
tools=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
check "a Box without a pinned tool fails the check" "$(printf 'box.sh: missing on this box: msb\nrc=1')" echo "$tools"
# A Launch with a tool bundle (#472, README.md "The tool bundle on a Box"): the step tools runs box/install-bundle.sh,
# played here by a script that notes its call, stops T3 as the installer does when tools change, and exits with
# $HOME/bundle-rc. The repo's setup task notes whether T3 ran while it did.
cp "$lb/.local/bin/mise" "$lb/mise.saved"
# The case before took msb away; a Launch needs every pinned command.
stub msb 'exit 0'
cat > "$lb/.local/bin/mise" <<'SH'
#!/usr/bin/env bash
case "$1 $2" in
  "which jot") [ "$PWD" = "$HOME" ] && echo "$HOME/stub/jot" ;;
  "ls --current") [ "$3" = --missing ] || echo "gh 2.106.0" ;;
  "tasks info") [ -e "$HOME/has-setup" ] || exit 1 ;;
  "run setup") if [ -s "$HOME/t3-down" ]; then t3=stopped; else t3=running; fi; echo "setup ran, T3 $t3" >> "$HOME/calls" ;;
  "install "*) echo "mise install in $PWD" >> "$HOME/calls" ;;
esac
exit 0
SH
mv "$lb/.kitchen-setup/box/install-bundle.sh" "$lb/install-bundle.saved"
# shellcheck disable=SC2016 # the stub expands them
printf '#!/usr/bin/env bash\necho "install-bundle $*" >> "$HOME/calls"\nrc=$(cat "$HOME/bundle-rc" 2>/dev/null || echo 0)\n[ "$rc" != 0 ] || echo 1 > "$HOME/t3-down"\nexit "$rc"\n' > "$lb/.kitchen-setup/box/install-bundle.sh"
mkdir -p "$lb/.kitchen-setup/tool-bundle"
echo '{"release": "v9.9.9", "linux_arch": "amd64"}' > "$lb/.kitchen-setup/tool-bundle/manifest.json"
touch "$lb/has-setup"
: > "$lb/calls"
: > "$lb/.kitchen-setup/env"
bundled=$(launch https://proxy.test)
check "a Launch with a tool bundle runs the same steps in the same order, the bundle first" "-- packages -- kvm -- docker -- dhcp -- sshd -- tools -- tools -- check -- github -- repo -- kitchen-setup.toml -- plugins -- setup -- proxy -- shells -- skill -- instructions -- compaction -- herdr -- t3 -- browser -- ports -- project" echo "$(grep -E '^-- [a-z0-9.-]+: ' <<<"$bundled" | cut -d: -f1 | xargs)"
check "its first step tools installs the bundle, on a Box without one" "-- tools: the tool bundle v9.9.9 for linux-amd64, offline, on a Box without one" echo "$bundled"
check "with the manifest the Launch sent" "install-bundle install $lb/.kitchen-setup/tool-bundle/manifest.json" cat "$lb/calls"
check "then each tool moves by mise, as on a Box without a bundle" "-- tools: box/mise.toml's tools at their latest releases, each on its own" echo "$bundled"
exact "and mise.run installs no mise" "0" grep -c 'mise.run' "$lb/calls"
check "the repo's own mise tools still install, in its clone" "mise install in $lb/foo" cat "$lb/calls"
check "the check runs as without a bundle" "-- check: git curl jq make python3 mise gh claude codex agy node t3 msb jot docker incus sc sc-adm op herdr" echo "$bundled"
exact "a Launch with a tool bundle exits 0" "rc=0" tail -1 <<<"$bundled"
order=$(grep -n -e '^install-bundle' -e '^gh repo clone' -e '^setup ran' -e 'restart kitchen-t3' "$lb/calls" | cut -d: -f2- | cut -c1-20 | xargs)
check "the bundle comes before the setup and T3's start, in that order" "install-bundle insta setup ran, T3 stoppe systemctl --user res" echo "$order"
check "the setup runs while T3 is stopped" "setup ran, T3 stopped" cat "$lb/calls"
echo 10 > "$lb/bundle-rc"
same=$(launch https://proxy.test)
check "a Box that has a bundle closes the step as already" "$(printf -- '-- tools: the tool bundle v9.9.9 for linux-amd64, offline, on a Box without one\n   already')" echo "$same"
echo 1 > "$lb/bundle-rc"
: > "$lb/calls"
broken=$(launch https://proxy.test)
check "a bundle that does not install is a line, naming the release" "$(printf -- "!! the tool bundle v9.9.9 did not install (above): mise installs the tools\n   failed")" echo "$broken"
exact "and the Launch goes on with mise, and ends well" "rc=0" tail -1 <<<"$broken"
exact "through the step github, the clone and the setup" "3" sh -c "printf '%s\n' \"\$1\" | grep -c -e '^-- github' -e '^-- repo' -e '^-- setup'" sh "$broken"
: > "$lb/calls"
image=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" tools 2>&1; echo "rc=$?")
check "box.sh tools, the image build, takes no bundle" "-- tools: box/mise.toml's tools at their latest releases, each on its own" echo "$image"
exact "and does not call the installer" "0" grep -c install-bundle "$lb/calls"
rm -rf "$lb/.kitchen-setup/tool-bundle" "$lb/bundle-rc" "$lb/has-setup"
mv "$lb/install-bundle.saved" "$lb/.kitchen-setup/box/install-bundle.sh"
mv "$lb/mise.saved" "$lb/.local/bin/mise"
# The latest release of every tool (#574, README.md "The tools"): images/boxtest/fake-mise plays mise against installs in
# the test's home, the step tools moves each tool from the version config.toml names to the one ~/.kitchen-setup/latest.tsv
# names, and T3 waits in t3-next until the step t3 moves it, with its userdata kept for a rollback.
cp "$lb/.local/bin/mise" "$lb/mise.saved"
cp images/boxtest/fake-mise "$lb/.local/bin/mise"
chmod +x "$lb/.local/bin/mise"
rm -f "$lb/.kitchen-setup/t3-next"
# A Box of the pins before: these versions installed, and config.toml naming them.
old_tools=(claude=2.1.336 codex=0.174.0 gh=2.106.0 github:moyn-dev/homebrew-jot=0.7.1 github:superradcompany/microsandbox=0.8.4
  github:google-antigravity/antigravity-cli=1.5.31 node=24.23.0 npm:t3=0.1.17 github:moyn-dev/sandcastle-incus=0.54.0
  aqua:1password/cli=2.43.0)
# op is signed by a key made for the test, which the test's box has as 1password.asc.
gk=$(mktemp -d)
GNUPGHOME=$gk gpg --batch -q --passphrase '' --quick-gen-key 'test signing <t@t>' ed25519 sign never 2>/dev/null
GNUPGHOME=$gk gpg --batch -q --armor --export > "$lb/.kitchen-setup/box/1password.asc"
mkdir -p "$lb/op-signed"
printf '#!/bin/sh\necho op\n' > "$lb/op-signed/op"
GNUPGHOME=$gk gpg --batch -q --detach-sign -o "$lb/op-signed/op.sig" "$lb/op-signed/op"
rm -rf "$gk"
for tv in "${old_tools[@]}" codex=0.170.0 codex=0.160.0; do on_lb bash -c "cd && '$lb/.local/bin/mise' install --quiet '${tv%=*}@${tv##*=}'"; done
python3 -c 'import json, sys
print("[tools]")
for a in sys.argv[1:]:
    k, v = a.rsplit("=", 1)
    print(json.dumps(k) + " = " + json.dumps(v))' "${old_tools[@]}" > "$lb/.config/mise/config.toml"
# latest <tool>=<version>... : the Kitchen's table, every other tool at the version the Box has.
latest() {
  python3 -c 'import sys
given = dict(a.rsplit("=", 1) for a in sys.argv[2:])
print("# the newest stable release of each tool, by the Kitchen")
for a in sys.argv[1].split():
    k, v = a.rsplit("=", 1)
    v = given.get(k, v)
    print(k + "\t" + v.replace(":", "\t") if v.startswith("-") else k + "\t" + v)' "${old_tools[*]} aqua:herdrdev/herdr=0.9.5" "$@" > "$lb/.kitchen-setup/latest.tsv"
}
cfg_has() { check "$1" "\"$2\" = \"$3\"" grep -F "\"$2\" = " "$lb/.config/mise/config.toml"; }
mkdir -p "$lb/.t3/userdata"
echo '{"serverVersion":"0.1.17"}' > "$lb/t3-runs"
latest codex=9.9.9
: > "$lb/calls"
moved=$(launch https://proxy.test)
check "a release newer than anything in the repository reaches the Box through latest.tsv alone" "codex 0.174.0 -> 9.9.9" echo "$moved"
cfg_has "and config.toml names it" codex 9.9.9
check "it is what the Box runs" "codex 9.9.9" on_lb bash -c "cd && \"\$('$lb/.local/bin/mise' where codex)/bin/codex\" --version"
check "it was checked by its own command, run from its install" "mise install codex@9.9.9" cat "$lb/calls"
check "a tool the Box lacks, herdr, is installed" "aqua:herdrdev/herdr none -> 0.9.5" echo "$moved"
check "config.toml keeps the options of box/mise.toml" '"github:google-antigravity/antigravity-cli" = { version = "1.5.31", rename_exe = "agy" }' cat "$lb/.config/mise/config.toml"
exact "of codex's installs, the one before and the new one stay; older ones go" "0.174.09.9.9" sh -c "ls '$lb/.local/share/mise/installs/codex' | xargs | tr -d ' '"
check "and the Launch says so" "removed codex 0.160.0" echo "$moved"
exact "a Launch that moves a tool ends well" "rc=0" tail -1 <<<"$moved"
again=$(launch https://proxy.test)
check "a second Launch with the same table changes no tool" "$(printf -- "-- tools: box/mise.toml's tools at their latest releases, each on its own\n   already")" echo "$again"
# An install a process runs from stays, and no command line is printed: it can hold a secret.
mkdir -p "$lb/proc/4242"
printf '%s\0%s\0' "$lb/.local/share/mise/installs/codex/0.174.0/bin/codex" "--token=SECRET-IN-ARGV" > "$lb/proc/4242/cmdline"
latest codex=9.9.10
inuse=$(launch https://proxy.test)
exact "an install a process runs from stays, beside the one before and the new one" "0.174.09.9.109.9.9" sh -c "ls '$lb/.local/share/mise/installs/codex' | xargs | tr -d ' '"
exact "and no command line is printed" "0" grep -c SECRET-IN-ARGV <<<"$inuse"
rm -rf "$lb/proc/4242"
# mise and the install scripts it runs see none of the Launch's secrets, only the token of the Box for GitHub.
touch "$lb/mise-env"
latest codex=9.9.10 github:superradcompany/microsandbox=0.8.5
LAUNCH_KEY=pk_SECRET_PROXY launch https://proxy.test >/dev/null
rm "$lb/mise-env"
# The calls that download the moved tool or run it: each block from its "-- mise install|exec" line to the next block,
# without the names bash itself sets.
mise_runs=$(awk '/^-- mise / { keep = ($3 == "install" || $3 == "exec") && /microsandbox@/ } keep && !/^(PWD|SHLVL|_)$/' "$lb/mise-env.log")
check "mise installs a moved tool" "-- mise install --quiet github:superradcompany/microsandbox@0.8.5" echo "$mise_runs"
check "and checks it from its install" "-- mise exec github:superradcompany/microsandbox@0.8.5 -- msb --version" echo "$mise_runs"
exact "no mise install or exec sees PROXY_API_KEY, GH_TOKEN or the Launch's other values" "0" grep -c -e '^PROXY_API_KEY$' -e '^GH_' <<<"$mise_runs"
check "the install gets the Box's token as MISE_GITHUB_TOKEN, and nothing more" "$(printf -- "-- mise install --quiet github:superradcompany/microsandbox@0.8.5\nHOME\nLANG\nMISE_GITHUB_TOKEN\nPATH\nUSER\ntoken: the Launch's")" echo "$mise_runs"
rm -f "$lb/mise-env.log"
# Lookups and downloads that fail keep the version the Box has, with a line, and the Launch ends well.
mkdir -p "$lb/download-fails" "$lb/answers-wrong"
touch "$lb/download-fails/gh@9.0.0" "$lb/answers-wrong/node@24.99.0"
latest "claude=-:GitHub did not answer" gh=9.0.0 node=24.99.0 github:moyn-dev/homebrew-jot=
sed -i '/homebrew-jot/d' "$lb/.kitchen-setup/latest.tsv"
failing=$(launch https://proxy.test)
check "a failed lookup keeps the version there, with a line" "!! claude: no release known (GitHub did not answer); keeps 2.1.336" echo "$failing"
check "a tool the table does not name too" "!! github:moyn-dev/homebrew-jot: no release known (the Kitchen's table of releases does not name it); keeps 0.7.1" echo "$failing"
check "a failed download keeps the version there, with a line" "!! gh: 9.0.0 did not install: mise ERROR failed to download gh@9.0.0: connection reset; keeps 2.106.0" echo "$failing"
check "a download whose command answers with another version is no update" "!! node: 24.99.0 answers node --version with v0.0.0; keeps 24.23.0" echo "$failing"
exact "and is removed" "0" sh -c "ls -d '$lb/.local/share/mise/installs/node/24.99.0' 2>/dev/null | wc -l"
cfg_has "config.toml keeps gh" gh 2.106.0
cfg_has "and node" node 24.23.0
exact "the Launch ends well" "rc=0" tail -1 <<<"$failing"
latest node=25.0.0
check "a release of another major line is not taken" "!! node: 25.0.0 is not of the line 24 of box/mise.toml; keeps 24.23.0" echo "$(launch https://proxy.test)"
cp "$lb/op-signed/op.sig" "$lb/op.sig.saved"
printf 'not a signature' > "$lb/op-signed/op.sig"
latest aqua:1password/cli=2.44.0
check "an op without 1Password's signature is no update" "!! aqua:1password/cli: 2.44.0 does not carry 1Password's signature (op.sig); keeps 2.43.0" echo "$(launch https://proxy.test)"
mv "$lb/op.sig.saved" "$lb/op-signed/op.sig"
check "an op with it is" "aqua:1password/cli 2.43.0 -> 2.44.0" echo "$(launch https://proxy.test)"
# Without latest.tsv, as at an image build, box.sh asks mise and 1Password itself.
rm "$lb/.kitchen-setup/latest.tsv"
mkdir -p "$lb/mise-latest"
echo 9.9.11 > "$lb/mise-latest/codex"
check "without latest.tsv box.sh looks the release up itself" "codex 9.9.10 -> 9.9.11" echo "$(launch https://proxy.test)"
check "and a tool mise knows no release of is a line" "!! claude: no release known (the lookup gave no version); keeps 2.1.336" echo "$(launch https://proxy.test)"
rm -rf "$lb/mise-latest"
# T3: a relaunch installs the newest beside the one that serves, and does not restart it.
touch "$lb/t3-follows"
mkdir -p "$lb/.t3/userdata"
echo "threads of 0.1.17" > "$lb/.t3/userdata/state.sqlite"
latest npm:t3=0.1.18 codex=9.9.11
restarts_before=$(t3_restarts)
plain=$(launch https://proxy.test)
check "a new T3 waits beside the one that serves" "npm:t3 0.1.18 installed beside 0.1.17, which serves" echo "$plain"
exact "named in t3-next" "0.1.18" cat "$lb/.kitchen-setup/t3-next"
cfg_has "config.toml still names the T3 that serves" npm:t3 0.1.17
check "the step t3 says which runs and which is installed" "T3 0.1.17 runs and 0.1.18 is installed: it runs from T3's next start, or from Update on the Kitchen's Dashboard" echo "$plain"
exact "a plain relaunch with T3 running does not restart it" "$restarts_before" t3_restarts
exact "and ends well" "rc=0" tail -1 <<<"$plain"
updated=$(update_t3 1)
check "Update T3 moves to it" "T3 0.1.18 answers; T3 0.1.17's userdata is kept in $lb/.t3/userdata.before-0.1.17 until the next update" echo "$updated"
cfg_has "config.toml names it" npm:t3 0.1.18
check "with the userdata as it was before, kept" "threads of 0.1.17" cat "$lb/.t3/userdata.before-0.1.17/state.sqlite"
exact "t3-next is gone" "0" sh -c "ls '$lb/.kitchen-setup/t3-next' 2>/dev/null | wc -l"
check "the unit and its keeper stopped in one job first" "systemctl --user stop kitchen-t3-keep.target kitchen-t3.service" cat "$lb/calls"
exact "and it ends well" "rc=0" tail -1 <<<"$updated"
# A new T3 that does not answer: the old one comes back, with its userdata whole.
latest npm:t3=0.1.19 codex=9.9.11
launch https://proxy.test >/dev/null
mkdir -p "$lb/t3-broken" "$lb/.t3/userdata/attachments"
touch "$lb/t3-broken/0.1.19"
echo "threads of 0.1.18" > "$lb/.t3/userdata/state.sqlite"
echo "a picture" > "$lb/.t3/userdata/attachments/a.png"
echo "wal of 0.1.18" > "$lb/.t3/userdata/state.sqlite-wal"
echo ended > "$lb/t3-unit"
back=$(update_t3 1)
rm -f "$lb/t3-unit" "$lb/t3-shows"
check "a T3 that does not start leaves the previous T3 running, and says so" "!! T3 0.1.19 did not answer (kitchen-t3.service is inactive: it ended): back on T3 0.1.18, with its threads as before the update" echo "$back"
cfg_has "config.toml names the previous T3" npm:t3 0.1.18
check "its threads are as before the update" "threads of 0.1.18" cat "$lb/.t3/userdata/state.sqlite"
check "and no -wal of the new T3 meets its database" "wal of 0.1.18" cat "$lb/.t3/userdata/state.sqlite-wal"
check "the new T3's userdata is kept aside" "wal of 0.1.19" cat "$lb/.t3/userdata.failed-0.1.19/state.sqlite-wal"
exact "the copy kept the attachments as hard links" "2" stat -c %h "$lb/.t3/userdata/attachments/a.png"
exact "the copy before the update went back in, and the one of the update before is gone" "0" sh -c "ls -d '$lb'/.t3/userdata.before-* 2>/dev/null | wc -l"
exact "the Launch ends well" "rc=0" tail -1 <<<"$back"
exact "the new T3 stays installed, in t3-next, for the next Update T3" "0.1.19" cat "$lb/.kitchen-setup/t3-next"
touch "$lb/t3-broken/0.1.18"
echo ended > "$lb/t3-unit"
neither=$(update_t3 1)
rm -f "$lb/t3-unit" "$lb/t3-shows" "$lb/t3-broken/0.1.18"
exact "when neither T3 answers the Launch exits 1" "rc=1" tail -1 <<<"$neither"
rm -f "$lb/t3-broken/0.1.19"
cfg_has "and config.toml names the T3 before" npm:t3 0.1.18
# A T3 that does not answer at a Launch moves to the one installed.
touch "$lb/t3-broken/0.1.18"
moved_down=$(launch https://proxy.test)
rm -f "$lb/t3-broken/0.1.18"
check "a T3 that does not answer moves to the one installed" "T3 does not answer, and 0.1.19 is installed: T3 starts on it" echo "$moved_down"
cfg_has "which serves" npm:t3 0.1.19
exact "and the Launch ends well" "rc=0" tail -1 <<<"$moved_down"
# Update T3 when the T3 that runs is not the one config.toml names: the one that ran on the userdata is the one to go
# back to, and every such update copies the userdata first.
echo "threads of 0.1.18, which runs" > "$lb/.t3/userdata/state.sqlite"
echo 0.1.18 > "$lb/t3-ran"
ran_other=$(update_t3 1)
check "Update T3 beside a T3 that runs and config.toml does not name copies the userdata of the one that runs" "T3 0.1.19 answers; T3 0.1.18's userdata is kept in $lb/.t3/userdata.before-0.1.18 until the next update" echo "$ran_other"
check "the copy is the userdata it ran on" "threads of 0.1.18, which runs" cat "$lb/.t3/userdata.before-0.1.18/state.sqlite"
cfg_has "and config.toml names the new T3" npm:t3 0.1.19
exact "and it ends well" "rc=0" tail -1 <<<"$ran_other"
echo "threads of 0.1.18, which runs" > "$lb/.t3/userdata/state.sqlite"
echo 0.1.18 > "$lb/t3-ran"
touch "$lb/t3-broken/0.1.19"
echo ended > "$lb/t3-unit"
ran_back=$(update_t3 1)
rm -f "$lb/t3-unit" "$lb/t3-shows" "$lb/t3-broken/0.1.19"
check "a new T3 that does not answer goes back to the T3 that ran, not to the one config.toml named" "!! T3 0.1.19 did not answer (kitchen-t3.service is inactive: it ended): back on T3 0.1.18, with its threads as before the update" echo "$ran_back"
cfg_has "config.toml names the T3 that ran" npm:t3 0.1.18
check "with its threads" "threads of 0.1.18, which runs" cat "$lb/.t3/userdata/state.sqlite"
exact "and the new T3 waits in t3-next for the next Update T3" "0.1.19" cat "$lb/.kitchen-setup/t3-next"
exact "the Launch ends well" "rc=0" tail -1 <<<"$ran_back"
# The same with a T3 in t3-next: config.toml names 0.1.18, 0.1.19 waits, and 0.1.17 still runs (a process runs from its
# install, so it stays installed).
on_lb bash -c "cd && '$lb/.local/bin/mise' install --quiet npm:t3@0.1.17"
mkdir -p "$lb/proc/4243"
printf '%s\0' "$lb/.local/share/mise/installs/npm-t3/0.1.17/bin/t3" > "$lb/proc/4243/cmdline"
echo "threads of 0.1.17, which runs" > "$lb/.t3/userdata/state.sqlite"
echo 0.1.17 > "$lb/t3-ran"
touch "$lb/t3-broken/0.1.19"
echo ended > "$lb/t3-unit"
next_back=$(update_t3 1)
rm -f "$lb/t3-unit" "$lb/t3-shows" "$lb/t3-broken/0.1.19"
rm -rf "$lb/proc/4243"
check "with a T3 in t3-next, a failed update goes back to the T3 that ran" "!! T3 0.1.19 did not answer (kitchen-t3.service is inactive: it ended): back on T3 0.1.17, with its threads as before the update" echo "$next_back"
cfg_has "and config.toml names it" npm:t3 0.1.17
check "with its threads" "threads of 0.1.17, which runs" cat "$lb/.t3/userdata/state.sqlite"
exact "the Launch ends well" "rc=0" tail -1 <<<"$next_back"
# A copy that fails leaves the old T3 running: started again with its keeper, its userdata untouched.
mkdir -p "$lb/.t3/userdata/locked"
echo secret > "$lb/.t3/userdata/locked/a"
chmod 000 "$lb/.t3/userdata/locked/a"
: > "$lb/calls"
no_copy=$(update_t3 1)
chmod 644 "$lb/.t3/userdata/locked/a"
rm -rf "$lb/.t3/userdata/locked"
check "a userdata that cannot be copied keeps the old T3, with a line" "!! T3 0.1.19: its data could not be copied (cp: cannot open '$lb/.t3/userdata/locked/a' for reading: Permission denied); T3 0.1.17 stays" echo "$no_copy"
check "which closes the step as failed" "$(printf -- "T3 0.1.17 stays\nT3 answers on http://%s:3773 (#12)\n   failed" "$(hostname -f)")" echo "$no_copy"
check "T3 and its keeper start again" "systemctl --user start kitchen-t3.service kitchen-t3-keep.target" cat "$lb/calls"
exact "T3 is active again" "1" grep -cx kitchen-t3.service "$lb/active"
cfg_has "config.toml names the old T3" npm:t3 0.1.17
exact "no half copy is left" "0" sh -c "ls -d '$lb'/.t3/userdata.before-* 2>/dev/null | wc -l"
exact "the new T3 waits in t3-next" "0.1.19" cat "$lb/.kitchen-setup/t3-next"
exact "and the Launch ends well" "rc=0" tail -1 <<<"$no_copy"
# A new Box, where no T3 has served, starts on the newest T3 at once.
mv "$lb/.t3/userdata" "$lb/userdata.saved"
latest npm:t3=0.1.20 codex=9.9.11
launch https://proxy.test >/dev/null
cfg_has "a Box where no T3 ever served starts on the newest" npm:t3 0.1.20
exact "with nothing waiting in t3-next" "0" sh -c "ls '$lb/.kitchen-setup/t3-next' 2>/dev/null | wc -l"
rm -rf "$lb/.t3/userdata"
mv "$lb/userdata.saved" "$lb/.t3/userdata"
rm -f "$lb/t3-follows"
# T3 starts from its real paths, and an agent it starts goes through its shim: a version moved after T3 started is what
# that agent runs. $HOME/t3-serve is the T3 the fake node runs.
cat > "$lb/t3-serve" <<'SH'
echo "T3 $1 serves"
sed -i 's/^"codex" = .*/"codex" = "9.9.10"/' "$HOME/.config/mise/config.toml"
echo "PATH ${PATH%%:/usr/bin*}"
codex --version
SH
mkdir -p "$lb/.local/share/mise/shims"
# shellcheck disable=SC2016 # the shim's own expansions
printf '#!/bin/sh\nexec "$(mise where codex)/bin/codex" "$@"\n' > "$lb/.local/share/mise/shims/codex"
chmod +x "$lb/.local/share/mise/shims/codex"
served=$(serve_t3)
rm -rf "$lb/.local/share/mise/shims"
check "T3 starts from the node and the T3 config.toml names" "T3 0.1.20 serves" echo "$served"
check "with box/bin and mise's shims first on its PATH, no tool's install" "PATH $lb/.kitchen-setup/box/bin:$lb/.local/bin:$lb/.local/share/mise/shims" echo "$served"
check "an agent T3 starts runs the version config.toml names when it starts" "codex 9.9.10" echo "$served"
# herdr: its config seeded once, its integrations beside the Launch's hooks and a person's own.
rm -rf "$lb/.config/herdr"
launch https://proxy.test >/dev/null
check "herdr's config is seeded from the platform's" "onboarding = false" cat "$lb/.config/herdr/config.toml"
check "herdr's integrations are installed for Claude Code, Codex and agy" "$(printf 'herdr integration install claude\nherdr integration install codex\nherdr integration install antigravity-cli')" cat "$lb/calls"
exact "with agy's config directory made first, which herdr's integration for agy needs" "1" sh -c "ls -d '$lb/.gemini/config' | wc -l"
echo 'theme = "mine"' > "$lb/.config/herdr/config.toml"
jq '.hooks.Stop += [{hooks: [{type: "command", command: "my-own-stop"}]}] | .model = "mine"' "$lb/.claude/settings.json" > "$lb/settings.new" && mv "$lb/settings.new" "$lb/.claude/settings.json"
herdr_second=$(launch https://proxy.test)
check "a second Launch changes nothing of herdr's" "$(printf -- '-- herdr: its config, and its integrations for Claude Code, Codex and agy\n   already')" echo "$herdr_second"
check "a person's own herdr config survives it" 'theme = "mine"' cat "$lb/.config/herdr/config.toml"
check "Claude Code keeps the Kitchen's compaction hook, herdr's hook once and the person's own" "1 1 1 mine" sh -c "jq -r '[([.hooks[][].hooks[].command] | map(select(endswith(\"/box/bin/compact-handoff\"))) | length), ([.hooks[][].hooks[].command] | map(select(contains(\"herdr-agent-state\"))) | length), ([.hooks[][].hooks[].command] | map(select(. == \"my-own-stop\")) | length), .model] | join(\" \")' '$lb/.claude/settings.json'"
check "Codex keeps the model proxy beside herdr's hooks" "[model_providers.proxy]" cat "$lb/.codex/config.toml"
mv "$lb/stub/herdr" "$lb/herdr.off"
check "a Box without herdr says so and goes on" "$(printf -- "!! herdr is not on this Box: the next Launch installs it again\n   skipped")" echo "$(launch https://proxy.test)"
mv "$lb/herdr.off" "$lb/stub/herdr"
rm -rf "$lb/.local/share/mise/installs" "$lb/.kitchen-setup/latest.tsv" "$lb/.kitchen-setup/t3-next" "$lb/download-fails" "$lb/answers-wrong" "$lb/t3-broken"
mv "$lb/mise.saved" "$lb/.local/bin/mise"
rm "$lb/.kitchen-setup/env" 2>/dev/null
paired=$(on_lb bash "$lb/.kitchen-setup/box/box.sh" pair 2>&1; echo "rc=$?")
exact "the pairing needs the secrets of a Launch before it" "rc=1" tail -1 <<<"$paired"

# A Link Box (README.md, "A Link Box"), on a home of its own with the same stand-ins: what the Kitchen sends is
# box.sh secrets without any GitHub token, box.sh link, box.sh pair.
lk=$(mktemp -d)
trap 'rm -rf "$box" "$kt" "$lb" "$lk"' EXIT
mkdir -p "$lk/.kitchen-setup/thread" "$lk/.local/bin" "$lk/run/systemd"
cp -r "$lb/.kitchen-setup/box" "$lk/.kitchen-setup/box"
cp -r "$lb/stub" "$lb/sshd_config" "$lb/hostkey" "$lb/upstream" "$lk/"
cp "$lb/.local/bin/mise" "$lk/.local/bin/mise"
git config -f "$lk/.gitconfig" "url.file://$lk/upstream/.insteadOf" https://github.com/
python3 -c 'import socket, sys; socket.socket(socket.AF_UNIX).bind(sys.argv[1])' "$lk/run/systemd/private"
# box.sh pair asks T3 for the id of the pairing it made, which the other Launches' stand-in does not answer.
# shellcheck disable=SC2016 # the stub expands them when it runs
sed -i '1a [ "$1 $2 $3" != "auth pairing list" ] || exec jq -n --arg l "$(sed -n "s/^t3 pair --ttl [^ ]* --label //p" "$HOME/calls" | tail -1)" "[{id: \\"p1\\", label: \\$l}]"' "$lk/stub/t3"
printf 'read this' > "$lk/.kitchen-setup/thread/message"
printf 'A post' > "$lk/.kitchen-setup/thread/title"
printf 'stranger text' > "$lk/.kitchen-setup/thread/source.md"
on_lk() { env -i HOME="$lk" USER=tester PATH="$lk/stub:/usr/bin:/bin:$(dirname "$(command -v node)")" XDG_RUNTIME_DIR="$lk/run" KITCHEN_SELF_CGROUP="$lb/cgroup" KITCHEN_PROC="$lb/proc" KITCHEN_HERDR_CONFIG="$lb/platform-herdr.toml" "$@"; }
link_launch() {
  printf 'PROXY_API_KEY=pk\nKITCHEN_READ_SECRET=kitchen_read_x\nKITCHEN_READ_URL=https://kitchen.test/api/link/read\nGH_GIT_NAME=tester\nGH_GIT_EMAIL=tester@users.noreply.github.com\n' |
    on_lk bash "$lk/.kitchen-setup/box/box.sh" secrets &&
    on_lk bash "$lk/.kitchen-setup/box/box.sh" link https://proxy.test 3773 2>&1 &&
    on_lk bash "$lk/.kitchen-setup/box/box.sh" pair 2>&1
  echo "rc=$?"
}
linked=$(link_launch)
exact "a Link Box's Launch exits 0 through pairing" "rc=0" tail -1 <<<"$linked"
check "and runs no step that needs a repository" "-- packages -- kvm -- docker -- dhcp -- sshd -- tools -- check -- git -- link -- plugins -- proxy -- shells -- skill -- instructions -- compaction -- herdr -- t3 -- browser -- ports -- project -- thread" \
  echo "$(grep -E '^-- [a-z0-9.-]+: ' <<<"$linked" | cut -d: -f1 | xargs)"
check "and it pairs" "Pairing id: p1" echo "$linked"
exact "it gets no renewal record and no repository" "0" sh -c "ls '$lk/.kitchen-setup/github-renewal' '$lk/.kitchen-setup/repository' 2>/dev/null | wc -l"
check "its env holds the read secret" "KITCHEN_READ_SECRET=kitchen_read_x" cat "$lk/.kitchen-setup/env"
check "commits carry the launcher's login" "tester@users.noreply.github.com" git config -f "$lk/.gitconfig" user.email
exact "git gets no credential helper" "0" grep -c credential "$lk/.gitconfig"
on_lk bash "$lk/.kitchen-setup/box/bin/gh" auth status
exact "gh is the real one, with no token" "ghauthstatuswith,foranotherhostnone" tail -1 "$lk/calls"
for f in AGENTS.md CLAUDE.md; do
  exact "link/$f is the rule for its agents" "" diff images/box/link.md "$lk/link/$f"
done
exact "T3's port alone is opened" "3773" ls "$lk/ports.d"
check "T3 serves ~/link" "ExecStart=/bin/bash $lk/.kitchen-setup/box/box.sh serve 3773 $lk/link" cat "$lk/.config/systemd/user/kitchen-t3.service"
check "the first thread gets the person's message and title" "t3 thread start . read this --title A post --provider claudeAgent --model claude-opus-5-5" cat "$lk/calls"
exact "the source stays as sent" "strangertext" cat "$lk/.kitchen-setup/thread/source.md"
again=$(link_launch)
exact "a second Launch of the same Link Box exits 0" "rc=0" tail -1 <<<"$again"
check "and keeps the link directory" "$(printf -- '-- link: %s/link, with the rule for its agents in AGENTS.md and CLAUDE.md\n   already' "$lk")" echo "$again"
check "and the one thread" "thread A post exists" echo "$again"
exact "started once" "1" grep -c "^t3 thread start" "$lk/calls"
exact "and still opens T3's port alone" "3773" ls "$lk/ports.d"
check "box.sh link takes a proxy and a port" "usage: box.sh link <proxy-url> <t3-port>" on_lk bash "$lk/.kitchen-setup/box/box.sh" link https://proxy.test
exit $bad
