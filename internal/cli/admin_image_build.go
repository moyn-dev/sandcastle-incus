package cli

import (
	"context"
	"crypto/tls"
	"fmt"
	"log"
	"net"
	"os"
	"os/signal"
	"runtime"
	"strings"
	"syscall"
	"time"

	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/api"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/controller"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/store"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
)

// imageBuildManager is the Incus side of `sc-adm image-build` (ADR-0042).
type imageBuildManager interface {
	DeployImageBuild(context.Context, incusx.ImageBuildDeployRequest) (incusx.ImageBuildDeployResult, error)
	EnrollImageBuild(context.Context, incusx.ImageBuildEnrollRequest) (incusx.ImageBuildEnrollResult, error)
	UnenrollImageBuild(ctx context.Context, installPrefix, tenant string, restart bool) error
	ImageBuildStatus(ctx context.Context, installPrefix, tenant string) (incusx.ImageBuildStatus, error)
	DestroyImageBuild(ctx context.Context, installPrefix, tenant string) error
}

func imageBuildManagerFor(config commandConfig) imageBuildManager {
	if config.imageBuild != nil {
		return config.imageBuild
	}
	return config.tenantCreator
}

func newAdminImageBuildServiceCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "image-build",
		Short: "The install's isolated image build service for the Kitchen (opt-in)",
		Long: `An opt-in service that builds a repository's Dockerfile image for the Kitchen in a
disposable worker: one unprivileged container (or VM) per attempt, in a restricted
project of its own, on a bridge whose ACL lets it reach the internet and nothing
private (no tenant network, sidecar, Auth App, Incus API or tailnet address), with
CPU, memory, disk, process and time limits and no secret. The controller Machine
serves the Kitchen over mutual TLS on its tenant address only. Nothing here is
public, and nothing changes for a Kitchen that is not enrolled: it builds in its
own builder Box as before. See docs/adr/0042-isolated-image-build-service.md.`,
	}
	command.AddCommand(newAdminImageBuildDeployCommand(config, opts), newAdminImageBuildEnrollCommand(config, opts),
		newAdminImageBuildUnenrollCommand(config), newAdminImageBuildStatusCommand(config, opts),
		newAdminImageBuildDestroyCommand(config), newAdminImageBuildServeCommand())
	return command
}

func newAdminImageBuildDeployCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var req incusx.ImageBuildDeployRequest
	var binaryPath string
	command := &cobra.Command{
		Use:   "deploy --tenant TENANT",
		Short: "Deploy a Shared Tenant's image build service, or converge it",
		Long: `Creates, or converges:
  - the build project imagebuild-<prefix>-<tenant>: restricted to unprivileged
    containers with nesting, no host devices or paths, no snapshots, the build
    network only, and at most three instances;
  - the bridge ibn-<hash> with the ACL ibn-<hash>-egress, which rejects every
    private, tailnet, loopback, link-local and special-use destination (and each
    --deny range) and lets the rest out; nothing comes in;
  - the worker image image-build-worker: --worker-source with Docker installed;
  - the controller Machine (--machine in --project) running ` + "`sc-adm image-build serve`" + `,
    with an Incus certificate restricted to the build project alone, listening
    with mutual TLS on its tenant address, port ` + fmt.Sprint(api.DefaultPort) + `.
Running it again changes only what differs. Then enroll the Kitchen with
` + "`sc-adm image-build enroll`" + `.`,
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			ctx := cmd.Context()
			if req.Tenant == "" {
				return fmt.Errorf("--tenant is required")
			}
			config, err := detectAdminPrefix(ctx, config, req.Tenant)
			if err != nil {
				return err
			}
			req.InstallPrefix = config.adminConfig.IncusProjectPrefix
			req.Binary = imageBuildBinary(binaryPath)
			result, err := imageBuildManagerFor(config).DeployImageBuild(ctx, req)
			if err != nil {
				return err
			}
			text := fmt.Sprintf("Image build service of %s: %s/%s at %s\nServer certificate %s\nWorkers: %s in %s on %s\n",
				result.Tenant, result.Project, result.Machine, result.Address, result.ServerFingerprint, result.WorkerType, result.BuildProject, result.Network)
			if len(result.Changed) == 0 {
				text += "Nothing changed."
			} else {
				text += "Changed: " + strings.Join(result.Changed, ", ")
			}
			text += "\nNext: sc-adm image-build enroll --tenant " + result.Tenant
			return writeOutput(config.stdout, opts.output, text, result)
		},
	}
	f := command.Flags()
	f.StringVar(&req.Tenant, "tenant", "", "Shared Tenant whose Kitchen the service builds for")
	f.StringVar(&req.ServicesProject, "project", incusx.KitchenDefaultServicesProject, "project of the Shared Tenant the controller's Machine lives in")
	f.StringVar(&req.Machine, "machine", incusx.ImageBuildDefaultMachine, "name of the controller's Machine")
	f.StringVar(&req.MachineImage, "machine-image", incusx.ImageBuildDefaultMachineImage, "image the controller's Machine is created from")
	f.StringVar(&req.WorkerSource, "worker-source", incusx.ImageBuildDefaultWorkerSource, "image the worker image is made from (Docker is installed on it)")
	f.BoolVar(&req.RefreshWorkerImage, "refresh-worker-image", false, "make the worker image again")
	f.StringVar(&req.WorkerType, "worker-type", "container", "container (unprivileged, nested) or virtual-machine (needs KVM on the host)")
	f.IntVar(&req.CPUs, "cpus", 2, "CPUs of one worker")
	f.IntVar(&req.MemoryMiB, "memory-mib", 4096, "memory of one worker, MiB")
	f.IntVar(&req.DiskGiB, "disk-gib", 30, "root disk of one worker, GiB (a size limit where the storage driver has one)")
	f.IntVar(&req.Processes, "processes", 4000, "processes of one worker (containers)")
	f.IntVar(&req.BuildMinutes, "build-minutes", 30, "time one attempt may take, from the worker's create to the packaged image")
	f.StringSliceVar(&req.Deny, "deny", nil, "more destinations (CIDR) workers must not reach, such as the host's public address")
	f.StringVar(&req.Subnet, "subnet", "", "the build bridge's address and prefix, such as 10.249.0.1/24 (default: a free range Incus picks)")
	f.StringVar(&req.IncusAddress, "incus-address", "", "https URL the controller reaches Incus at (default: the tenant network's gateway)")
	f.StringVar(&binaryPath, "binary", "", "linux sc-adm binary for the controller's architecture (default: this one, when it is a linux build of that architecture)")
	return command
}

// imageBuildBinary answers the binary the controller runs: --binary, else this executable when it fits.
func imageBuildBinary(path string) func(arch string) ([]byte, error) {
	return func(arch string) ([]byte, error) {
		if path != "" {
			return os.ReadFile(path)
		}
		if runtime.GOOS != "linux" || runtime.GOARCH != arch {
			return nil, fmt.Errorf("the controller's Machine is linux/%s and this sc-adm is %s/%s: pass --binary with a linux/%s build", arch, runtime.GOOS, runtime.GOARCH, arch)
		}
		self, err := os.Executable()
		if err != nil {
			return nil, err
		}
		return os.ReadFile(self)
	}
}

func newAdminImageBuildEnrollCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var req incusx.ImageBuildEnrollRequest
	var noRestart bool
	command := &cobra.Command{
		Use:   "enroll --tenant TENANT",
		Short: "Let the tenant's Kitchen build Dockerfile images on the image build service",
		Long: `Makes the Kitchen's own key pair on its Machine (the key never leaves it), admits
its certificate on the controller for the Kitchen's Launch Project only, writes
the Kitchen's service.json (the controller's address and pinned certificate),
and sets ` + incusx.KitchenImageBuildEnv + ` for the Kitchen's services with a systemd
drop-in, then restarts them as a deploy does (--no-restart leaves that to you).
A ` + "`sc-adm kitchen deploy`" + ` keeps the drop-in. ` + "`sc-adm image-build unenroll`" + ` turns it off.`,
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			ctx := cmd.Context()
			if req.Tenant == "" {
				return fmt.Errorf("--tenant is required")
			}
			config, err := detectAdminPrefix(ctx, config, req.Tenant)
			if err != nil {
				return err
			}
			req.InstallPrefix, req.Restart = config.adminConfig.IncusProjectPrefix, !noRestart
			result, err := imageBuildManagerFor(config).EnrollImageBuild(ctx, req)
			if err != nil {
				return err
			}
			text := fmt.Sprintf("Enrolled the Kitchen %s for the Launch Project %s\nClient certificate %s, valid until %s\nService %s, directory %s",
				result.Kitchen, result.LaunchProject, result.ClientFingerprint, result.NotAfter.Format(time.RFC3339), result.Address, result.ServiceDir)
			return writeOutput(config.stdout, opts.output, text, result)
		},
	}
	command.Flags().StringVar(&req.Tenant, "tenant", "", "Shared Tenant of the Kitchen and the service")
	command.Flags().StringVar(&req.GitHubHost, "github-host", "github.com", "the Kitchen's GitHub host; builds of two hosts never share a key")
	command.Flags().IntVar(&req.Days, "days", 365, "how long the Kitchen's client certificate is valid")
	command.Flags().BoolVar(&noRestart, "no-restart", false, "do not restart the Kitchen's services")
	return command
}

func newAdminImageBuildUnenrollCommand(config commandConfig) *cobra.Command {
	var tenantName string
	var noRestart bool
	command := &cobra.Command{
		Use:   "unenroll --tenant TENANT",
		Short: "Turn the Kitchen's setting off and revoke its enrollment; it builds in its own builder Box again",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			if tenantName == "" {
				return fmt.Errorf("--tenant is required")
			}
			config, err := detectAdminPrefix(cmd.Context(), config, tenantName)
			if err != nil {
				return err
			}
			if err := imageBuildManagerFor(config).UnenrollImageBuild(cmd.Context(), config.adminConfig.IncusProjectPrefix, tenantName, !noRestart); err != nil {
				return err
			}
			fmt.Fprintln(config.stdout, "The Kitchen of "+tenantName+" builds in its own builder Box again; its enrollment is revoked.")
			return nil
		},
	}
	command.Flags().StringVar(&tenantName, "tenant", "", "Shared Tenant of the Kitchen")
	command.Flags().BoolVar(&noRestart, "no-restart", false, "do not restart the Kitchen's services")
	return command
}

func newAdminImageBuildStatusCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var tenantName string
	command := &cobra.Command{
		Use:   "status --tenant TENANT",
		Short: "Show a tenant's image build service: its Machine, workers, enrollments and egress rules",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			if tenantName == "" {
				return fmt.Errorf("--tenant is required")
			}
			config, err := detectAdminPrefix(cmd.Context(), config, tenantName)
			if err != nil {
				return err
			}
			st, err := imageBuildManagerFor(config).ImageBuildStatus(cmd.Context(), config.adminConfig.IncusProjectPrefix, tenantName)
			if err != nil {
				return err
			}
			r := st.Record
			text := fmt.Sprintf("Controller %s/%s: %s, at %s\nServer certificate %s\nBuild project %s, network %s, workers now: %d",
				r.Project, r.Machine, st.State, r.Address, r.ServerFingerprint, r.BuildProject, r.Network, len(st.Workers))
			for _, e := range st.Enrollments {
				text += fmt.Sprintf("\nEnrolled: %s for %s until %s (%s)", e.Fingerprint, e.LaunchProject, e.NotAfter.Format(time.RFC3339), e.Label)
			}
			for _, rule := range st.Egress {
				text += "\nEgress " + rule.Action + " " + rule.Destination
			}
			return writeOutput(config.stdout, opts.output, text, st)
		},
	}
	command.Flags().StringVar(&tenantName, "tenant", "", "Shared Tenant of the service")
	return command
}

func newAdminImageBuildDestroyCommand(config commandConfig) *cobra.Command {
	var tenantName string
	var yes bool
	command := &cobra.Command{
		Use:   "destroy --tenant TENANT --yes",
		Short: "Remove the image build service: Kitchen setting, controller, workers, build project, network, ACL and certificate",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			if tenantName == "" || !yes {
				return fmt.Errorf("--tenant and --yes are required")
			}
			config, err := detectAdminPrefix(cmd.Context(), config, tenantName)
			if err != nil {
				return err
			}
			if err := imageBuildManagerFor(config).DestroyImageBuild(cmd.Context(), config.adminConfig.IncusProjectPrefix, tenantName); err != nil {
				return err
			}
			fmt.Fprintln(config.stdout, "Removed the image build service of "+tenantName+". The Kitchen builds in its own builder Box again.")
			return nil
		},
	}
	command.Flags().StringVar(&tenantName, "tenant", "", "Shared Tenant of the service")
	command.Flags().BoolVar(&yes, "yes", false, "confirm the removal")
	return command
}

// newAdminImageBuildServeCommand is the controller itself, run by its unit on the controller's Machine.
func newAdminImageBuildServeCommand() *cobra.Command {
	var path string
	command := &cobra.Command{
		Use:    "serve --config PATH",
		Short:  "Run the image build controller (its systemd unit runs this)",
		Args:   cobra.NoArgs,
		Hidden: true,
		RunE: func(cmd *cobra.Command, _ []string) error {
			cfg, err := controller.ReadConfig(path)
			if err != nil {
				return err
			}
			ctx, stop := signal.NotifyContext(cmd.Context(), os.Interrupt, syscall.SIGTERM)
			defer stop()
			return serveImageBuild(ctx, cfg)
		},
	}
	command.Flags().StringVar(&path, "config", "", "the controller's configuration file")
	_ = command.MarkFlagRequired("config")
	return command
}

func serveImageBuild(ctx context.Context, cfg controller.Config) error {
	if err := os.MkdirAll(cfg.DataDir, 0o700); err != nil {
		return err
	}
	st, err := store.Open(ctx, cfg.DBPath(), store.Options{})
	if err != nil {
		return err
	}
	defer st.Close()
	hosts := []string{"localhost"}
	if addrs, err := net.InterfaceAddrs(); err == nil {
		for _, a := range addrs {
			if ipnet, ok := a.(*net.IPNet); ok && !ipnet.IP.IsLoopback() {
				hosts = append(hosts, ipnet.IP.String())
			}
		}
	}
	id := cfg.Identity()
	if _, _, err := id.Ensure("sandcastle-image-build-controller", hosts, 10*365*24*time.Hour, false, time.Now()); err != nil {
		return err
	}
	pair, err := tls.LoadX509KeyPair(id.CertFile, id.KeyFile)
	if err != nil {
		return err
	}
	svc := controller.NewService(cfg, st)
	srv := controller.NewServer(svc, controller.NewEnrollments(cfg.EnrollmentsPath()))
	l, err := tls.Listen("tcp", cfg.Listen, srv.TLSConfig(pair))
	if err != nil {
		return err
	}
	log.Printf("image-build: %s/%s listening on %s, execution %s", cfg.Install, cfg.Tenant, cfg.Listen, cfg.Execution)
	errs := make(chan error, 2)
	go func() { errs <- srv.Serve(ctx, l) }()
	if cfg.Execution == api.ExecutionIsolated {
		workers, err := incusx.ConnectImageBuildWorkers(cfg.Worker.IncusDir, cfg.Worker.Remote, cfg.Worker.Project)
		if err != nil {
			return err
		}
		host, _ := os.Hostname()
		exec := controller.NewExecutor(cfg, st, workers, fmt.Sprintf("%s:%d", host, os.Getpid()), log.Printf)
		go func() { errs <- exec.Run(ctx) }()
	}
	select {
	case <-ctx.Done():
		return nil
	case err := <-errs:
		return err
	}
}
