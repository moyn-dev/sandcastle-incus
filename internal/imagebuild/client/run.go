package client

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/api"
	"github.com/moyn-dev/sandcastle-incus/internal/machineimage"
)

// ResultFile is the file Run writes into its output directory whatever happens, unless it is killed.
const ResultFile = "result.json"

// Phase timing as the controller logs it: "phase-done <phase> <seconds>".
const phaseDone = "phase-done "

// Result is what `sc image build remote` reports in ResultFile. On success the directory also holds the split
// image, whose Incus fingerprint is Fingerprint.
type Result struct {
	OK              bool        `json:"ok"`
	JobID           string      `json:"job_id,omitempty"`
	Fingerprint     string      `json:"fingerprint,omitempty"`
	SHA256          string      `json:"sha256,omitempty"`
	Architecture    string      `json:"architecture,omitempty"`
	ContractVersion int         `json:"contract_version,omitempty"`
	Phases          []PhaseTime `json:"phases,omitempty"`
	// Phase, Code and Message say why a build failed. Phase is builder, context, build or package.
	Phase   string `json:"phase,omitempty"`
	Code    string `json:"code,omitempty"`
	Message string `json:"message,omitempty"`
}

// PhaseTime is how long one phase took.
type PhaseTime struct {
	Phase   string `json:"phase"`
	Seconds int    `json:"seconds"`
}

// RunRequest is one build as the Kitchen asks for it.
type RunRequest struct {
	RepositoryID int64
	RequestID    string
	Refresh      bool
	Build        api.Build
	Tar          []byte
	Out          string
	// Poll is the pause between two reads of the log.
	Poll time.Duration
}

// Run submits a build, prints the job's log to progress as it grows, and on ready fetches the image into Out
// and checks its fingerprint. A cancelled ctx detaches this request's subscription, so a build nobody else
// follows stops. It never returns an error: every way out is a Result.
func (c *Client) Run(ctx context.Context, req RunRequest, progress io.Writer) Result {
	if req.Poll <= 0 {
		req.Poll = 2 * time.Second
	}
	sub, err := c.submit(ctx, req)
	if err != nil {
		return failure("", "builder", err)
	}
	if sub.Outcome == "hit" {
		// A verified version exists but its files are not kept for this request: ask for a fresh one.
		fmt.Fprintln(progress, "-- the service holds this key's image already; building it again to fetch it")
		req.Refresh, req.RequestID = true, req.RequestID+"-again"
		if sub, err = c.submit(ctx, req); err != nil {
			return failure("", "builder", err)
		}
	}
	verb := "queued"
	if sub.Outcome == "joined" {
		verb = "joined the build that runs"
	}
	if sub.Replayed {
		verb += " (the same request as before)"
	}
	fmt.Fprintf(progress, "-- build service %s: job %s %s\n", c.Service.Address, sub.JobID, verb)

	res := Result{JobID: sub.JobID}
	job, err := c.follow(ctx, req, sub, &res, progress)
	if err != nil {
		if ctx.Err() != nil {
			c.detach(req.RepositoryID, sub, progress)
			return failure(sub.JobID, "build", errors.New("the build was stopped before it finished"))
		}
		return failure(sub.JobID, "build", err)
	}
	switch job.State {
	case "ready":
	case "cancelled":
		res.OK, res.Phase, res.Code = false, "build", "cancelled"
		res.Message = "the build was cancelled."
		return res
	default:
		res.OK = false
		res.Phase, res.Code = phaseOf(job.ErrorCode), job.ErrorCode
		if res.Message == "" {
			res.Message = "the build service ended the build: " + job.ErrorCode + "."
		}
		return res
	}
	if job.Version == nil {
		return failure(sub.JobID, "package", errors.New("the build is ready but names no image"))
	}
	if err := c.fetch(ctx, req, job, &res); err != nil {
		return failure(sub.JobID, "package", err)
	}
	res.OK = true
	return res
}

func (c *Client) submit(ctx context.Context, req RunRequest) (*api.Submission, error) {
	return c.Submit(ctx, api.SubmitRequest{Handle: c.Handle(req.RepositoryID), RequestID: req.RequestID, Refresh: req.Refresh, Build: req.Build}, req.Tar)
}

// follow prints the log until the job ends, collecting the phases' times and the last refusal line.
func (c *Client) follow(ctx context.Context, req RunRequest, sub *api.Submission, res *Result, progress io.Writer) (*api.Job, error) {
	var after int64
	for {
		page, err := c.Logs(ctx, api.LogsRequest{Handle: c.Handle(req.RepositoryID), JobID: sub.JobID, After: after})
		if err != nil {
			return nil, err
		}
		for _, line := range page.Lines {
			if rest, ok := strings.CutPrefix(line.Line, phaseDone); ok {
				name, secs, _ := strings.Cut(rest, " ")
				n, _ := strconv.Atoi(secs)
				res.Phases = append(res.Phases, PhaseTime{Phase: name, Seconds: n})
				continue
			}
			if msg, ok := strings.CutPrefix(line.Line, "!! "); ok {
				res.Message = msg
			}
			fmt.Fprintln(progress, line.Line)
		}
		if page.Dropped {
			fmt.Fprintln(progress, "-- older lines were dropped by the service's log cap")
		}
		after = page.Next
		if page.Done {
			return c.Status(ctx, api.JobRequest{Handle: c.Handle(req.RepositoryID), JobID: sub.JobID, SubscriptionID: sub.SubscriptionID})
		}
		select {
		case <-ctx.Done():
			return nil, ctx.Err()
		case <-time.After(req.Poll):
		}
	}
}

// detach cancels this request's subscription after ctx ended, with a short time of its own.
func (c *Client) detach(repositoryID int64, sub *api.Submission, progress io.Writer) {
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	cancelled, err := c.Cancel(ctx, api.CancelRequest{Handle: c.Handle(repositoryID), SubscriptionID: sub.SubscriptionID})
	if err != nil {
		fmt.Fprintf(progress, "!! the build service was not told to stop: %v\n", err)
		return
	}
	fmt.Fprintf(progress, "-- the build service stops job %s (%s)\n", cancelled.JobID, cancelled.State)
}

// fetch downloads the two files and checks that together they are the version's fingerprint.
func (c *Client) fetch(ctx context.Context, req RunRequest, job *api.Job, res *Result) error {
	if err := os.MkdirAll(req.Out, 0o755); err != nil {
		return err
	}
	rootfsSum := sha256.New()
	for _, f := range []struct {
		name string
		sum  io.Writer
	}{{api.ArtifactMetadata, io.Discard}, {api.ArtifactRootfs, rootfsSum}} {
		path := filepath.Join(req.Out, f.name)
		out, err := os.Create(path + ".partial")
		if err != nil {
			return err
		}
		err = c.Fetch(ctx, api.ArtifactRequest{Handle: c.Handle(req.RepositoryID), JobID: job.ID, File: f.name}, io.MultiWriter(out, f.sum))
		if cerr := out.Close(); err == nil {
			err = cerr
		}
		if err == nil {
			err = os.Rename(path+".partial", path)
		}
		if err != nil {
			os.Remove(path + ".partial")
			return fmt.Errorf("fetch %s: %w", f.name, err)
		}
	}
	got, err := machineimage.SplitFingerprint(filepath.Join(req.Out, api.ArtifactMetadata), filepath.Join(req.Out, api.ArtifactRootfs))
	if err != nil {
		return err
	}
	if got != job.Version.Fingerprint {
		os.Remove(filepath.Join(req.Out, api.ArtifactMetadata))
		os.Remove(filepath.Join(req.Out, api.ArtifactRootfs))
		return fmt.Errorf("the fetched image is %s, not the built %s", got, job.Version.Fingerprint)
	}
	res.Fingerprint = got
	res.SHA256 = hex.EncodeToString(rootfsSum.Sum(nil))
	res.Architecture = job.Version.Architecture
	res.ContractVersion = job.Version.ContractVersion
	return nil
}

// phaseOf reads the phase from a controller failure code, "<phase>_<reason>"; another code is the build's.
func phaseOf(code string) string {
	phase, _, _ := strings.Cut(code, "_")
	switch phase {
	case "builder", "context", "build", "package":
		return phase
	}
	return "build"
}

func failure(jobID, phase string, err error) Result {
	res := Result{JobID: jobID, Phase: phase, Message: err.Error()}
	var ae *api.Error
	if errors.As(err, &ae) {
		res.Code, res.Message = string(ae.Code), ae.Message
		if ae.Action != "" {
			res.Message += " (" + ae.Action + ")"
		}
	}
	if res.Code == "" {
		res.Code = "unavailable"
	}
	return res
}
