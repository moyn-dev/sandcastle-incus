package controller

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"os"
	"path/filepath"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/api"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/recipe"
	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/store"
	"github.com/moyn-dev/sandcastle-incus/internal/kitchenbase"
)

// Service answers the operations for an authenticated enrollment. It knows nothing of HTTP or TLS: the server
// hands it the enrollment the client's certificate maps to.
type Service struct {
	cfg   Config
	store *store.Store
	// planEnv reads the approval list and the resolver for one plan; tests replace it.
	planEnv func() (recipe.Env, error)
	now     func() time.Time
	logf    func(string, ...any)
}

// NewService runs on an open store.
func NewService(cfg Config, st *store.Store) *Service {
	s := &Service{cfg: cfg, store: st, now: time.Now, logf: log.Printf}
	s.planEnv = s.fileEnv
	return s
}

func (s *Service) fileEnv() (recipe.Env, error) {
	if s.cfg.Approvals == "" {
		return recipe.Env{}, &api.Error{Code: api.CodeUnavailable, Message: "planning is not configured: the controller has no Kitchen base approval list",
			Action: "the administrator runs sc-adm image-build deploy with --approvals and --allowed-signers"}
	}
	if err := kitchenbase.VerifySignature(s.cfg.Approvals, s.cfg.AllowedSigners); err != nil {
		return recipe.Env{}, err
	}
	approvals, err := kitchenbase.ReadApprovals(s.cfg.Approvals)
	if err != nil {
		return recipe.Env{}, err
	}
	resolver := recipe.RegistryResolver{}
	if s.cfg.Registry.Address != "" {
		resolver.Mirrors = map[string]kitchenbase.RegistryConfig{"docker.io": s.cfg.Registry.kitchenbase()}
	}
	return recipe.Env{Approvals: approvals, Resolver: resolver}, nil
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
		Execution: s.cfg.Execution, Project: who.LaunchProject, GitHubHost: who.GitHubHost, Platforms: s.cfg.Platforms,
		Planning: s.cfg.Approvals != "", MaxActive: store.DefaultLimits.MaxActiveJobsPerScope, ExpiresAt: who.NotAfter,
		ControllerID: s.cfg.Install + "/" + s.cfg.Tenant,
	}, nil
}

// checkSpec ties the Spec to the handle and to a platform this controller builds for.
func (s *Service) checkSpec(h api.Handle, spec recipe.Spec) *api.Error {
	if spec.RepositoryID != 0 && int64(spec.RepositoryID) != h.RepositoryID {
		return errNotFound
	}
	for _, p := range s.cfg.Platforms {
		if p == spec.Platform {
			return nil
		}
	}
	return &api.Error{Code: api.CodeInvalid, Message: fmt.Sprintf("target platform %q is not built here; this controller builds %v", spec.Platform, s.cfg.Platforms)}
}

func (s *Service) plan(ctx context.Context, spec recipe.Spec) (recipe.Plan, *api.Error) {
	env, err := s.planEnv()
	if err != nil {
		return recipe.Plan{}, s.refusal(err)
	}
	p, err := recipe.MakePlan(ctx, spec, env)
	if err != nil {
		return recipe.Plan{}, s.refusal(err)
	}
	return p, nil
}

// Plan pins a Spec without recording anything. It works whatever the execution mode.
func (s *Service) Plan(ctx context.Context, who Enrollment, req api.PlanRequest) (*recipe.Plan, *api.Error) {
	if _, e := s.scope(who, req.Handle); e != nil {
		return nil, e
	}
	if e := s.checkSpec(req.Handle, req.Spec); e != nil {
		return nil, e
	}
	p, e := s.plan(ctx, req.Spec)
	if e != nil {
		return nil, e
	}
	return &p, nil
}

// Submit admits a Spec: a known request ID answers from its record before anything is planned, so a lost reply
// is answered even after a tag moved. A new request is planned, its input spooled privately and resolved by the
// store in one transaction: hit, join or queue.
func (s *Service) Submit(ctx context.Context, who Enrollment, req api.SubmitRequest) (*api.Submission, *api.Error) {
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
		return s.submission(ctx, scope, prior, "")
	}
	if e := s.checkSpec(req.Handle, req.Spec); e != nil {
		return nil, e
	}
	plan, e := s.plan(ctx, req.Spec)
	if e != nil {
		return nil, e
	}
	pinned, err := json.Marshal(plan)
	if err != nil {
		return nil, s.refusal(err)
	}
	input, err := s.spool(req.Spec)
	if err != nil {
		return nil, s.refusal(err)
	}
	res, err := s.store.Submit(ctx, scope, store.Request{
		RequestID: req.RequestID, Key: store.BuildKey(plan.Key), Refresh: req.Refresh, PinnedPlan: pinned, Input: input, Resources: "{}",
	})
	if err != nil || res.Outcome != store.OutcomeQueued || res.Replayed {
		// Only a newly queued job keeps a reference to its input.
		os.Remove(input.Path)
	}
	if err != nil {
		return nil, s.refusal(err)
	}
	return s.submission(ctx, scope, res, plan.Key)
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
	return s.submission(ctx, scope, res, "")
}

func (s *Service) executionAdmits() *api.Error {
	if s.cfg.Execution == api.ExecutionDisabled {
		return &api.Error{Code: api.CodeDisabled, Message: "image builds are not enabled on this install: no executor and verifier are configured",
			Action: "plan and status work; the stock image stays in use"}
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

func (s *Service) submission(ctx context.Context, scope store.Scope, res *store.SubmitResult, key string) (*api.Submission, *api.Error) {
	out := &api.Submission{Outcome: string(res.Outcome), JobID: res.JobID, SubscriptionID: res.SubscriptionID, Replayed: res.Replayed, Key: key}
	if res.Version != nil {
		out.Version = version(res.Version)
		out.Key = string(res.Version.Key)
	}
	if res.JobID != "" {
		j, err := s.store.Job(ctx, scope, res.JobID)
		if err != nil {
			return nil, s.refusal(err)
		}
		out.Job = s.job(j)
		out.Key = string(j.Key)
	}
	return out, nil
}

// spool writes the Spec to a private file of the controller. The store records it with a queued job; the job's
// worker reads it back and checks it against the pinned plan.
func (s *Service) spool(spec recipe.Spec) (store.SpoolInput, error) {
	data, err := json.Marshal(spec)
	if err != nil {
		return store.SpoolInput{}, err
	}
	if err := os.MkdirAll(s.cfg.SpoolDir(), 0o700); err != nil {
		return store.SpoolInput{}, err
	}
	var name [12]byte
	if _, err := rand.Read(name[:]); err != nil {
		return store.SpoolInput{}, err
	}
	path := filepath.Join(s.cfg.SpoolDir(), hex.EncodeToString(name[:])+".json")
	if err := os.WriteFile(path, data, 0o600); err != nil {
		return store.SpoolInput{}, err
	}
	sum := sha256.Sum256(data)
	return store.SpoolInput{Path: path, SHA256: "sha256:" + hex.EncodeToString(sum[:]), Size: int64(len(data))}, nil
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
	out := s.job(j)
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

// Artifacts reports what a job produced.
func (s *Service) Artifacts(ctx context.Context, who Enrollment, req api.JobRequest) (*api.Artifacts, *api.Error) {
	scope, e := s.scope(who, req.Handle)
	if e != nil {
		return nil, e
	}
	j, err := s.store.Job(ctx, scope, req.JobID)
	if err != nil {
		return nil, s.refusal(err)
	}
	out := &api.Artifacts{JobID: j.ID, State: string(j.State), Candidate: j.Candidate}
	if j.State == store.Ready {
		if v, err := s.store.LastGood(ctx, scope, j.Key); err == nil && v.BuildID == j.ID {
			out.Version = version(v)
		}
	}
	return out, nil
}

// Cancel detaches a subscriber, or cancels the whole job.
func (s *Service) Cancel(ctx context.Context, who Enrollment, req api.CancelRequest) (*api.Cancellation, *api.Error) {
	scope, e := s.scope(who, req.Handle)
	if e != nil {
		return nil, e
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

// refusal maps an error to what a client may see. Every not-found is the same answer; an unexpected error is
// logged here with a reference and answered without its text.
func (s *Service) refusal(err error) *api.Error {
	var ae *api.Error
	var invalid *recipe.InvalidSpec
	var refused *recipe.Refused
	var quota *store.QuotaError
	switch {
	case errors.As(err, &ae):
		return ae
	case errors.Is(err, store.ErrNotFound):
		return errNotFound
	case errors.As(err, &invalid):
		return &api.Error{Code: api.CodeInvalid, Message: Redact(invalid.Error())}
	case errors.As(err, &refused):
		return &api.Error{Code: api.CodeRefused, Message: Redact(refused.Error())}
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

func (s *Service) job(j *store.Job) *api.Job {
	out := &api.Job{
		ID: j.ID, Key: string(j.Key), Generation: j.Generation, Attempt: j.Attempt, RetryOf: j.RetryOf, Refresh: j.Refresh,
		State: string(j.State), Terminal: j.State.Terminal(), ErrorCode: j.ErrorCode, ErrorPhase: string(j.ErrorPhase),
		Execution: s.cfg.Execution, LogCursor: j.LogCursor, CreatedAt: j.CreatedAt, UpdatedAt: j.UpdatedAt,
	}
	if !j.FinishedAt.IsZero() {
		t := j.FinishedAt
		out.FinishedAt = &t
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
		return "retry from the retained input, or rebuild for a clean solve"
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
