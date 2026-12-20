package incusx

import (
	"context"
	"fmt"
	"io"
	"net/http"
	"path/filepath"
	"strconv"
	"strings"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/worker"
)

// ImageBuildWorkers is the build project as the image build controller reaches it, with its restricted
// certificate (ADR-0042). It implements worker.Incus.
type ImageBuildWorkers struct {
	server incus.InstanceServer
}

// ConnectImageBuildWorkers connects with the Incus configuration in dir (config.yml, client.crt, client.key and
// servercerts/) to remote's project.
func ConnectImageBuildWorkers(dir, remote, project string) (*ImageBuildWorkers, error) {
	server, err := connectConfiguredRemote(nil, filepath.Clean(dir), remote)
	if err != nil {
		return nil, err
	}
	return &ImageBuildWorkers{server: server.UseProject(project)}, nil
}

// ImageBuildWorkerPost is the instance a worker.Spec creates: the build project's default profile (root disk
// with its size, eth0 on the build network), the network named once more on eth0 so the instance cannot land
// elsewhere, the bounds, nesting for Docker in a container, and no privilege.
func ImageBuildWorkerPost(spec worker.Spec) api.InstancesPost {
	config := map[string]string{
		"limits.cpu":         strconv.Itoa(spec.CPUs),
		"limits.memory":      strconv.Itoa(spec.MemoryMiB) + "MiB",
		"boot.autostart":     "false",
		"security.protected": "false",
	}
	kind := api.InstanceTypeContainer
	if spec.Type == string(api.InstanceTypeVM) {
		kind = api.InstanceTypeVM
		config["security.secureboot"] = "false"
	} else {
		config["limits.processes"] = strconv.Itoa(spec.Processes)
		config["security.nesting"] = "true"
		config["security.privileged"] = "false"
		config["security.syscalls.intercept.mknod"] = "true"
		config["security.syscalls.intercept.setxattr"] = "true"
	}
	for k, v := range spec.Labels {
		config["user.sandcastle.image-build."+k] = v
	}
	return api.InstancesPost{
		Name:   spec.Name,
		Type:   kind,
		Source: api.InstanceSource{Type: "image", Alias: spec.Image},
		Start:  true,
		InstancePut: api.InstancePut{
			Profiles: []string{"default"},
			Config:   config,
			Devices: map[string]map[string]string{
				"eth0": {"type": "nic", "network": spec.Network, "name": "eth0"},
			},
		},
	}
}

func (w *ImageBuildWorkers) Launch(ctx context.Context, spec worker.Spec) error {
	op, err := w.server.CreateInstance(ImageBuildWorkerPost(spec))
	if err != nil {
		return err
	}
	return waitOp(ctx, op)
}

func (w *ImageBuildWorkers) Exec(ctx context.Context, name string, command []string, stdin io.Reader, stdout, stderr io.Writer) (int, error) {
	dataDone := make(chan bool)
	op, err := w.server.ExecInstance(name, api.InstanceExecPost{Command: command, WaitForWS: true},
		&incus.InstanceExecArgs{Stdin: io.NopCloser(stdin), Stdout: stdout, Stderr: stderr, DataDone: dataDone})
	if err != nil {
		return -1, err
	}
	if err := waitOp(ctx, op); err != nil {
		return -1, err
	}
	select {
	case <-dataDone:
	case <-ctx.Done():
		return -1, ctx.Err()
	}
	code, ok := op.Get().Metadata["return"].(float64)
	if !ok {
		return -1, fmt.Errorf("the exec of %s answered no exit code", name)
	}
	return int(code), nil
}

func (w *ImageBuildWorkers) Delete(ctx context.Context, name string) error {
	op, err := w.server.UpdateInstanceState(name, api.InstanceStatePut{Action: "stop", Force: true, Timeout: -1}, "")
	switch {
	case api.StatusErrorCheck(err, http.StatusNotFound):
		return nil
	case err == nil:
		_ = waitOp(ctx, op)
	}
	op, err = w.server.DeleteInstance(name)
	if api.StatusErrorCheck(err, http.StatusNotFound) {
		return nil
	}
	if err != nil {
		return err
	}
	if err := waitOp(ctx, op); err != nil && !strings.Contains(err.Error(), "not found") {
		return err
	}
	return nil
}

func (w *ImageBuildWorkers) List(ctx context.Context, prefix string) ([]string, error) {
	names, err := w.server.GetInstanceNames(api.InstanceTypeAny)
	if err != nil {
		return nil, err
	}
	var out []string
	for _, name := range names {
		if strings.HasPrefix(name, prefix) {
			out = append(out, name)
		}
	}
	return out, nil
}

// waitOp waits for op or ctx, whichever ends first. An operation left running when ctx ends is cancelled when
// Incus allows it; the caller deletes the instance either way.
func waitOp(ctx context.Context, op incus.Operation) error {
	done := make(chan error, 1)
	go func() { done <- op.Wait() }()
	select {
	case err := <-done:
		return err
	case <-ctx.Done():
		_ = op.Cancel()
		return ctx.Err()
	}
}

var _ worker.Incus = (*ImageBuildWorkers)(nil)
