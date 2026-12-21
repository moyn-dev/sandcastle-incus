package cli

import (
	"context"
	"encoding/json"
	"encoding/pem"
	"fmt"
	"io"
	"os"
	"os/signal"
	"path/filepath"
	"syscall"
	"time"

	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/api"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/client"
)

// sc image build remote and sc image build service: the Kitchen's client of an install's image build controller
// (#472, ADR-0042). Every command reads one service directory, which holds the client's own key pair and the
// service.json that `sc-adm image-build enroll` wrote. No Incus credential is used.

func newImageBuildRemoteCommand(config commandConfig) *cobra.Command {
	var service, out, requestID string
	var repositoryID int64
	var refresh bool
	var build api.Build
	command := &cobra.Command{
		Use:   "remote --service DIR --key KEY --recipe PATH --commit SHA --repository-id N --request-id ID --out DIR",
		Short: "Build a Machine image on the install's image build service",
		Long: `Send the build tar on stdin (base/, recipe/<PATH>, context/) to the image build
service named by DIR/service.json, follow its log on stdout, and when the
isolated worker's image is ready fetch metadata.tar and rootfs.tar.zst into
--out and check their fingerprint. OUT/result.json says what happened, also on
failure: {"ok":true,"fingerprint":…,"phases":[…]} or
{"ok":false,"phase":…,"code":…,"message":…}. The same --request-id answers the
same build again. SIGINT or SIGTERM stops following and cancels this request's
interest in the build; a build no other request follows stops.`,
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			if out == "" || service == "" {
				return fmt.Errorf("--service and --out are required")
			}
			if e := build.Validate(); e != nil {
				return e
			}
			if repositoryID <= 0 {
				return fmt.Errorf("--repository-id must be positive")
			}
			tar, err := io.ReadAll(io.LimitReader(cmd.InOrStdin(), api.MaxContextTarBytes+1))
			if err != nil {
				return err
			}
			if len(tar) > api.MaxContextTarBytes {
				return fmt.Errorf("the build tar on stdin is larger than %d bytes", api.MaxContextTarBytes)
			}
			if err := os.MkdirAll(out, 0o755); err != nil {
				return err
			}
			ctx, stop := signal.NotifyContext(cmd.Context(), os.Interrupt, syscall.SIGTERM)
			defer stop()
			var res client.Result
			c, err := client.Open(service)
			if err != nil {
				res = client.Result{Phase: "builder", Code: "unavailable", Message: err.Error()}
			} else {
				res = c.Run(ctx, client.RunRequest{RepositoryID: repositoryID, RequestID: requestID, Refresh: refresh, Build: build, Tar: tar, Out: out},
					config.stdout)
			}
			if err := writeResult(filepath.Join(out, client.ResultFile), res); err != nil {
				return err
			}
			if !res.OK {
				return fmt.Errorf("the image build service did not build the image (%s, %s): %s", res.Phase, res.Code, res.Message)
			}
			fmt.Fprintf(config.stdout, "-- fetched %s, fingerprint %s\n", out, res.Fingerprint)
			return nil
		},
	}
	command.Flags().StringVar(&service, "service", "", "the service directory (service.json, certificate.pem, key.pem)")
	command.Flags().StringVar(&out, "out", "", "directory for metadata.tar, rootfs.tar.zst and result.json")
	command.Flags().StringVar(&build.Key, "key", "", "the build key, 64 hex digits")
	command.Flags().StringVar(&build.RecipePath, "recipe", "", "the Dockerfile's repository path, as under recipe/ in the tar")
	command.Flags().StringVar(&build.Commit, "commit", "", "the commit the build files were read at")
	command.Flags().StringVar(&build.Architecture, "arch", hostDockerArch(), "the image's architecture, amd64 or arm64")
	command.Flags().Int64Var(&repositoryID, "repository-id", 0, "GitHub's ID of the repository")
	command.Flags().StringVar(&requestID, "request-id", "", "an ID unique to this request; the same ID answers the same build again")
	command.Flags().BoolVar(&refresh, "refresh", false, "build a new generation even when one is ready")
	return command
}

func hostDockerArch() string {
	if a := platformOrHost(""); len(a) > len("linux/") {
		return a[len("linux/"):]
	}
	return "amd64"
}

func writeResult(path string, res client.Result) error {
	data, err := json.MarshalIndent(res, "", "  ")
	if err != nil {
		return err
	}
	tmp := path + ".partial"
	if err := os.WriteFile(tmp, append(data, '\n'), 0o644); err != nil {
		return err
	}
	return os.Rename(tmp, path)
}

func newImageBuildServiceCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "service",
		Short: "The client side of the install's image build service",
	}
	var service string
	var repositoryID int64
	var jobID, requestID string
	var after int64
	withService := func(c *cobra.Command) {
		c.Flags().StringVar(&service, "service", "", "the service directory")
		_ = c.MarkFlagRequired("service")
	}
	withJob := func(c *cobra.Command) {
		withService(c)
		c.Flags().Int64Var(&repositoryID, "repository-id", 0, "GitHub's ID of the repository")
		c.Flags().StringVar(&jobID, "job", "", "the job ID")
	}
	open := func(ctx context.Context) (*client.Client, context.Context, context.CancelFunc, error) {
		c, err := client.Open(service)
		if err != nil {
			return nil, nil, nil, err
		}
		ctx, cancel := context.WithTimeout(ctx, time.Minute)
		return c, ctx, cancel, nil
	}

	identity := &cobra.Command{
		Use:   "identity --dir DIR",
		Short: "Make this client's key pair in DIR, if it has none, and print its certificate",
		Long: `Make an ECDSA key pair in DIR (key.pem, mode 0600, never leaves this
computer; certificate.pem) unless one is there, and print the certificate and
its fingerprint for ` + "`sc-adm image-build enroll`" + `. --rotate makes a new pair.`,
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			rotate, _ := cmd.Flags().GetBool("rotate")
			days, _ := cmd.Flags().GetInt("days")
			if days < 1 || days > 3650 {
				return fmt.Errorf("--days must be 1 to 3650")
			}
			cert, made, err := api.IdentityIn(service).Ensure("sandcastle-image-build-client", nil, time.Duration(days)*24*time.Hour, rotate, time.Now())
			if err != nil {
				return err
			}
			out := map[string]any{
				"fingerprint": api.Fingerprint(cert.Raw), "not_after": cert.NotAfter.UTC(), "made": made,
				"certificate": string(pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: cert.Raw})),
			}
			text := fmt.Sprintf("Certificate %s, valid until %s\nEnroll it with: sc-adm image-build enroll", out["fingerprint"], cert.NotAfter.UTC().Format(time.RFC3339))
			return writeOutput(config.stdout, opts.output, text, out)
		},
	}
	identity.Flags().StringVar(&service, "dir", "", "the service directory")
	_ = identity.MarkFlagRequired("dir")
	identity.Flags().Bool("rotate", false, "make a new key pair even when one exists")
	identity.Flags().Int("days", 365, "how long the certificate is valid")

	info := &cobra.Command{
		Use:   "info --service DIR",
		Short: "Show what the image build service offers this client",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			c, ctx, cancel, err := open(cmd.Context())
			if err != nil {
				return err
			}
			defer cancel()
			svc, err := c.Info(ctx)
			if err != nil {
				return err
			}
			text := fmt.Sprintf("Controller %s at %s\nExecution: %s\nLaunch Project: %s\nArchitecture: %s\nCredential valid until %s",
				svc.ControllerID, c.Service.Address, svc.Execution, svc.Project, svc.Architecture, svc.ExpiresAt.Format(time.RFC3339))
			return writeOutput(config.stdout, opts.output, text, svc)
		},
	}
	withService(info)

	status := &cobra.Command{
		Use:   "status --service DIR --repository-id N --job ID",
		Short: "Show a build job",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			c, ctx, cancel, err := open(cmd.Context())
			if err != nil {
				return err
			}
			defer cancel()
			job, err := c.Status(ctx, api.JobRequest{Handle: c.Handle(repositoryID), JobID: jobID})
			if err != nil {
				return err
			}
			text := fmt.Sprintf("Job %s: %s", job.ID, job.State)
			if job.ErrorCode != "" {
				text += " (" + job.ErrorCode + ")"
			}
			if job.Version != nil {
				text += "\nImage " + job.Version.Fingerprint
			}
			return writeOutput(config.stdout, opts.output, text, job)
		},
	}
	withJob(status)

	logs := &cobra.Command{
		Use:   "logs --service DIR --repository-id N --job ID",
		Short: "Print a build job's retained, redacted log",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			c, ctx, cancel, err := open(cmd.Context())
			if err != nil {
				return err
			}
			defer cancel()
			page, err := c.Logs(ctx, api.LogsRequest{Handle: c.Handle(repositoryID), JobID: jobID, After: after})
			if err != nil {
				return err
			}
			text := ""
			for _, l := range page.Lines {
				text += l.Line + "\n"
			}
			return writeOutput(config.stdout, opts.output, text+"-- "+page.State, page)
		},
	}
	withJob(logs)
	logs.Flags().Int64Var(&after, "after", 0, "print the lines after this sequence number")

	cancelCmd := &cobra.Command{
		Use:   "cancel --service DIR --repository-id N (--request-id ID | --job ID)",
		Short: "Stop following a request's build, or cancel a whole job",
		Long: `--request-id detaches the subscription that request made; the build stops
when no other request follows it. --job cancels the whole job. A request the
service never saw has nothing to cancel, which is no error.`,
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			if (requestID == "") == (jobID == "") {
				return fmt.Errorf("name one of --request-id and --job")
			}
			c, ctx, cancel, err := open(cmd.Context())
			if err != nil {
				return err
			}
			defer cancel()
			req := api.CancelRequest{Handle: c.Handle(repositoryID), RequestID: requestID}
			if requestID == "" {
				req.JobID = jobID
			}
			got, err := c.Cancel(ctx, req)
			if err != nil {
				return err
			}
			text := "Nothing to cancel"
			if got.JobID != "" {
				text = fmt.Sprintf("Job %s: %s", got.JobID, got.State)
			}
			return writeOutput(config.stdout, opts.output, text, got)
		},
	}
	withJob(cancelCmd)
	cancelCmd.Flags().StringVar(&requestID, "request-id", "", "the request whose build to stop following")

	command.AddCommand(identity, info, status, logs, cancelCmd)
	return command
}
