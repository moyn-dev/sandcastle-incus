# docs/e2e-sc2.md Phase 8l (#472, plan PR 12): the Kitchen's tool bundle mode. Two signed test bundles, built with
# scripts/box-tools.sh from this checkout's pins (A) and from pins that move jot to 0.7.0 (B), signed with a
# throwaway key, sit in a file store on the Kitchen's Machine. A Kitchen with A installs it on a new Box in place of
# the live mise install, a relaunch sends only the manifest, a payload changed in transit to the Kitchen built
# with B's pins is refused before the checkout with A still installed, and the same Launch with good bytes switches
# to B. A Box from a Dockerfile image gets the bundle too. The repository's setup task notes whether T3 runs.
#
# Inputs, made by hand before the step (docs/e2e-sc2.md Phase 8l says how):
#   TOOLS_472_DIR       a directory on this computer with store/ (scripts/box-tools.sh publish) and allowed_signers
#   TOOLS_472_KITCHEN_A the Kitchen binary on the VM built from this checkout (release A's pins)
#   TOOLS_472_KITCHEN_B the Kitchen binary on the VM built with release B's pins
# It stands on the steps of the group mock and on 8f (kitchen-box-latest).
# shellcheck shell=bash disable=SC2154 # out is rc_of's

TB_RELEASE_A=v0.0.1-t472a
TB_RELEASE_B=v0.0.2-t472b
TB_DIR=/var/lib/kitchen/tool-bundles-e2e

tb_deploy() { # <release> <kitchen binary on the vm>
  KITCHEN_E2E_ENV_EXTRA="KITCHEN_TOOL_BUNDLE_STORE=file://$TB_DIR/store KITCHEN_TOOL_BUNDLE_RELEASE=$1 KITCHEN_TOOL_BUNDLE_ALLOWED_SIGNERS=$TB_DIR/allowed_signers" \
    deploy_mock --kitchen-binary "$2"
}

# tb_launch <log name> <done|failed> [keep]: launches issue 1, leaves the job's log lines in TB_LOG.
tb_launch() {
  [ "${3:-}" = keep ] || client "sc delete boxes:$MOCK_BOX --yes >/dev/null 2>&1 || true"
  github_signin alice alice >/dev/null
  rc_of browser "post alice /$MOCK_REPO/issues/1"
  local job
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  rc_of browser "job_end alice $job 900 >$1.json; jq -c '{state: .props.job.state, failure: .props.job.failure, phases: [.props.phases[] | \"\\(.number) \\(.name) \\(.outcome)\"]}' $1.json"
  TB_JOB="$out"
  TB_LOG="$(browser "jq -r '.props.phases[].lines[]' $1.json")"
  grep -E '^(The tool bundle|The Box holds|Sent to the Box|-- tools|-- setup|-- t3|   (done|already|failed)|!!|install-bundle|box.sh: the tool bundle)' <<<"$TB_LOG" || true
  has "$TB_JOB" "\"state\":\"$2\"" "the job"
}

# What the login user's tools are now, and what the setup task saw: one line each.
tb_box() {
  # shellcheck disable=SC2016 # the Box expands them
  rc_of box "$MOCK_BOX" 'basename "$(readlink ~/.local/share/sandcastle-tools/current)"; basename "$(readlink ~/.local/share/sandcastle-tools/previous 2>/dev/null)"; jot --version; claude --version; systemctl --user is-active kitchen-t3.service; cat ~/tools-472-setup.log; cat /etc/machine-id; cat ~/widgets/e2e-work.txt 2>/dev/null'
}

tb_run() {
  [ -d "${TOOLS_472_DIR:-}/store" ] && [ -f "$TOOLS_472_DIR/allowed_signers" ] || skip "TOOLS_472_DIR names no store and allowed_signers"
  [ -n "${TOOLS_472_KITCHEN_A:-}" ] && [ -n "${TOOLS_472_KITCHEN_B:-}" ] || skip "TOOLS_472_KITCHEN_A and TOOLS_472_KITCHEN_B name no Kitchen binaries"
  kitchen_edge >/dev/null
  mock_up >/dev/null
  kitchen_mode mock
  local a b
  a="$(jq -r .sha256 "$TOOLS_472_DIR/store/$TB_RELEASE_A/sandcastle-tools-$TB_RELEASE_A-linux-amd64.json")"
  b="$(jq -r .sha256 "$TOOLS_472_DIR/store/$TB_RELEASE_B/sandcastle-tools-$TB_RELEASE_B-linux-amd64.json")"

  # The store and the signers on the Kitchen's Machine, readable by the service user.
  tar -C "$TOOLS_472_DIR" -c store allowed_signers |
    incus exec "local:$E2E_VM" --project "$E2E_PROJECT" -- incus exec --project "$KT_SERVICES" kitchen -- \
      bash -c "rm -rf $TB_DIR && mkdir -p $TB_DIR && tar -x -C $TB_DIR && chmod -R a+rX $TB_DIR && rm -rf /var/lib/kitchen/app/storage/app/tool-bundles"
  tb_deploy "$TB_RELEASE_A" "$TOOLS_472_KITCHEN_A"
  (mock_app) >/dev/null 2>&1 || echo "   mock-app's own checks did not all pass; the step mock-app reports them"

  # The setup hook: what T3 and jot were while the repository's setup task ran.
  di_commit main main $'mise.toml=[tasks.setup]\nrun = "{ date +%s; s=$(systemctl --user is-active kitchen-t3.service 2>/dev/null || true); echo ${s:-unknown}; jot --version; } > ~/tools-472-setup.log"\n'

  local started
  started=$(date +%s)
  tb_launch job-472-tools-a "done"
  echo "first Launch: $(($(date +%s) - started))s"
  has "$TB_LOG" "The tool bundle $TB_RELEASE_A for linux-amd64 (sha256 ${a:0:12}): read from the store and checked." "the Kitchen's check"
  has "$TB_LOG" "Sent to the Box: " "the payload"
  hasnt "$TB_LOG" "mise install" "a live mise install of the pins"
  tb_box
  local first_install="$out"
  matches "$out" "^$a\." "current, release A"
  has "$out" "0.7.1" "jot of release A"
  has "$out" "2.1.336" "claude of release A"
  same "$(sed -n 5p <<<"$out")" active "T3 after the Launch"
  same "$(sed -n 7p <<<"$out")" inactive "T3 while the setup ran"
  matches "$(sed -n 8p <<<"$out")" "0\.7\.1" "jot while the setup ran"
  rc_of box "$MOCK_BOX" 'echo work >~/widgets/e2e-work.txt; find ~/.local/share/mise/downloads ~/.local/share/mise/installs -mindepth 1 -maxdepth 2 -newermt "$(uptime -s)" 2>/dev/null | wc -l; systemctl --user show -p ActiveEnterTimestampMonotonic --value kitchen-t3.service; date +%s'
  same "$(sed -n 1p <<<"$out")" 0 "mise downloads or installs since the Box booted (the image's own are older)"
  local setup_at
  setup_at="$(sed -n 6p <<<"$first_install")"
  [ "$setup_at" -le "$(sed -n 3p <<<"$out")" ] || fail "the setup ran after now"

  tb_launch job-472-tools-again "done" keep
  has "$TB_LOG" "checked, from the Kitchen's cache" "the cache"
  has "$TB_LOG" "The Box holds this bundle already: only its manifest was sent." "the unchanged second run"
  tb_box
  same "$(sed -n 1p <<<"$out")" "$(sed -n 1p <<<"$first_install")" "current after the second run"
  same "$(sed -n 7p <<<"$out")" active "T3 while the second run's setup ran"

  # The Kitchen with B's pins. Its payload is changed in transit: the Box refuses it, before the checkout.
  tb_deploy "$TB_RELEASE_B" "$TOOLS_472_KITCHEN_B"
  di_commit issues/1 main 'branch-472.txt=after the upgrade'
  kitchen "mv /usr/local/bin/sc /usr/local/bin/sc.e2e-real && printf '%s\n' '#!/bin/bash' 'case \"\$*\" in *\"install-bundle.sh receive\"*--payload*) { dd bs=1000 count=1 status=none; dd bs=1 count=1 status=none >/dev/null; printf X; cat; } | exec /usr/local/bin/sc.e2e-real \"\$@\" ;; esac' 'exec /usr/local/bin/sc.e2e-real \"\$@\"' >/usr/local/bin/sc && chmod 755 /usr/local/bin/sc"
  tb_launch job-472-tools-tampered failed keep
  kitchen "mv -f /usr/local/bin/sc.e2e-real /usr/local/bin/sc"
  has "$TB_LOG" "The tool bundle $TB_RELEASE_B for linux-amd64 (sha256 ${b:0:12}): read from the store and checked." "B's check"
  has "$TB_LOG" "install-bundle: the tool bundle $TB_RELEASE_B" "the Box's refusal, naming the release"
  has "$TB_JOB" "did not reach the Box intact" "the failure"
  hasnt "$TB_JOB" "4 box" "a phase after the files"
  tb_box
  matches "$out" "^$a\." "current, still release A"
  has "$out" "0.7.1" "jot of release A after the refusal"
  rc_of box "$MOCK_BOX" 'test -e ~/widgets/branch-472.txt && echo checked-out || echo not-checked-out; ls ~/.kitchen-setup/tool-bundle/incoming 2>/dev/null | wc -l'
  same "$out" $'not-checked-out\n0' "the checkout and the refused payload on the Box"

  # The same Launch with good bytes: the switch to B, T3 stopped through the setup.
  tb_launch job-472-tools-b "done" keep
  has "$TB_LOG" "checked, from the Kitchen's cache" "B from the cache, read from the store once"
  has "$TB_LOG" "Sent to the Box: " "B's payload"
  tb_box
  matches "$out" "^$b\." "current, release B"
  matches "$(sed -n 2p <<<"$out")" "^$a\." "previous, release A"
  has "$(sed -n 3p <<<"$out")" "0.7.0" "jot of release B"
  same "$(sed -n 5p <<<"$out")" active "T3 after the upgrade"
  same "$(sed -n 7p <<<"$out")" inactive "T3 while the upgrade's setup ran"
  matches "$(sed -n 8p <<<"$out")" "0\.7\.0" "jot while the upgrade's setup ran"
  same "$(sed -n 9p <<<"$out")" "$(sed -n 9p <<<"$first_install")" "the Machine ID"
  same "$(sed -n 10p <<<"$out")" work "the work in the clone"
  rc_of box "$MOCK_BOX" 'test -e ~/widgets/branch-472.txt && echo checked-out'
  same "$out" checked-out "the checkout after the upgrade"
  rc_of browser "jq -c '.props.links | {pairing: (.pairing_url != null)}' job-472-tools-b.json"
  same "$out" '{"pairing":true}' "T3's pairing after the setup"

  # A new Box from a Dockerfile image gets the bundle the same way.
  di_commit main main \
    $'kitchen-setup.toml=[features]\n\n[image]\ndockerfile = ".kitchen/Dockerfile"\n' \
    $'.kitchen/Dockerfile=FROM sandcastle/kitchen-base:1\nRUN echo tools-472 >/etc/tools-472\n'
  tb_launch job-472-tools-dockerfile "done"
  has "$TB_LOG" "Sent to the Box: " "the payload to a Box of a Dockerfile image"
  tb_box
  matches "$out" "^$b\." "current on the Dockerfile image's Box"
  rc_of box "$MOCK_BOX" 'cat /etc/tools-472'
  same "$out" tools-472 "the Dockerfile image"

  # Back to a Kitchen without the mode for the steps that follow.
  rc_of browser "mockctl reset -X POST -o /dev/null -w '%{http_code}'"
  deploy_mock
  kitchen "rm -rf $TB_DIR /var/lib/kitchen/app/storage/app/tool-bundles"
  (mock_app) >/dev/null 2>&1 || true
}

step 472-tools "the tool bundle mode: an offline install, an unchanged relaunch, a payload changed in transit refused before the checkout, an atomic upgrade, a Dockerfile image's Box" tb_run
