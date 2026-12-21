# docs/e2e-sc2.md Phase 8g (#472, plan PR 01): a Machine image built with Docker. images/kitchen-base and a child
# that adds the package hello are built with this computer's Docker, exported without being started, and packaged
# by internal/machineimage with the six canonical templates. Both the image and a negative control with
# `templates: {}` are imported privately, by fingerprint and with no alias, into the Launch Project. Two Machines
# from the image boot with their own identities; a Kitchen Launch runs on one exactly as on a stock Box.
#
# The steps stand on 18a (the Launch Project) and 8f (kitchen-box-latest, the stock Box). 472-launch brings up
# web-edge, mock-up and mock-app itself, since it runs before them in a full run.
# KITCHEN_E2E_472_REBUILD=1 builds the Docker images again; otherwise an image this checkout's
# images/kitchen-base already built is kept.
# KITCHEN_E2E_472_BASE=<registry>/sandcastle/kitchen-base@sha256:<digest> takes a released base (plan PR 04b,
# scripts/kitchen-base.sh and sc-adm image kitchen-base load) in place of building images/kitchen-base: it is
# pulled by digest with the Docker config of the environment, and the child starts FROM that digest.
# shellcheck shell=bash

MI_STATE="$E2E_STATE/472"
MI_BASE=sc472-kitchen-base:proof
MI_CHILD=sc472-kitchen-child:proof
MI_VM_DIR=/root/472
MI_PROOF=(proof-a proof-b)

mi_fp() { cat "$MI_STATE/fingerprint${1:-}"; }

# The Docker images, kept while images/kitchen-base is unchanged, then the packaging and the import.
mi_image() {
  command -v docker >/dev/null || fail "this computer has no docker"
  vmsh "incus project show $KT_BOXES >/dev/null 2>&1" || fail "the Launch Project $KT_BOXES does not exist; run the step 18a first"
  mkdir -p "$MI_STATE"
  local tree arch child_dir base=$MI_BASE released=${KITCHEN_E2E_472_BASE:-}
  tree="$(cat "$checkout"/images/kitchen-base/* | sha256sum | cut -d' ' -f1)"
  if [ -n "$released" ]; then
    [[ $released == *@sha256:* ]] || fail "KITCHEN_E2E_472_BASE names no digest: $released"
    tree="released $released"
    base=$released
  fi
  if [ "$(cat "$MI_STATE/base-tree" 2>/dev/null)" != "$tree" ] || [ "${KITCHEN_E2E_472_REBUILD:-}" = 1 ] || ! docker image inspect "$MI_CHILD" >/dev/null 2>&1; then
    if [ -n "$released" ]; then
      rc_of docker pull -q "$released"
      same "$rc" 0 "docker pull of the released base, by digest"
      same "$(docker image inspect "$released" --format '{{.Id}}')" "${released##*@}" "the pulled base is the approved digest"
    else
      rc_of docker build -t "$MI_BASE" "$checkout/images/kitchen-base"
      same "$rc" 0 "docker build images/kitchen-base"
    fi
    child_dir="$(mktemp -d)"
    printf 'FROM %s\nRUN apt-get update && apt-get install -y hello\n' "$base" >"$child_dir/Dockerfile"
    rc_of docker build -t "$MI_CHILD" "$child_dir"
    rm -rf "$child_dir"
    same "$rc" 0 "docker build of the child, RUN apt-get install -y hello"
    echo "$tree" >"$MI_STATE/base-tree"
  fi
  arch="$(docker image inspect "$MI_CHILD" --format '{{.Architecture}}')"
  echo "child: $(docker image inspect "$MI_CHILD" --format '{{.Id}}') $arch"

  # Every layer the base and the child add is checked for what no image may carry. The layers of the pinned
  # ubuntu image come first and are only recorded: they carry Docker's ubuntu login, which bootstrap.sh removes, so
  # the export below has none.
  local save layers layer upstream n=0
  upstream="$(sed -n 's/^ARG UBUNTU=//p' "$checkout/images/kitchen-base/Dockerfile")"
  docker image inspect "$upstream" >/dev/null 2>&1 || docker pull -q "$upstream" >/dev/null
  upstream="$(docker image inspect "$upstream" --format '{{len .RootFS.Layers}}')"
  save="$(mktemp -d)"
  docker save "$MI_CHILD" | tar -C "$save" -xf -
  layers="$(jq -r '.[0].Layers[]' "$save/manifest.json")"
  [ "$(wc -l <<<"$layers")" -gt "$upstream" ] || fail "docker save gave no layers above the ubuntu image's $upstream"
  for layer in $layers; do
    n=$((n + 1))
    rc_of go -C "$checkout" run ./internal/machineimage/testdriver -inspect "$save/$layer"
    if [ "$n" -le "$upstream" ]; then
      echo "   recorded: layer $n of the pinned ubuntu image"
    else
      same "$rc" 0 "forbidden content in layer $n, $layer"
    fi
  done
  rm -rf "$save"

  # Exported without being started: docker create, never docker start.
  local id state
  rm -rf "$MI_STATE/image" "$MI_STATE/control"
  id="$(docker create "$MI_CHILD" /never-run)"
  state="$(docker inspect -f '{{.State.Status}} {{.State.StartedAt}}' "$id")"
  same "$state" "created 0001-01-01T00:00:00Z" "the container the export reads, never started"
  rc_of bash -c "docker export $id | go -C '$checkout' run ./internal/machineimage/testdriver -arch $arch -out '$MI_STATE/image' -require usr/bin/hello"
  docker rm "$id" >/dev/null
  same "$rc" 0 "the packaged rootfs: nothing forbidden, nothing missing"
  # The control is the same rootfs with templates: {}, as scripts/import-docker-image-to-incus.sh writes it.
  mkdir -p "$MI_STATE/control"
  rc_of go -C "$checkout" run ./internal/machineimage/testdriver -arch "$arch" -out "$MI_STATE/control" -no-templates -metadata-only
  ln -f "$MI_STATE/image/rootfs.tar" "$MI_STATE/control/rootfs.tar"
  rc_of tar -xOf "$MI_STATE/control/metadata.tar" metadata.yaml
  has "$out" "templates: {}" "the control's metadata.yaml"

  # Against the stock cloud image the stock Box starts from: the same templates, triggers and properties.
  local stock
  stock="$(mktemp -d)"
  rc_of bash -c "curl -fsSL https://images.linuxcontainers.org/images/ubuntu/resolute/amd64/cloud/ | grep -o 'href=\"[0-9][^\"]*/\"' | tail -1 | cut -d'\"' -f2"
  curl -fsSL "https://images.linuxcontainers.org/images/ubuntu/resolute/amd64/cloud/${out}incus.tar.xz" | tar -C "$stock" -xJf -
  mkdir -p "$stock/ours" && tar -C "$stock/ours" -xf "$MI_STATE/image/metadata.tar"
  rc_of diff -r "$stock/templates" "$stock/ours/templates"
  same "$rc" 0 "our templates against the stock cloud image's"
  local ours theirs
  theirs="$(python3 -c 'import sys,yaml,json; print(json.dumps(yaml.safe_load(open(sys.argv[1]))["templates"], sort_keys=True))' "$stock/metadata.yaml")"
  ours="$(python3 -c 'import sys,yaml,json; print(json.dumps(yaml.safe_load(open(sys.argv[1]))["templates"], sort_keys=True))' "$stock/ours/metadata.yaml")"
  same "$ours" "$theirs" "the templates of metadata.yaml against the stock cloud image's"
  rm -rf "$stock"

  mi_forget
  # Private, by fingerprint, no alias: nothing a Launch names changes.
  local kind aliases_before
  aliases_before="$(vmsh "incus image alias list --project $KT_BOXES -f csv -c af | sort")"
  vmsh "rm -rf $MI_VM_DIR && mkdir -p $MI_VM_DIR/image $MI_VM_DIR/control"
  for kind in image control; do
    zstd -q -f -T0 "$MI_STATE/$kind/rootfs.tar" -o "$MI_STATE/$kind/rootfs.tar.zst"
    incus file push -q "$MI_STATE/$kind/metadata.tar" "$MI_STATE/$kind/rootfs.tar.zst" "local:$E2E_VM$MI_VM_DIR/$kind/" --project "$E2E_PROJECT"
    rm -f "$MI_STATE/$kind/rootfs.tar.zst"
    rc_of vmsh "incus image import $MI_VM_DIR/$kind/metadata.tar $MI_VM_DIR/$kind/rootfs.tar.zst --project $KT_BOXES 2>&1 | sed -n 's/.*fingerprint: \([0-9a-f]\{64\}\).*/\1/p'"
    [ ${#out} -eq 64 ] || fail "incus image import of the $kind named no fingerprint"
    if [ "$kind" = image ]; then echo "$out" >"$MI_STATE/fingerprint"; else echo "$out" >"$MI_STATE/fingerprint-control"; fi
    rc_of vmsh "incus image show $out --project $KT_BOXES | grep -E '^public:'"
    same "$out" "public: false" "the imported $kind"
  done
  vmsh "rm -rf $MI_VM_DIR"
  same "$(vmsh "incus image alias list --project $KT_BOXES -f csv -c af | sort")" "$aliases_before" "the aliases of the Launch Project"
  echo "image $(mi_fp), control $(mi_fp -control)"
}

# What a Machine answers, one line per probe, the same for each image.
mi_probe() { # <machine>
  box "$1" 'set -u
    echo "pid1=$(ps -p 1 -o comm=)"
    s=$(cloud-init status --wait 2>&1 | sed -n "s/^status: //p"); echo "cloud-init=$s"
    echo "seed=$(sudo test -s /var/lib/cloud/seed/nocloud-net/user-data && sudo grep -c "^users:" /var/lib/cloud/seed/nocloud-net/user-data)"
    echo "user=$(id -un) home=$(stat -c %U "$HOME")"
    echo "sudo=$(sudo -n true && echo ok)"
    echo "fqdn=$(hostname -f)"
    echo "dns=$(getent hosts '"$KITCHEN_HOST"' >/dev/null && getent hosts archive.ubuntu.com >/dev/null && echo ok)"
    echo "net=$(curl -sS -o /dev/null -w %{http_code} http://archive.ubuntu.com/ubuntu/dists/resolute/Release)"
    echo "docker=$(sudo docker info --format "{{.ServerVersion}}" >/dev/null && echo ok) compose=$(docker compose version --short >/dev/null && echo ok)"
    echo "container=$(sudo docker run --rm hello-world 2>&1 | grep -c "Hello from Docker")"
    echo "hello=$(hello 2>/dev/null)"'
}
# Identity: machine ID, SSH host key, cloud-init instance ID, the root canary.
mi_identity() { # <machine>
  box "$1" 'cat /etc/machine-id; ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub | cut -d" " -f2; sudo cat /var/lib/cloud/data/instance-id; sudo cat /root/472-canary 2>/dev/null || echo no-canary'
}
# The name, TLS and Caddy of a Machine, from a Machine of the tenant that trusts only the Tenant CA.
mi_tls() { browser "curl -sS -o /dev/null -w '%{http_code}' https://$1.boxes.$TENANT/ && echo ' tls ok'"; }

# The images an earlier 472-image imported, by the fingerprints it recorded: nothing else is deleted.
mi_forget() {
  local f fp
  for f in "$MI_STATE/fingerprint" "$MI_STATE/fingerprint-control"; do
    fp="$(cat "$f" 2>/dev/null)" || continue
    [ ${#fp} -eq 64 ] || continue
    vmsh "incus image delete $fp --project $KT_BOXES 2>/dev/null || true"
    rm -f "$f"
  done
}
mi_cleanup() {
  local m
  for m in "${MI_PROOF[@]}" proof-stock perf-stock perf-child; do client "sc delete boxes:$m --yes >/dev/null 2>&1 || true"; done
  vmsh "incus delete --force proof-control --project $KT_BOXES 2>/dev/null || true"
  mi_forget
  rc_of vmsh "incus image list --project $KT_BOXES -f csv -c d | grep -c 'Sandcastle Machine image (proof)' || true"
  same "$out" 0 "proof images left in the Launch Project"
}

mi_boot() {
  local fp stock m
  fp="$(mi_fp)" || fail "no image; run the step 472-image first"
  stock="$(client "SANDCASTLE_PROJECT=boxes sc incus image alias list --format csv --columns a" | grep -x kitchen-box-latest)" || fail "the Launch Project has no kitchen-box-latest; run 8f first"
  for m in "${MI_PROOF[@]}" proof-stock; do client "sc delete boxes:$m --yes >/dev/null 2>&1 || true"; done
  for m in "${MI_PROOF[@]}"; do
    rc_of client "sc create boxes:$m --nesting --image $fp"
    same "$rc" 0 "sc create boxes:$m --nesting --image $fp"
  done
  rc_of client "sc create boxes:proof-stock --nesting --image $stock"
  same "$rc" 0 "sc create boxes:proof-stock --image kitchen-box-latest"

  local probe_stock
  rc_of mi_probe proof-stock
  same "$rc" 0 "the probes on the stock Box"
  probe_stock="$out"
  for m in "${MI_PROOF[@]}"; do
    rc_of mi_probe "$m"
    same "$rc" 0 "the probes on $m"
    has "$out" "pid1=systemd" "$m"
    has "$out" "cloud-init=done" "$m"
    has "$out" "seed=1" "$m: the seed Incus rendered from the image's template carries the profile's users"
    has "$out" "sudo=ok" "$m"
    has "$out" "fqdn=$m.boxes.$TENANT" "$m"
    has "$out" "dns=ok" "$m"
    has "$out" "net=200" "$m"
    has "$out" "docker=ok compose=ok" "$m"
    has "$out" "container=1" "$m: a container runs"
    has "$out" "hello=Hello, world!" "$m: the child's package"
    # Everything but the name and the package answers as on the stock Box.
    same "$(grep -E '^[a-z0-9]+=' <<<"$out" | grep -v -e '^fqdn=' -e '^hello=')" "$(grep -E '^[a-z0-9]+=' <<<"$probe_stock" | grep -v -e '^fqdn=' -e '^hello=')" "$m against the stock Box"
    rc_of mi_tls "$m"
    matches "$out" "^[0-9]{3} tls ok$" "https://$m.boxes.$TENANT with the Tenant CA"
    # sc connect wrote the Machine's ssh config entry, <machine>.<project>: plain ssh reaches it too.
    rc_of client "sc connect -q boxes:$m -- true && ssh -o BatchMode=yes $m.boxes id -un"
    same "$rc" 0 "sc connect, then plain ssh, to $m"
  done
  rc_of mi_tls proof-stock
  matches "$out" "^[0-9]{3} tls ok$" "https://proof-stock.boxes.$TENANT"

  # Each Machine its own identity, kept across a restart; a root-only canary stays on its Machine.
  local a b a2 b2
  box proof-a 'echo proof-a | sudo tee /root/472-canary >/dev/null; sudo chmod 600 /root/472-canary'
  a="$(mi_identity proof-a)" b="$(mi_identity proof-b)"
  echo "proof-a: $(tr '\n' ' ' <<<"$a")"
  echo "proof-b: $(tr '\n' ' ' <<<"$b")"
  differs "$(sed -n 1p <<<"$a")" "$(sed -n 1p <<<"$b")" "the machine IDs"
  differs "$(sed -n 2p <<<"$a")" "$(sed -n 2p <<<"$b")" "the SSH host keys"
  differs "$(sed -n 3p <<<"$a")" "$(sed -n 3p <<<"$b")" "the instance IDs"
  same "$(sed -n 4p <<<"$a") $(sed -n 4p <<<"$b")" "proof-a no-canary" "the root canary on each"
  rc_of box proof-a 'cat /root/472-canary 2>&1 | grep -c "Permission denied"'
  same "$out" 1 "the canary for the login user without sudo"
  for m in "${MI_PROOF[@]}"; do
    rc_of client "sc restart boxes:$m"
    same "$rc" 0 "sc restart boxes:$m"
  done
  a2="$(mi_identity proof-a)" b2="$(mi_identity proof-b)"
  same "$a2" "$a" "proof-a's identity after a restart"
  same "$b2" "$b" "proof-b's identity after a restart"
  rc_of mi_probe proof-a
  has "$out" "cloud-init=done" "proof-a after the restart"

  for m in "${MI_PROOF[@]}" proof-stock; do
    rc_of client "sc delete boxes:$m --yes"
    same "$rc" 0 "sc delete boxes:$m"
  done
}

# The control boots the same rootfs with templates: {}. PID 1 runs, but Incus writes no seed, so cloud-init
# makes no login user: the provisioning check fails, as it does for scripts/import-docker-image-to-incus.sh.
mi_control() {
  local fp user
  fp="$(mi_fp -control)" || fail "no control image; run the step 472-image first"
  user="$(vmsh "incus profile get default cloud-init.user-data --project $KT_BOXES" | sed -n 's/^  - name: //p' | sed -n 1p)"
  [ -n "$user" ] || fail "the Launch Project's profile names no login user"
  vmsh "incus delete --force proof-control --project $KT_BOXES 2>/dev/null || true"
  rc_of vmsh "incus launch $fp proof-control --project $KT_BOXES -c security.nesting=true"
  same "$rc" 0 "incus launch of the control"
  rc_of vmsh "for i in \$(seq 60); do incus exec proof-control --project $KT_BOXES -- systemctl is-system-running 2>/dev/null | grep -cE 'running|degraded' >/dev/null && break; sleep 2; done
    incus exec proof-control --project $KT_BOXES -- sh -c 'echo pid1=\$(ps -p 1 -o comm=); timeout 120 cloud-init status --wait >/dev/null 2>&1; echo seed=\$(test -e /var/lib/cloud/seed/nocloud-net/user-data && echo present || echo absent); echo user=\$(getent passwd $user >/dev/null && echo present || echo absent)'"
  has "$out" "pid1=systemd" "the control"
  has "$out" "seed=absent" "the control: no template, no seed"
  has "$out" "user=absent" "the control: no login user, so no sc connect"
  rc_of vmsh "incus delete --force proof-control --project $KT_BOXES"
  same "$rc" 0 "deleting the control"
}

# From create to an answer over SSH, for the stock Box and the child, five pairs in alternation.
mi_perf() {
  local fp stock i kind m t0 t1 deadline=180
  fp="$(mi_fp)" || fail "no image; run the step 472-image first"
  stock=kitchen-box-latest
  : >"$MI_STATE/perf.tsv"
  for i in 1 2 3 4 5; do
    for kind in stock child; do
      m="perf-$kind"
      client "sc delete boxes:$m --yes >/dev/null 2>&1 || true"
      local image=$stock
      [ "$kind" = stock ] || image=$fp
      t0=$(date +%s.%N)
      rc_of client "timeout $deadline sc create boxes:$m --nesting --image $image >/dev/null && timeout $deadline sc connect -q boxes:$m -- 'cloud-init status --wait >/dev/null; id -un'"
      t1=$(date +%s.%N)
      same "$rc" 0 "create and answer, $kind, run $i, within ${deadline}s each"
      awk -v i="$i" -v k="$kind" -v a="$t0" -v b="$t1" 'BEGIN { printf "%s\t%s\t%.1f\n", i, k, b - a }' | tee -a "$MI_STATE/perf.tsv"
      client "sc delete boxes:$m --yes >/dev/null"
    done
  done
  local med_stock med_child
  med_stock=$(awk '$2=="stock"{print $3}' "$MI_STATE/perf.tsv" | sort -n | sed -n 3p)
  med_child=$(awk '$2=="child"{print $3}' "$MI_STATE/perf.tsv" | sort -n | sed -n 3p)
  echo "median create to SSH answer: stock ${med_stock}s, child ${med_child}s"
  awk -v c="$med_child" -v s="$med_stock" 'BEGIN { exit !(c <= 2 * s) }' || fail "the child's median ${med_child}s is more than twice the stock's ${med_stock}s"
}

# A Kitchen Launch from the image, with #395 off, then the same Launch from the stock image. The first Launch
# installs the pinned tools after boot (box.sh tools, today's mise step), which is timed on its own.
mi_kitchen_env() { # set <fingerprint> | restore
  # The deploy writes KITCHEN_BOX_IMAGE itself, so restore puts back the copy taken before the step.
  if [ "$1" = set ]; then
    kitchen "sed -i '/^KITCHEN_BOX_IMAGE=/d; /^KITCHEN_REPOSITORY_IMAGES=/d' /etc/kitchen/env
      printf 'KITCHEN_BOX_IMAGE=\"%s\"\nKITCHEN_REPOSITORY_IMAGES=\"false\"\n' $2 >>/etc/kitchen/env"
  else
    kitchen "cp -p /root/472-env.before /etc/kitchen/env"
  fi
  kitchen "systemctl restart kitchen-web kitchen-queue kitchen-bake"
  local n=0
  until [ "$(healthz "$KITCHEN_HOST")" = 200 ]; do
    n=$((n + 1)); [ "$n" -lt 30 ] || fail "the Kitchen did not come back"; sleep 1
  done
}

mi_launch() {
  local fp job tools
  fp="$(mi_fp)" || fail "no image; run the step 472-image first"
  # This step runs before the group mock in a full run: it brings up what it stands on, as those steps do.
  kitchen_edge >/dev/null
  mock_up >/dev/null
  kitchen_mode mock
  # The App is what a Box's token comes from; mock-app judges its own checks, this step only needs the App.
  (mock_app) >/dev/null 2>&1 || echo "   mock-app's own checks did not all pass; the step mock-app reports them"
  kitchen "cp -p /etc/kitchen/env /root/472-env.before"
  mi_kitchen_env set "$fp"
  trap 'mi_kitchen_env restore' EXIT
  client "sc delete boxes:$MOCK_BOX --yes >/dev/null 2>&1 || true"
  github_signin alice alice >/dev/null
  rc_of browser "post alice /$MOCK_REPO/issues/1"
  job="$(job_path "$out")"
  [ -n "$job" ] || fail "the launch did not redirect to a job page"
  rc_of browser "job_end alice $job 360 >job-472.json; jq -c '{state: .props.job.state, phases: [.props.phases[] | \"\\(.number) \\(.name) \\(.outcome)\"]}' job-472.json; jq -r '.props.job.failure // empty, (.props.phases[-1].lines[-15:][])' job-472.json"
  has "$out" '"state":"done"' "the job from the image"
  same "$(jq -r '.phases | length' <<<"$(sed -n 1p <<<"$out")")" 5 "phases"
  rc_of browser "jq -c '.props.links | {pairing: (.pairing_url != null), thread: (.thread_url != null), app: (.app_link != null)}' job-472.json"
  same "$out" '{"pairing":true,"thread":true,"app":true}' "the launcher's links"
  tools="$(browser "jq -r '.props.phases[].lines[]' job-472.json" | awk '/^-- tools:/ { on = 1; next } on && !seen && /^   (done|already|failed)/ { print; seen = 1 }')"
  echo "first tool installation on the image: $tools"
  rc_of vmsh "incus config get $MOCK_BOX volatile.base_image --project $KT_BOXES"
  same "$out" "$fp" "the Box's image"
  rc_of box "$MOCK_BOX" 'hello; git -C ~/widgets rev-parse --abbrev-ref HEAD; systemctl --user is-active kitchen-t3.service; command -v claude codex t3 >/dev/null && echo tools'
  has "$out" "Hello, world!" "the Box"
  has "$out" "issues/1" "the checkout's branch"
  has "$out" "tools" "the agents and T3 on the Box"
  mi_kitchen_env restore
  trap - EXIT
  # The keys of the lines that differ, never their values.
  rc_of kitchen "diff /root/472-env.before /etc/kitchen/env | sed -n 's/^\([<>]\) \([A-Z_]*\)=.*/\1 \2/p'; rm -f /root/472-env.before"
  same "$out" "" "/etc/kitchen/env against its copy before the step"
  # The stock Launch, the comparison: the step mock-launch as it is.
  mock_launch
  rc_of vmsh "incus config get $MOCK_BOX volatile.base_image --project $KT_BOXES"
  differs "$out" "$fp" "the stock Box's image"
}

step 472-image "images/kitchen-base and a child with hello: built, exported unstarted, packaged with the stock templates, imported privately by fingerprint" mi_image
step 472-boot "two Machines from the image: provisioned, reachable, their own identities across a restart, as a stock Box" mi_boot
step 472-control "the same rootfs with templates: {} runs PID 1 and fails provisioning" mi_control
step 472-launch "a Kitchen Launch from the image with #395 off, then from stock; settings restored" mi_launch
step 472-perf "create to SSH answer: the child's median within twice the stock Box's" mi_perf
step 472-cleanup "the proof Machines and the two imported images deleted, nothing else" mi_cleanup
