#!/usr/bin/env bash
# The live probe 472-plan (#472, plan PR 06): `sc image build plan` against a throwaway registry on this
# computer's loopback, then a throwaway BuildKit solve held to the plan by its source policy. A stand-in Kitchen
# base is pushed as sandcastle/kitchen-base:1 and approved by a list signed with a throwaway key; the registry
# is the build's docker.io mirror, so the Dockerfile says FROM sandcastle/kitchen-base:1 unedited. The recipe is
# `COPY . /src/` from a Git checkout holding an unselected sentinel, an ignored selected file and .git.
#
# Between planning and the solve the tag library/alpine:3 moves to other bytes. PASS needs: the physical context
# tar equal to the plan's manifest; the solve to use the planned digest (or refuse); no sentinel, ignored file or
# .git in the tar or the image; a second plan to see the moved digest; and, during planning, no layer download
# and at most one manifest resolution per source. Needs go, docker, git, ssh-keygen and python3. Writes the log
# under logs/kitchen-e2e/472-plan-<UTC time>/ and removes its containers, network, images and files.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
work="$(mktemp -d /tmp/kitchen-472-plan.XXXXXX)"
logs="$root/logs/kitchen-e2e/472-plan-$(date -u +%Y%m%d-%H%M%S)"
mkdir -p "$logs"
tag="$(basename "$work" | tr 'A-Z.' 'a-z-')"
net="$tag-net"
reg="$tag-registry"
bk="$tag-buildkit"
cleanup() {
  docker rm -f "$reg" "$bk" >/dev/null 2>&1 || true
  docker network rm "$net" >/dev/null 2>&1 || true
  docker image rm -f "$tag-base" "127.0.0.1:$port/sandcastle/kitchen-base:1" "127.0.0.1:$port/library/alpine:3" >/dev/null 2>&1 || true
  rm -rf "$work"
}
port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
trap cleanup EXIT
log() { echo "$*" | tee -a "$logs/run.md"; }
fail() { log "FAIL: $*"; exit 1; }

{
  echo "# 472-plan $(date -u +%FT%TZ)"
  echo "checkout $(git -C "$root" rev-parse HEAD)$(git -C "$root" diff --quiet HEAD -- || echo ' with uncommitted changes')"
} >"$logs/run.md"
(cd "$root" && CGO_ENABLED=0 go build -o "$work/sc" ./cmd/sandcastle)
sc="$work/sc"

docker network create "$net" >/dev/null
docker run -d --name "$reg" --network "$net" --network-alias registry -p "127.0.0.1:$port:5000" registry:2 >/dev/null
for _ in $(seq 50); do curl -fsS -o /dev/null "http://127.0.0.1:$port/v2/" 2>/dev/null && break; sleep 0.2; done
R="127.0.0.1:$port"
log "registry $R (registry:2), BuildKit moby/buildkit:v0.30.0"

# The stand-in Kitchen base and the tools image the tag will move away from.
mkdir -p "$work/base"
# `docker tag` below needs both images local, and a fresh Docker has neither.
docker pull -q busybox:1.36 >/dev/null
docker pull -q alpine:3.20 >/dev/null
printf 'FROM busybox:1.36\nLABEL dev.sandcastle.machine-image.contract=1\nRUN echo stand-in > /kitchen-base-marker\n' >"$work/base/Dockerfile"
DOCKER_BUILDKIT=0 docker build -q -t "$tag-base" "$work/base" >/dev/null
docker tag "$tag-base" "$R/sandcastle/kitchen-base:1"
docker push -q "$R/sandcastle/kitchen-base:1" >/dev/null
docker tag alpine:3.20 "$R/library/alpine:3"
docker push -q "$R/library/alpine:3" >/dev/null
accept='application/vnd.oci.image.manifest.v1+json,application/vnd.docker.distribution.manifest.v2+json,application/vnd.oci.image.index.v1+json,application/vnd.docker.distribution.manifest.list.v2+json'
digest() { curl -fsS -H "Accept: $accept" "http://$R/v2/$1/manifests/$2" | sha256sum | sed 's/^/sha256:/; s/ .*//'; }
base_digest="$(digest sandcastle/kitchen-base 1)"
alpine_index="$(digest library/alpine 3)"
log "base sandcastle/kitchen-base:1 = $base_digest; library/alpine:3 = $alpine_index (before the move)"

# A throwaway release key and a signed approval list naming the stand-in's digest.
ssh-keygen -q -t ed25519 -N '' -C 472-plan -f "$work/key"
echo "kitchen-base@sandcastle $(cut -d' ' -f1,2 "$work/key.pub")" >"$work/signers"
python3 - "$work/approvals.json" "$base_digest" <<'EOF'
import json, sys
fake = "sha256:" + "0" * 64
rel = {"schema": "sandcastle.kitchen-base-release/v1", "version": "1",
       "platform": {"os": "linux", "architecture": "amd64"}, "contract_version": 1,
       "input_key": fake, "upstream": "docker.io/library/ubuntu@" + fake,
       "manifest_digest": sys.argv[2], "manifest_media_type": "application/vnd.oci.image.manifest.v1+json",
       "manifest_size": 1, "config_digest": fake, "artifact": "kitchen-base-1-linux-amd64.oci.tar",
       "artifact_size": 1, "artifact_sha256": fake}
json.dump({"schema": "sandcastle.kitchen-base-approvals/v1", "serial": 1, "contract_version": 1,
           "repository": "sandcastle/kitchen-base", "releases": [rel]}, open(sys.argv[1], "w"), indent=2)
EOF
ssh-keygen -q -Y sign -f "$work/key" -n sandcastle-kitchen-base "$work/approvals.json"

# The repository: a Git checkout, the Dockerfile at its root, so the context directory holds .git too.
repo="$work/repo"
mkdir -p "$repo/bin"
cat >"$repo/Dockerfile" <<'EOF'
FROM alpine:3 AS tools
FROM sandcastle/kitchen-base:1
COPY --from=tools /etc/ /tools-etc/
COPY . /src/
EOF
printf 'ignored.txt\n' >"$repo/Dockerfile.dockerignore"
printf 'hello\n' >"$repo/packages.txt"
printf '#!/bin/sh\necho setup\n' >"$repo/bin/setup"
chmod 0755 "$repo/bin/setup"
printf 'ignored but selected\n' >"$repo/ignored.txt"
printf 'SENTINEL-472-NEVER-SELECTED\n' >"$repo/sentinel.txt"
git -C "$repo" init -q && git -C "$repo" add -A && git -C "$repo" -c user.name=t -c user.email=t@t commit -qm init

plan() { # plan <out-prefix>
  local before after
  before="$(docker logs "$reg" 2>&1 | wc -l)"
  local t0 t1
  t0="$(date +%s%N)"
  "$sc" image build plan --repo "$repo" --dockerfile Dockerfile --file packages.txt --file bin/setup --file ignored.txt \
    --platform linux/amd64 --approvals "$work/approvals.json" --allowed-signers "$work/signers" \
    --registry "$R" --plain-http --context-tar "$work/$1.tar" --source-policy "$work/$1.policy.json" \
    --output json >"$work/$1.json"
  t1="$(date +%s%N)"
  echo "$(( (t1 - t0) / 1000000 ))" >"$work/$1.ms"
  docker logs "$reg" 2>&1 | tail -n +"$((before + 1))" >"$work/$1.registry.log"
  cp "$work/$1.json" "$work/$1.policy.json" "$work/$1.registry.log" "$logs/"
}

plan plan1
log "plan 1: key $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["key"])' "$work/plan1.json"), $(cat "$work/plan1.ms") ms"

# Inspect the physical tar against the plan's manifest.
python3 - "$work/plan1.tar" "$work/plan1.json" <<'EOF' | tee -a "$logs/run.md"
import hashlib, json, sys, tarfile
plan = json.load(open(sys.argv[2]))
want = {e["path"]: (e["mode"], e["size"], e["sha256"]) for e in plan["context_manifest"]}
got, names = {}, []
with tarfile.open(sys.argv[1]) as t:
    for m in t.getmembers():
        names.append(m.name)
        if m.isfile():
            body = t.extractfile(m).read()
            got[m.name] = ("100755" if m.mode & 0o111 else "100644", len(body), hashlib.sha256(body).hexdigest())
        elif not m.isdir():
            sys.exit(f"FAIL: {m.name} is neither file nor directory")
print("context tar entries:", " ".join(names))
assert got == want, f"FAIL: tar {got} != plan {want}"
for bad in ("sentinel.txt", "ignored.txt", ".git", "Dockerfile.dockerignore"):
    assert not any(n == bad or n.startswith(bad + "/") for n in names), f"FAIL: {bad} in the context tar"
print("PASS context tar equals the plan's manifest; no sentinel, ignored file or .git")
EOF
python3 - "$work/plan1.registry.log" <<'EOF' | tee -a "$logs/run.md"
import collections, json, re, sys
reqs = collections.Counter()
for line in open(sys.argv[1]):
    m = re.search(r'\] "([A-Z]+) (/v2/[^ "]+)', line)  # the access log; registry:2 logs each request once there
    if m:
        reqs[(m.group(1), m.group(2))] += 1
for k, v in sorted(reqs.items()):
    print(f"  {v}x {k[0]} {k[1]}")
assert all(k[0] in ("GET", "HEAD") for k in reqs), "FAIL: planning wrote to the registry"
blobs = [k for k in reqs if "/blobs/" in k[1]]
manifests = [k for k in reqs if "/manifests/" in k[1] and not k[1].split("/manifests/")[1].startswith("sha256:")]
assert all(v == 1 for v in reqs.values()), "FAIL: a request was repeated within one plan"
assert len(manifests) == 2, f"FAIL: {len(manifests)} tag resolutions, want one per source (2)"
assert len(blobs) == 2, f"FAIL: {len(blobs)} blob reads, want the two image configurations only"
print("PASS planning read 2 tags, their manifests and 2 config blobs once each; no layer blob")
EOF

# Move the tag, then solve with the first plan's policy.
docker tag busybox:1.36 "$R/library/alpine:3"
docker push -q "$R/library/alpine:3" >/dev/null
log "moved library/alpine:3 to $(digest library/alpine 3)"
mkdir -p "$work/ctx" "$work/df" "$work/out"
tar -C "$work/ctx" -xf "$work/plan1.tar"
cp "$repo/Dockerfile" "$work/df/Dockerfile"
cat >"$work/buildkitd.toml" <<EOF
[registry."docker.io"]
  mirrors = ["registry:5000"]
[registry."registry:5000"]
  http = true
EOF
docker run -d --name "$bk" --network "$net" --privileged -v "$work:$work" moby/buildkit:v0.30.0 \
  --config "$work/buildkitd.toml" >/dev/null
for _ in $(seq 50); do docker exec "$bk" buildctl debug workers >/dev/null 2>&1 && break; sleep 0.3; done
solve_status=0
docker exec "$bk" buildctl build --frontend dockerfile.v0 \
  --local context="$work/ctx" --local dockerfile="$work/df" \
  --source-policy-file "$work/plan1.policy.json" \
  --output type=tar,dest="$work/out/image.tar" >"$logs/solve.log" 2>&1 || solve_status=$?
planned_alpine="$(python3 -c 'import json,sys; print([s["digest"] for s in json.load(open(sys.argv[1]))["sources"] if "alpine" in s["ref"]][0])' "$work/plan1.json")"
if [ "$solve_status" -ne 0 ]; then
  grep -qi "denied\|policy" "$logs/solve.log" || fail "the solve failed without a policy refusal (see solve.log)"
  log "PASS (refusal) the solve refused the moved source under the plan's policy"
else
  tar -tf "$work/out/image.tar" >"$work/out/list"
  grep -qx 'tools-etc/alpine-release' "$work/out/list" || fail "the image's tools stage is not the planned alpine $planned_alpine"
  grep -q "$planned_alpine" "$logs/solve.log" || fail "the solve log does not name the planned digest $planned_alpine"
  grep -qx 'kitchen-base-marker' "$work/out/list" || fail "the image does not derive from the stand-in base"
  for p in src/packages.txt src/bin/setup src/Dockerfile; do grep -qx "$p" "$work/out/list" || fail "$p missing from the image"; done
  for p in src/sentinel.txt src/ignored.txt src/.git src/Dockerfile.dockerignore; do
    if grep -q "^$p" "$work/out/list"; then fail "$p is in the image"; fi
  done
  tar -xOf "$work/out/image.tar" src/bin/setup >/dev/null
  mode="$(tar -tvf "$work/out/image.tar" src/bin/setup | cut -c1-10)"
  [ "$mode" = "-rwxr-xr-x" ] || fail "src/bin/setup has mode $mode"
  log "PASS the solve used the planned alpine $planned_alpine after the tag moved; /src holds Dockerfile, packages.txt, bin/setup (0755); no sentinel, ignored file or .git"
fi
# Controls: without the policy the same solve takes the moved tag, and under it a source the plan does not pin
# is denied.
docker exec "$bk" buildctl build --frontend dockerfile.v0 --local context="$work/ctx" --local dockerfile="$work/df" \
  --no-cache --output type=tar,dest="$work/out/unpinned.tar" >"$logs/solve-unpinned.log" 2>&1 || fail "the unpinned control solve failed"
if tar -tf "$work/out/unpinned.tar" | grep -cx 'tools-etc/alpine-release' >/dev/null; then
  fail "control: without the policy the solve still used the old alpine, so the move proved nothing"
fi
log "PASS control: without the policy the same solve takes the moved tag (no alpine-release)"
mkdir -p "$work/df-extra"
{ echo "FROM busybox:1.36 AS extra"; cat "$repo/Dockerfile"; echo "COPY --from=extra /bin/true /extra-true"; } >"$work/df-extra/Dockerfile"
if docker exec "$bk" buildctl build --frontend dockerfile.v0 --local context="$work/ctx" --local dockerfile="$work/df-extra" \
  --source-policy-file "$work/plan1.policy.json" --output type=tar,dest="$work/out/extra.tar" >"$logs/solve-extra.log" 2>&1; then
  fail "control: a source the plan does not pin passed the policy"
fi
grep -qi "denied by policy" "$logs/solve-extra.log" || fail "control: the extra source failed for another reason (see solve-extra.log)"
log "PASS control: an extra source busybox:1.36 is denied by the plan's policy"
grep -E "docker-image|resolve|load metadata" "$logs/solve.log" | head -n 20 >>"$logs/run.md" || true

plan plan2
moved_alpine="$(python3 -c 'import json,sys; print([s["digest"] for s in json.load(open(sys.argv[1]))["sources"] if "alpine" in s["ref"]][0])' "$work/plan2.json")"
[ "$moved_alpine" != "$planned_alpine" ] || fail "the second plan did not see the moved tag"
k1="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["key"])' "$work/plan1.json")"
k2="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["key"])' "$work/plan2.json")"
[ "$k1" != "$k2" ] || fail "the moved digest left the key unchanged"
log "PASS plan 2 sees the moved digest $moved_alpine; key $k2 ($(cat "$work/plan2.ms") ms)"

# Timing: five warm plans.
for i in 1 2 3 4 5; do plan "warm$i"; cat "$work/warm$i.ms"; done | sort -n | tr '\n' ' ' | sed 's/^/warm plan ms (sorted): /' | tee -a "$logs/run.md"
echo | tee -a "$logs/run.md"
log "exit 0"
