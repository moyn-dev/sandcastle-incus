package controller

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"os"
	"path/filepath"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/api"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/store"
)

// Service answers the operations for an authenticated enrollment. It knows nothing of HTTP or TLS: the server
// hands it the enrollment the client's certificate maps to.
type Service struct {
	cfg   Config
	store *store.Store
	now   func() time.Time
	logf  func(string, ...any)
}

// NewService runs on an open store.
func NewService(cfg Config, st *store.Store) *Service {
	return &Service{cfg: cfg, store: st, now: time.Now, logf: log.Printf}
}

var errNotFound = &api.Error{Code: api.CodeNotFound, Message: "not found"}

// scope maps a client's handle to the store's scope. Any handle the enrollment does not cover is errNotFound,
// the same answer as an unknown job.
func (s *Service) scope(who Enrollment, h api.Handle) (store.Scope, *api.Error) {
	if h.Project != who.LaunchProject || h.RepositoryID <= 0 {
		return store.Scope{}, errNotFound
	}
	return store.Scope{Install: s.cfg.Install, Tenant: s.cfg.Tenant, LaunchProject: who.LaunchProject, GitHubHost: who.GitHubHost, RepositoryID: h.RepositoryID}, nil
}

// Info is the service operation.
func (s *Service) Info(who Enrollment, req api.ServiceRequest) (*api.Service, *api.Error) {
	if req.Handle.Project != who.LaunchProject {
		return nil, errNotFound
	}
	return &api.Service{
		Execution: s.cfg.Execution, Project: who.LaunchProject, GitHubHost: who.GitHubHost, Architecture: s.cfg.Architecture,
		MaxActive: store.DefaultLimits.MaxActiveJobsPerScope, ExpiresAt: who.NotAfter, ControllerID: s.cfg.Install + "/" + s.cfg.Tenant,
	}, nil
}

// Submit admits a build: a known request ID answers from its record before the body is read, so a lost reply is
// answered at once. A new request's tar is spooled privately, bounded, and resolved by the store in one
// transaction: hit, join or queue.
func (s *Service) Submit(ctx context.Context, who Enrollment, req api.SubmitRequest, body io.Reader) (*api.Submission, *api.Error) {
	scope, e := s.scope(who, req.Handle)
	if e != nil {
		return nil, e
	}
	if e := s.executionAdmits(); e != nil {
		return nil, e
	}
	if e := checkRequestID(req.RequestID); e != nil {
		return nil, e
	}
	if prior, err := s.store.Replayed(ctx, scope, req.RequestID, req.Refresh); err != nil || prior != nil {
		if err != nil {
			return nil, s.refusal(err)
		}
		return s.submission(ctx, scope, prior)
	}
	if e := req.Build.Validate(); e != nil {
		return nil, e
	}
	if req.Build.Architecture != s.cfg.Architecture {
		return nil, &api.Error{Code: api.CodeInvalid, Message: fmt.Sprintf("this controller builds %s images, not %s", s.cfg.Architecture, req.Build.Architecture)}
	}
	pinned, err := json.Marshal(req.Build)
	if err != nil {
		return nil, s.refusal(err)
	}
	input, e := s.spool(body)
	if e != nil {
		return nil, e
	}
	res, err := s.store.Submit(ctx, scope, store.Request{
		RequestID: req.RequestID, Key: store.BuildKey(req.Build.Key), Refresh: req.Refresh, PinnedPlan: pinned, Input: input, Resources: s.resources(),
	})
	if err != nil || res.Outcome != store.OutcomeQueued || res.Replayed {
		// Only a newly queued job keeps a reference to its input.
		os.Remove(input.Path)
	}
	if err != nil {
		return nil, s.refusal(err)
	}
	return s.submission(ctx, scope, res)
}

// resources is the worker's bounds as the job records them.
func (s *Service) resources() string {
	if s.cfg.Worker == nil {
		return "{}"
	}
	w := s.cfg.Worker
	data, _ := json.Marshal(map[string]any{"type": w.Type, "cpus": w.CPUs, "memory_mib": w.MemoryMiB, "disk_gib": w.DiskGiB,
		"processes": w.Processes, "build_minutes": w.BuildMinutes})
	return string(data)
}

// Retry queues a linked attempt of a failed or cancelled job from its retained input.
func (s *Service) Retry(ctx context.Context, who Enrollment, req api.RetryRequest) (*api.Submission, *api.Error) {
	scope, e := s.scope(who, req.Handle)
	if e != nil {
		return nil, e
	}
	if e := s.executionAdmits(); e != nil {
		return nil, e
	}
	if e := checkRequestID(req.RequestID); e != nil {
		return nil, e
	}
	res, err := s.store.Retry(ctx, scope, req.RequestID, req.JobID)
	if err != nil {
		return nil, s.refusal(err)
	}
	return s.submission(ctx, scope, res)
}

func (s *Service) executionAdmits() *api.Error {
	if s.cfg.Execution == api.ExecutionDisabled {
		return &api.Error{Code: api.CodeDisabled, Message: "image builds are not enabled on this install: no worker is configured",
			Action: "status works; the Kitchen's own builder stays in use"}
	}
	return nil
}

func checkRequestID(id string) *api.Error {
	if id == "" || len(id) > api.MaxRequestIDBytes {
		return &api.Error{Code: api.CodeMalformed, Message: fmt.Sprintf("request_id must be 1 to %d bytes", api.MaxRequestIDBytes)}
	}
	for _, r := range id {
		if r < 0x21 || r > 0x7e {
			return &api.Error{Code: api.CodeMalformed, Message: "request_id must be printable ASCII without spaces"}
		}
	}
	return nil
}

func (s *Service) submission(ctx context.Context, scope store.Scope, res *store.SubmitResult) (*api.Submission, *api.Error) {
	out := &api.Submission{Outcome: string(res.Outcome), JobID: res.JobID, SubscriptionID: res.SubscriptionID, Replayed: res.Replayed}
	if res.Version != nil {
		out.Version = version(res.Version)
		out.Key = string(res.Version.Key)
	}
	if res.JobID != "" {
		j, err := s.store.Job(ctx, scope, res.JobID)
		if err != nil {
			return nil, s.refusal(err)
		}
		out.Job = s.job(ctx, j)
		out.Key = string(j.Key)
	}
	return out, nil
}

// spool writes the build tar to a private file of the controller, at most api.MaxContextTarBytes. The store
// records it with a queued job; the job's worker reads it back.
func (s *Service) spool(body io.Reader) (store.SpoolInput, *api.Error) {
	if err := os.MkdirAll(s.cfg.SpoolDir(), 0o700); err != nil {
		return store.SpoolInput{}, s.refusal(err)
	}
	var name [12]byte
	if _, err := rand.Read(name[:]); err != nil {
		return store.SpoolInput{}, s.refusal(err)
	}
	path := filepath.Join(s.cfg.SpoolDir(), hex.EncodeToString(name[:])+".tar")
	f, err := os.OpenFile(path, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
	if err != nil {
		return store.SpoolInput{}, s.refusal(err)
	}
	sum := sha256.New()
	n, err := io.Copy(io.MultiWriter(f, sum), io.LimitReader(body, api.MaxContextTarBytes+1))
	if cerr := f.Close(); err == nil {
		err = cerr
	}
	switch {
	case err != nil:
		os.Remove(path)
		return store.SpoolInput{}, &api.Error{Code: api.CodeMalformed, Message: "the build tar could not be read"}
	case n > api.MaxContextTarBytes:
		os.Remove(path)
		return store.SpoolInput{}, &api.Error{Code: api.CodeTooLarge, Message: fmt.Sprintf("the build tar is larger than %d bytes", api.MaxContextTarBytes)}
	case n == 0:
		os.Remove(path)
		return store.SpoolInput{}, &api.Error{Code: api.CodeMalformed, Message: "the build tar is empty"}
	}
	return store.SpoolInput{Path: path, SHA256: "sha256:" + hex.EncodeToString(sum.Sum(nil)), Size: n}, nil
}

// Status reports a job, and a subscription of it when named.
func (s *Service) Status(ctx context.Context, who Enrollment, req api.JobRequest) (*api.Job, *api.Error) {
	scope, e := s.scope(who, req.Handle)
	if e != nil {
		return nil, e
	}
	j, err := s.store.Job(ctx, scope, req.JobID)
	if err != nil {
		return nil, s.refusal(err)
	}
	out := s.job(ctx, j)
	if req.SubscriptionID != "" {
		sub, err := s.store.Subscription(ctx, scope, req.SubscriptionID)
		if err != nil || sub.JobID != j.ID {
			return nil, errNotFound
		}
		out.Subscription = &api.Subscription{ID: sub.ID, State: string(sub.State), VersionID: sub.VersionID}
	}
	return out, nil
}

// Logs pages a job's retained log, redacted again on the way out.
func (s *Service) Logs(ctx context.Context, who Enrollment, req api.LogsRequest) (*api.LogPage, *api.Error) {
	scope, e := s.scope(who, req.Handle)
	if e != nil {
		return nil, e
	}
	limit := req.Limit
	if limit <= 0 || limit > api.MaxLogLines {
		limit = api.MaxLogLines
	}
	if req.After < 0 {
		return nil, &api.Error{Code: api.CodeMalformed, Message: "after must not be negative"}
	}
	j, err := s.store.Job(ctx, scope, req.JobID)
	if err != nil {
		return nil, s.refusal(err)
	}
	lines, err := s.store.Logs(ctx, scope, req.JobID, req.After, limit)
	if err != nil {
		return nil, s.refusal(err)
	}
	page := &api.LogPage{Lines: []api.LogLine{}, Next: req.After, State: string(j.State), Done: j.State.Terminal()}
	for _, l := range lines {
		page.Lines = append(page.Lines, api.LogLine{Seq: l.Seq, Phase: string(l.Phase), Line: Redact(l.Line)})
		page.Next = l.Seq
	}
	page.Dropped = len(lines) > 0 && lines[0].Seq != req.After+1
	if len(lines) == limit {
		page.Done = false
	}
	return page, nil
}

// Artifact returns the path of one file of a ready job's image. A job that is not ready, a file the job no
// longer has and a file name the API does not name are all not found.
func (s *Service) Artifact(ctx context.Context, who Enrollment, req api.ArtifactRequest) (string, *api.Error) {
	scope, e := s.scope(who, req.Handle)
	if e != nil {
		return "", e
	}
	if req.File != api.ArtifactMetadata && req.File != api.ArtifactRootfs {
		return "", errNotFound
	}
	j, err := s.store.Job(ctx, scope, req.JobID)
	if err != nil {
		return "", s.refusal(err)
	}
	if j.State != store.Ready {
		return "", errNotFound
	}
	path := filepath.Join(s.cfg.ArtifactDir(), j.ID, req.File)
	if info, err := os.Stat(path); err != nil || !info.Mode().IsRegular() {
		return "", &api.Error{Code: api.CodeNotFound, Message: "not found", Action: "the image's files are kept for a while after the build; rebuild"}
	}
	return path, nil
}

// Cancel detaches a subscriber, or cancels the whole job.
func (s *Service) Cancel(ctx context.Context, who Enrollment, req api.CancelRequest) (*api.Cancellation, *api.Error) {
	scope, e := s.scope(who, req.Handle)
	if e != nil {
		return nil, e
	}
	if req.RequestID != "" && req.SubscriptionID == "" {
		if e := checkRequestID(req.RequestID); e != nil {
			return nil, e
		}
		prior, err := s.requested(ctx, scope, req.RequestID)
		if err != nil {
			return nil, s.refusal(err)
		}
		if prior == nil || prior.SubscriptionID == "" {
			return &api.Cancellation{State: "none"}, nil
		}
		req.SubscriptionID = prior.SubscriptionID
	}
	switch {
	case req.SubscriptionID != "":
		sub, err := s.store.CancelSubscription(ctx, scope, req.SubscriptionID)
		if err != nil {
			return nil, s.refusal(err)
		}
		if req.JobID != "" && req.JobID != sub.JobID {
			return nil, errNotFound
		}
		j, err := s.store.Job(ctx, scope, sub.JobID)
		if err != nil {
			return nil, s.refusal(err)
		}
		return &api.Cancellation{JobID: j.ID, State: string(j.State), Subscription: &api.Subscription{ID: sub.ID, State: string(sub.State), VersionID: sub.VersionID}}, nil
	case req.JobID != "":
		state, err := s.store.CancelJob(ctx, scope, req.JobID)
		if err != nil {
			return nil, s.refusal(err)
		}
		return &api.Cancellation{JobID: req.JobID, State: string(state)}, nil
	}
	return nil, &api.Error{Code: api.CodeMalformed, Message: "name a job_id or a subscription_id"}
}

// requested is the stored answer to a request ID, whichever kind of submission made it.
func (s *Service) requested(ctx context.Context, scope store.Scope, requestID string) (*store.SubmitResult, error) {
	prior, err := s.store.Replayed(ctx, scope, requestID, false)
	if errors.Is(err, store.ErrRequestConflict) {
		return s.store.Replayed(ctx, scope, requestID, true)
	}
	return prior, err
}

// refusal maps an error to what a client may see. Every not-found is the same answer; an unexpected error is
// logged here with a reference and answered without its text.
func (s *Service) refusal(err error) *api.Error {
	var ae *api.Error
	var quota *store.QuotaError
	switch {
	case errors.As(err, &ae):
		return ae
	case errors.Is(err, store.ErrNotFound):
		return errNotFound
	case errors.As(err, &quota):
		return &api.Error{Code: api.CodeQuota, Message: "quota exceeded: " + quota.Limit, Action: "wait for a build of this repository to finish, or cancel one"}
	case errors.Is(err, store.ErrRequestConflict):
		return &api.Error{Code: api.CodeConflict, Message: "this request_id was used for a different request", Action: "use a new request_id"}
	case errors.Is(err, store.ErrKeyCancelling):
		return &api.Error{Code: api.CodeBusy, Message: "the build of these inputs is being cancelled", Action: "retry shortly with the same request_id"}
	case errors.Is(err, store.ErrInputExpired):
		return &api.Error{Code: api.CodeInputExpired, Message: "the pinned input of this job has expired", Action: "submit a fresh snapshot"}
	case errors.Is(err, store.ErrNotRetryable):
		return &api.Error{Code: api.CodeNotRetryable, Message: "only a failed or cancelled job can be retried"}
	case errors.Is(err, store.ErrInvalid):
		return &api.Error{Code: api.CodeMalformed, Message: Redact(err.Error())}
	}
	var ref [6]byte
	_, _ = rand.Read(ref[:])
	id := hex.EncodeToString(ref[:])
	s.logf("image-build: internal error %s: %v", id, err)
	return &api.Error{Code: api.CodeInternal, Message: "internal error, reference " + id, Action: "retry; the controller's journal names the reference"}
}

func (s *Service) job(ctx context.Context, j *store.Job) *api.Job {
	out := &api.Job{
		ID: j.ID, Key: string(j.Key), Generation: j.Generation, Attempt: j.Attempt, RetryOf: j.RetryOf, Refresh: j.Refresh,
		State: string(j.State), Terminal: j.State.Terminal(), ErrorCode: j.ErrorCode, ErrorPhase: string(j.ErrorPhase),
		Execution: s.cfg.Execution, LogCursor: j.LogCursor, CreatedAt: j.CreatedAt, UpdatedAt: j.UpdatedAt,
	}
	if !j.FinishedAt.IsZero() {
		t := j.FinishedAt
		out.FinishedAt = &t
	}
	if j.State == store.Ready {
		if v, err := s.store.LastGood(ctx, j.Scope, j.Key); err == nil && v.BuildID == j.ID {
			out.Version = version(v)
		}
	}
	out.Recovery = recovery(j.State, s.cfg.Execution)
	return out
}

// recovery is what a client can do about a job in state.
func recovery(state store.State, exec api.Execution) string {
	switch state {
	case store.Queued:
		if exec == api.ExecutionTestPaused {
			return "the test queue is paused: nothing builds; cancel the job when done"
		}
		return "wait"
	case store.Failed:
		return "retry from the retained input, or rebuild"
	case store.Cancelled:
		return "retry, or submit again"
	case store.Cancelling:
		return "wait for the worker to stop"
	case store.Ready:
		return ""
	}
	return "wait"
}

func version(v *store.ImageVersion) *api.Version {
	return &api.Version{
		ID: v.ID, Generation: v.Generation, Fingerprint: v.Fingerprint, RecipeSHA256: v.RecipeSHA256, ContextDigest: v.ContextDigest,
		Architecture: v.Architecture, ContractVersion: v.ContractVersion, BuiltFromCommit: v.BuiltFromCommit, BuildID: v.BuildID, VerifiedAt: v.VerifiedAt,
	}
}
