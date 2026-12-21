// Package worker runs one build attempt in a disposable Incus instance of the build project (#472, ADR-0042):
// create the worker, hand it the build tar on stdin, build the Kitchen base and the recipe with Docker, and
// stream `docker export` of a container that is created and never started into the Machine image packaging. The
// worker holds no credential: its only input is the tar, and its only output is its exit code, its log and the
// export stream. It is deleted on every way out.
package worker

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io"
	"strings"
)

// Incus is what an attempt needs of the build project. Every method is idempotent where it can be: Delete of a
// missing instance succeeds.
type Incus interface {
	// Launch creates and starts an instance of spec.
	Launch(ctx context.Context, spec Spec) error
	// Exec runs command in the instance and answers its exit code. It returns when ctx ends; the caller then
	// deletes the instance, which ends the command.
	Exec(ctx context.Context, name string, command []string, stdin io.Reader, stdout, stderr io.Writer) (int, error)
	// Delete stops and deletes the instance.
	Delete(ctx context.Context, name string) error
	// List names the instances whose names start with prefix.
	List(ctx context.Context, prefix string) ([]string, error)
}

// Spec is one worker: the image, the network and the bounds. Nothing else is attached: no disk but its root, no
// device, no profile but the build project's default (root on the pool with its size, eth0 on the build
// network), no proxy, no secret.
type Spec struct {
	Name      string
	Image     string
	Type      string // container or virtual-machine
	Network   string
	CPUs      int
	MemoryMiB int
	Processes int
	// Labels are recorded on the instance as user.sandcastle.image-build.<key>.
	Labels map[string]string
}

// Prefix starts every worker's name, so a sweep finds what a crash left.
const Prefix = "ibw-"

// Name is the worker of one attempt: the job and the owner epoch, so a requeued attempt never meets the
// instance of the lapsed one.
func Name(jobID string, epoch int64) string {
	sum := sha256.Sum256([]byte(fmt.Sprintf("%s@%d", jobID, epoch)))
	return Prefix + hex.EncodeToString(sum[:])[:20]
}

// Ready waits for the worker's init to finish booting and for Docker to answer.
var Ready = []string{"/bin/sh", "-c", `i=0
while [ $i -lt 180 ]; do
  case "$(systemctl is-system-running 2>/dev/null)" in running|degraded) break;; esac
  i=$((i+1)); sleep 1
done
systemctl start docker.service >/dev/null 2>&1
i=0
while [ $i -lt 60 ]; do docker info >/dev/null 2>&1 && exit 0; i=$((i+1)); sleep 1; done
echo '!! the worker has no running Docker daemon'
exit 11`}

// Work is where the worker keeps the build tar's files.
const Work = "/work"

// Unpack writes the build tar from stdin under Work. Owners are not taken from the tar.
var Unpack = []string{"/bin/sh", "-c", "set -e; rm -rf " + Work + "; mkdir -p " + Work + "; tar -x --no-same-owner -C " + Work}

// BaseTag is the tag the Kitchen base is built under; a recipe's last stage starts FROM it.
const BaseTag = "sandcastle/kitchen-base:1"

const candidateTag = "kitchen-dockerfile:candidate"

// Build builds the base and the recipe and refuses what no Machine image may be. Each refusal has its own exit
// code, which Refusal names: the Kitchen's builder used the same codes.
func Build(recipePath string) []string {
	return []string{"/bin/bash", "-c", fmt.Sprintf(`set -u
cd %[1]s || exit 10
echo '-- base: docker build -t %[2]s'
docker build -t %[2]s base 2>&1 || exit 12
echo '-- recipe: docker build'
docker build -t %[3]s -f recipe/%[4]s context 2>&1 || exit 13
base=$(docker image inspect -f '{{json .RootFS.Layers}}' %[2]s)
final=$(docker image inspect -f '{{json .RootFS.Layers}}' %[3]s)
case "$final" in "${base%%]}"*) ;; *)
  echo '!! the final image does not derive from %[2]s: its last stage must start FROM %[2]s'; exit 14 ;;
esac
volumes=$(docker image inspect -f '{{json .Config.Volumes}}' %[3]s)
case "$volumes" in null|'{}') ;; *)
  echo "!! the image declares VOLUME $volumes: a Box's storage is its own root and the Launch Project's mounts. Remove VOLUME from the Dockerfile and its base stages"; exit 15 ;;
esac
echo '-- built'
`, Work, BaseTag, candidateTag, shellQuote(recipePath))}
}

// Export writes the final image's root filesystem to stdout, from a container that is created and never
// started.
var Export = []string{"/bin/sh", "-c", `id=$(docker create ` + candidateTag + ` /never-run) && docker export "$id"`}

// Refusal names a build exit code.
func Refusal(code int) string {
	switch code {
	case 10:
		return "the build files are not on the worker."
	case 11:
		return "the worker has no running Docker daemon."
	case 12:
		return "docker build of " + BaseTag + " failed; the log has the end of Docker's output."
	case 13:
		return "docker build of the repository's Dockerfile failed; the log has the end of Docker's output."
	case 14:
		return "the final image does not derive from " + BaseTag + ". Its last stage must start FROM " + BaseTag + "."
	case 15:
		return "the Dockerfile declares VOLUME, which a Box does not provision. Remove it."
	}
	return fmt.Sprintf("the worker's build ended with exit %d.", code)
}

func shellQuote(s string) string {
	return "'" + strings.ReplaceAll(s, "'", `'\''`) + "'"
}
