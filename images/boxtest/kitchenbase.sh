#!/usr/bin/env bash
# scripts/kitchen-base.sh without a real Docker: docker is a script that notes every call in $CALLS, refuses to run
# when any credential is visible to it, and answers `save` with a synthetic image made below. The release runs in a
# copy of the parts of the repository it reads, so a tools-only and a checkout-only change can be made to it.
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
for t in go jq ssh-keygen python3; do command -v "$t" >/dev/null || { echo "skip: no $t"; exit 0; }; done
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# The repository as the script reads it: its module for the Go half, images/kitchen-base, and images/box, whose
# pins are the tool bundle's and must not count.
r=$tmp/repo
mkdir -p "$r/scripts" "$r/internal" "$r/images"
cp go.mod go.sum "$r/"
cp -r internal/kitchenbase internal/machineimage "$r/internal/"
cp -r images/kitchen-base images/box "$r/images/"
cp scripts/kitchen-base.sh "$r/scripts/"
echo "a README a checkout may change" >"$r/README.md"
ks() { "$r/scripts/kitchen-base.sh" "$@"; }

# The synthetic images `docker save` gives: the upstream's layer, then the base's. clean is a base; git holds a
# checkout's .git; arm is the clean base for arm64; nolabel lacks the contract label.
python3 - "$tmp/fixtures" <<'PY'
import gzip, hashlib, io, json, os, sys, tarfile
out = sys.argv[1]
os.makedirs(out, exist_ok=True)
def layer(files):
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.USTAR_FORMAT) as t:
        for name, body in files:
            i = tarfile.TarInfo(name); i.size = len(body); i.mtime = 0
            t.addfile(i, io.BytesIO(body))
    raw = buf.getvalue()
    return raw, gzip.compress(raw, mtime=0)
def sha(b): return "sha256:" + hashlib.sha256(b).hexdigest()
up_raw, up_gz = layer([("etc/os-release", b"ID=ubuntu\n"), ("home/ubuntu/.profile", b"# upstream\n")])
json.dump([sha(up_raw)], open(os.path.join(out, "up.json"), "w"))
def image(variant, files, arch="amd64", label="1"):
    raw, gz = layer(files)
    cfg = {"architecture": arch, "os": "linux", "config": {"Labels": {"dev.sandcastle.machine-image.contract": label} if label else {}},
           "rootfs": {"type": "layers", "diff_ids": [sha(up_raw), sha(raw)]}}
    if arch == "arm64": cfg["variant"] = "v8"
    cfgb = json.dumps(cfg).encode()
    man = {"schemaVersion": 2, "mediaType": "application/vnd.oci.image.manifest.v1+json",
           "config": {"mediaType": "application/vnd.oci.image.config.v1+json", "digest": sha(cfgb), "size": len(cfgb)},
           "layers": [{"mediaType": "application/vnd.oci.image.layer.v1.tar+gzip", "digest": sha(b), "size": len(b)} for b in (up_gz, gz)]}
    manb = json.dumps(man).encode()
    idx = {"schemaVersion": 2, "mediaType": "application/vnd.oci.image.index.v1+json",
           "manifests": [{"mediaType": man["mediaType"], "digest": sha(manb), "size": len(manb)}]}
    with tarfile.open(os.path.join(out, variant + ".tar"), "w") as t:
        for name, body in [("oci-layout", b'{"imageLayoutVersion":"1.0.0"}'), ("index.json", json.dumps(idx).encode())] + \
                [("blobs/sha256/" + sha(b)[7:], b) for b in (cfgb, manb, up_gz, gz)]:
            i = tarfile.TarInfo(name); i.size = len(body)
            t.addfile(i, io.BytesIO(body))
base = [("usr/bin/kitchen-base-probe", b"#!/bin/sh\n"), ("etc/passwd", b"root:x:0:0:root:/root:/bin/bash\n")]
image("clean", base)
image("rebuilt", base + [("etc/rebuilt", b"other bytes, as an apt mirror gives\n")])
image("git", base + [("opt/src/.git/config", b"[core]\n")])
image("arm", base, arch="arm64")
image("nolabel", base, label="")
PY

mkdir -p "$tmp/bin"
CALLS=$tmp/calls VARIANT=$tmp/variant
echo clean >"$VARIANT"
cat >"$tmp/bin/docker" <<'SH'
#!/usr/bin/env bash
# kitchen-base.sh runs docker with an empty environment, so the test's paths are found from here.
t=$(cd "$(dirname "$0")/.." && pwd)
echo "docker $*" >>"$t/calls"
# No credential may reach Docker: not in the environment, not in its config.
leak=$(env | grep -E '^[^=]*(TOKEN|PASSWORD|SECRET|REGISTRY|GITHUB|GH_)[^=]*=' | cut -d= -f1 | tr '\n' ' ')
[ -z "$leak" ] || { echo "docker: credentials in the environment: $leak" >&2; exit 97; }
[ -n "${DOCKER_CONFIG:-}" ] && [ -z "$(ls -A "$DOCKER_CONFIG")" ] || { echo "docker: a Docker config that is not empty: ${DOCKER_CONFIG:-~/.docker}" >&2; exit 97; }
case $1 in
  info) echo x86_64 ;;
  pull | build) ;;
  image) [ "$2" = inspect ] && cat "$t/fixtures/up.json"; true ;;
  save) cat "$t/fixtures/$(cat "$t/variant").tar" ;;
  *) echo "docker: unexpected $*" >&2; exit 1 ;;
esac
SH
chmod +x "$tmp/bin/docker"
export PATH=$tmp/bin:$PATH
# shellcheck disable=SC2329 # exact runs it
builds() { grep -c '^docker build' "$CALLS" 2>/dev/null || true; }

# Keys: the release key, another key, and the allowed signers of each.
ssh-keygen -q -t ed25519 -N '' -f "$tmp/key" -C release
ssh-keygen -q -t ed25519 -N '' -f "$tmp/other" -C other
echo "kitchen-base@sandcastle $(cat "$tmp/key.pub")" >"$tmp/signers"
echo "kitchen-base@sandcastle $(cat "$tmp/other.pub")" >"$tmp/other-signers"

# Go keeps its caches where they are when HOME moves.
export GOMODCACHE GOCACHE GOPATH
GOMODCACHE=$(go env GOMODCACHE) GOCACHE=$(go env GOCACHE) GOPATH=$(go env GOPATH)
# Credentials everywhere a careless build would find them: the environment, ~/.docker and DOCKER_CONFIG.
export GITHUB_TOKEN=ghs_LEAK REGISTRY_PASSWORD=LEAK HOME=$tmp/home DOCKER_CONFIG=$tmp/home/.docker
mkdir -p "$DOCKER_CONFIG"
echo '{"auths":{"registry.example.test":{"auth":"TEFLSzpMRUFL"}}}' >"$DOCKER_CONFIG/config.json"

# Inputs and platforms.
key=$(ks input-key --platform linux/amd64)
check "the input key is a sha256" "sha256:" echo "$key"
check "linux/arm64 has its own key" "sha256:" ks input-key --platform linux/arm64
if [ "$(ks input-key --platform linux/arm64)" != "$key" ]; then echo "ok   each platform its own key"; else echo "FAIL the platforms share a key"; bad=1; fi
check "a platform a Box does not run on is refused" "unsupported platform linux/riscv64" ks input-key --platform linux/riscv64
check "a foreign platform is not built" "builds linux/amd64 only, not linux/arm64" ks build --version 1 --out "$tmp/x" --platform linux/arm64
check "a version is a positive integer" "is not a positive integer" ks build --version 1.0 --out "$tmp/x"

# Build: with credentials all around, Docker sees none.
check "the build runs with no credential visible to Docker" "build: $tmp/out1/kitchen-base-1-linux-amd64" ks build --version 1 --out "$tmp/out1"
check "the build pulls the platform's pinned upstream" "pull -q --platform linux/amd64 ubuntu:26.04@sha256:59ece4bf" cat "$CALLS"
check "the build passes the platform's pin as UBUNTU" "--build-arg UBUNTU=ubuntu:26.04@sha256:59ece4bf" cat "$CALLS"
check "the release records the input key" "$key" jq -r .input_key "$tmp/out1/kitchen-base-1-linux-amd64.json"
check "the release records the contract" "1" jq -r .contract_version "$tmp/out1/kitchen-base-1-linux-amd64.json"
ks build --version 1 --out "$tmp/out1b" >/dev/null 2>&1
exact "the same image packs to the same bytes" "same" bash -c "cmp -s '$tmp/out1/kitchen-base-1-linux-amd64.oci.tar' '$tmp/out1b/kitchen-base-1-linux-amd64.oci.tar' && echo same"

# Content and platform checks: nothing reaches DIR.
echo git >"$VARIANT"
check "a layer with Git metadata is refused" "forbidden opt/src/.git" ks build --version 1 --out "$tmp/out-git"
exact "a refused build leaves no release" "0" bash -c "ls '$tmp/out-git' 2>/dev/null | wc -l"
echo arm >"$VARIANT"
check "an image for another platform is refused" "is for linux/arm64/v8, not linux/amd64" ks build --version 1 --out "$tmp/out-arm"
echo nolabel >"$VARIANT"
check "an image without this contract's label is refused" "this Sandcastle packs contract 1" ks build --version 1 --out "$tmp/out-nl"
echo clean >"$VARIANT"

# Signatures.
check "an unsigned release does not verify" "is not signed" ks verify "$tmp/out1" --allowed-signers "$tmp/signers"
check "sign" "sign: $tmp/out1/kitchen-base-1-linux-amd64.json.sig" ks sign "$tmp/out1" --key "$tmp/key"
check "verify" "verify: kitchen-base-1-linux-amd64, signed" ks verify "$tmp/out1" --allowed-signers "$tmp/signers"
check "another key's signers refuse it" "the signature is not one of" ks verify "$tmp/out1" --allowed-signers "$tmp/other-signers"
cp -r "$tmp/out1" "$tmp/ns"
rm "$tmp/ns/kitchen-base-1-linux-amd64.json.sig"
ssh-keygen -q -Y sign -f "$tmp/key" -n sandcastle-tool-bundle "$tmp/ns/kitchen-base-1-linux-amd64.json" >/dev/null 2>&1
check "a tool bundle signature is not a base signature" "the signature is not one of" ks verify "$tmp/ns" --allowed-signers "$tmp/signers"
cp -r "$tmp/out1" "$tmp/tampered"
jq '.manifest_digest = "sha256:'"$(printf 0%.0s {1..64})"'"' "$tmp/out1/kitchen-base-1-linux-amd64.json" >"$tmp/tampered/kitchen-base-1-linux-amd64.json"
check "a changed release no longer verifies" "the signature is not one of" ks verify "$tmp/tampered" --allowed-signers "$tmp/signers"

# Publish: once; the same bytes again store nothing; other bytes under the version are refused.
store=file://$tmp/store
check "publish" "stored 3" ks publish "$tmp/out1" --store "$store" --allowed-signers "$tmp/signers"
check "publishing the same release again stores nothing" "stored 0" ks publish "$tmp/out1" --store "$store" --allowed-signers "$tmp/signers"
echo rebuilt >"$VARIANT"
ks build --version 1 --out "$tmp/out1r" >/dev/null 2>&1 && ks sign "$tmp/out1r" --key "$tmp/key" >/dev/null
check "other bytes under a stored version are refused" "a version is never replaced" ks publish "$tmp/out1r" --store "$store" --allowed-signers "$tmp/signers"
echo clean >"$VARIANT"
check "a public registry is no store" "never pushed to a public registry" ks publish "$tmp/out1" --store ghcr.io/moyn-dev/kitchen-base --allowed-signers "$tmp/signers"

# Release: a stored version from the same inputs builds nothing, whatever else the commit changes.
: >"$CALLS"
check "release reuses a stored version" "builds 0" ks release --version 1 --store "$store" --key "$tmp/key" --allowed-signers "$tmp/signers"
echo 'claude = "9.9.9"' >>"$r/images/box/mise.toml"
echo "another line" >>"$r/README.md"
check "a tools-only and checkout-only change builds nothing" "builds 0" ks release --version 1 --store "$store" --key "$tmp/key" --allowed-signers "$tmp/signers"
exact "and runs no docker build" "0" builds
if [ "$(ks input-key --platform linux/amd64)" = "$key" ]; then echo "ok   the tool pins leave the input key"; else echo "FAIL the tool pins changed the input key"; bad=1; fi
echo "# a base change" >>"$r/images/kitchen-base/bootstrap.sh"
check "a base change under a released version is refused" "release a new version" ks release --version 1 --store "$store" --key "$tmp/key" --allowed-signers "$tmp/signers"
check "a base change releases as a new version" "builds 1" ks release --version 2 --store "$store" --key "$tmp/key" --allowed-signers "$tmp/signers"
exact "with one docker build" "1" builds

# Approval lists: versioned, signed, append-only.
check "approve version 1" "kitchen-base-approvals-1.json, 1 linux/amd64 sha256:" ks approve --version 1 --store "$store" --key "$tmp/key" --allowed-signers "$tmp/signers"
check "approving it again changes nothing" "list 1 already approves version 1" ks approve --version 1 --store "$store" --key "$tmp/key" --allowed-signers "$tmp/signers"
check "approve version 2: the next list keeps version 1" "kitchen-base-approvals-2.json, 1 linux/amd64 sha256:" ks approve --version 2 --store "$store" --key "$tmp/key" --allowed-signers "$tmp/signers"
check "the list records the contract" "1" jq -r .contract_version "$tmp/store/approvals/kitchen-base-approvals-2.json"
check "the list is signed" "Good \"sandcastle-kitchen-base\" signature" bash -c "ssh-keygen -Y verify -f '$tmp/signers' -I kitchen-base@sandcastle -n sandcastle-kitchen-base -s '$tmp/store/approvals/kitchen-base-approvals-2.json.sig' < '$tmp/store/approvals/kitchen-base-approvals-2.json'"
exact "list 2 names both versions" "12" jq -r '[.releases[].version] | join("")' "$tmp/store/approvals/kitchen-base-approvals-2.json"
check "a list signed by another key stops approve" "the signature is not one of" ks approve --version 2 --store "$store" --key "$tmp/other" --allowed-signers "$tmp/other-signers"

[ "$bad" = 0 ] && echo "kitchenbase.sh: all checks pass"
exit "$bad"
