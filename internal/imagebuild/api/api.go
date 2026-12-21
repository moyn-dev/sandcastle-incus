// Package api is the wire contract of the image build controller (#472, ADR-0042): the request and response
// envelopes Kitchen's `sc image build` sends over the controller's private mTLS listener. Each operation is a
// POST of one JSON request to /v1/<op>, answered by one Response. Submit is the exception: its envelope travels
// in the SubmitHeader header and its body is the build tar, so the context is never copied into JSON. Artifact
// answers a file's bytes instead of a Response when it succeeds. Requests are decoded strictly (an unknown field
// is a malformed envelope); clients ignore response fields they do not know, so the controller can add fields
// without breaking an older client.
package api

import (
	"regexp"
	"time"
)

// APIVersion names this contract. A request with another version is refused with CodeUnsupported.
const APIVersion = "sandcastle.image-build/v1"

// DefaultPort is the controller's listener on its Machine's tenant address.
const DefaultPort = 9471

// Operations, each served at /v1/<op>.
const (
	OpService  = "service"
	OpSubmit   = "submit"
	OpStatus   = "status"
	OpLogs     = "logs"
	OpArtifact = "artifact"
	OpCancel   = "cancel"
	OpRetry    = "retry"
)

// Ops lists every operation.
var Ops = []string{OpService, OpSubmit, OpStatus, OpLogs, OpArtifact, OpCancel, OpRetry}

// SubmitHeader carries a submission's SubmitRequest as JSON; the body is the build tar.
const SubmitHeader = "X-Sandcastle-Image-Build"

// Bounds of one request. The controller reads at most these many bytes of a body, and only after the client's
// certificate is accepted.
const (
	// MaxContextTarBytes bounds the build tar: the Kitchen base, the recipe (1 MiB) and the selected context
	// files (64 MiB, the Kitchen's snapshot limit), with tar headers.
	MaxContextTarBytes   = 80 << 20
	MaxSubmitHeaderBytes = 8 << 10
	MaxSmallRequestBytes = 64 << 10
	MaxLogLines          = 500
	MaxRequestIDBytes    = 128
	MaxMessageBytes      = 4 << 10
)

// Artifact files a ready job serves: the split image `sc image build package` writes.
const (
	ArtifactMetadata = "metadata.tar"
	ArtifactRootfs   = "rootfs.tar.zst"
)

// Handle is what a client claims a request is about: the Launch Project its credential was enrolled for and a
// repository of that Kitchen. The controller maps the credential to its own scope and compares; a handle that
// does not match is answered exactly like a job that does not exist.
type Handle struct {
	Project      string `json:"project"`
	RepositoryID int64  `json:"repository_id"`
}

// ServiceRequest asks what the controller can do for this credential.
type ServiceRequest struct {
	API    string `json:"api"`
	Handle Handle `json:"handle"`
}

// SubmitRequest asks for an image of a build. RequestID is unique within the scope: the same ID answers with
// the first answer, even after a lost reply. Refresh asks for a clean rebuild: a new generation even when a
// verified version exists.
type SubmitRequest struct {
	API       string `json:"api"`
	Handle    Handle `json:"handle"`
	RequestID string `json:"request_id"`
	Refresh   bool   `json:"refresh,omitempty"`
	Build     Build  `json:"build"`
}

// Build is what the Kitchen asks the worker to build: the build tar in the body holds base/ (the Kitchen base),
// recipe/<RecipePath> and context/ (the files the ignore rules kept), exactly what its builder Box gets.
type Build struct {
	// Key is the Kitchen's build key, 64 lowercase hex digits. Jobs are joined by it within the scope only, so a
	// client can at most confuse its own builds.
	Key        string `json:"key"`
	RecipePath string `json:"recipe_path"`
	// Commit is the default branch's commit the snapshot was read at, recorded as provenance.
	Commit string `json:"commit"`
	// Architecture is the Machine architecture, amd64 or arm64; the controller builds only its own.
	Architecture string `json:"architecture"`
}

var (
	keyPattern        = regexp.MustCompile(`^[0-9a-f]{64}$`)
	commitPattern     = regexp.MustCompile(`^[0-9a-f]{40}([0-9a-f]{24})?$`)
	recipePathPattern = regexp.MustCompile(`^[A-Za-z0-9._@+-]+(/[A-Za-z0-9._@+-]+)*$`)
)

// Validate checks a build's fields; the tar is checked as the worker reads it.
func (b Build) Validate() *Error {
	switch {
	case !keyPattern.MatchString(b.Key):
		return &Error{Code: CodeInvalid, Message: "the build key is not 64 lowercase hex digits"}
	case !commitPattern.MatchString(b.Commit):
		return &Error{Code: CodeInvalid, Message: "the commit is not a full Git object ID"}
	case len(b.RecipePath) > 1024 || !recipePathPattern.MatchString(b.RecipePath):
		return &Error{Code: CodeInvalid, Message: "the recipe path is not a relative repository path"}
	case b.Architecture != "amd64" && b.Architecture != "arm64":
		return &Error{Code: CodeInvalid, Message: "the architecture is not amd64 or arm64"}
	}
	for _, part := range splitPath(b.RecipePath) {
		if part == "." || part == ".." || part == ".git" {
			return &Error{Code: CodeInvalid, Message: "the recipe path is not a relative repository path"}
		}
	}
	return nil
}

func splitPath(p string) []string {
	var out []string
	start := 0
	for i := 0; i <= len(p); i++ {
		if i == len(p) || p[i] == '/' {
			out = append(out, p[start:i])
			start = i + 1
		}
	}
	return out
}

// JobRequest names a job, for status. SubscriptionID, when set, adds that subscription's state.
type JobRequest struct {
	API            string `json:"api"`
	Handle         Handle `json:"handle"`
	JobID          string `json:"job_id"`
	SubscriptionID string `json:"subscription_id,omitempty"`
}

// LogsRequest pages a job's retained, redacted log after the line After.
type LogsRequest struct {
	API    string `json:"api"`
	Handle Handle `json:"handle"`
	JobID  string `json:"job_id"`
	After  int64  `json:"after,omitempty"`
	Limit  int    `json:"limit,omitempty"`
}

// CancelRequest detaches one subscriber (SubscriptionID set, or the subscription RequestID's submission made) or
// cancels the whole job (JobID alone). A RequestID the controller never saw is answered with nothing to cancel.
type CancelRequest struct {
	API            string `json:"api"`
	Handle         Handle `json:"handle"`
	JobID          string `json:"job_id,omitempty"`
	SubscriptionID string `json:"subscription_id,omitempty"`
	RequestID      string `json:"request_id,omitempty"`
}

// ArtifactRequest asks for one file of a ready job's image: ArtifactMetadata or ArtifactRootfs.
type ArtifactRequest struct {
	API    string `json:"api"`
	Handle Handle `json:"handle"`
	JobID  string `json:"job_id"`
	File   string `json:"file"`
}

// RetryRequest queues a linked attempt of a failed or cancelled job from its retained input.
type RetryRequest struct {
	API       string `json:"api"`
	Handle    Handle `json:"handle"`
	RequestID string `json:"request_id"`
	JobID     string `json:"job_id"`
}

// Response is every answer: exactly one of Result and Error is set.
type Response[T any] struct {
	API    string `json:"api"`
	Result *T     `json:"result,omitempty"`
	Error  *Error `json:"error,omitempty"`
}

// Code classifies a refusal. A client branches on the code, never on the message.
type Code string

const (
	// CodeNotFound answers an unknown job or subscription and every handle the credential does not cover. It
	// never says which.
	CodeNotFound Code = "not_found"
	// CodeUnauthenticated answers a credential revoked or expired while its connection was open.
	CodeUnauthenticated Code = "unauthenticated"
	CodeMalformed       Code = "malformed"
	CodeUnsupported     Code = "unsupported_api"
	CodeTooLarge        Code = "too_large"
	CodeInvalid         Code = "invalid_spec"
	CodeRefused         Code = "refused"
	// CodeDisabled refuses a submission while no executor is configured.
	CodeDisabled     Code = "execution_disabled"
	CodeUnavailable  Code = "unavailable"
	CodeQuota        Code = "quota"
	CodeConflict     Code = "request_conflict"
	CodeBusy         Code = "busy"
	CodeInputExpired Code = "input_expired"
	CodeNotRetryable Code = "not_retryable"
	CodeInternal     Code = "internal"
)

// Error is a refusal. Action says what the caller can do about it.
type Error struct {
	Code    Code   `json:"code"`
	Message string `json:"message"`
	Action  string `json:"action,omitempty"`
}

func (e *Error) Error() string { return string(e.Code) + ": " + e.Message }

// Execution is what the controller does with an admitted job.
type Execution string

const (
	// ExecutionDisabled admits no job: plan and status work, submit is refused.
	ExecutionDisabled Execution = "disabled"
	// ExecutionTestPaused admits jobs into a queue nothing runs. It exists for the admission proof and is never
	// a production mode: nothing is built.
	ExecutionTestPaused Execution = "test-paused"
	// ExecutionIsolated runs each job in a disposable worker on the build-only network.
	ExecutionIsolated Execution = "isolated"
)

// Service is what the controller offers this credential.
type Service struct {
	Execution    Execution `json:"execution"`
	Project      string    `json:"project"`
	GitHubHost   string    `json:"github_host"`
	Architecture string    `json:"architecture"`
	MaxActive    int       `json:"max_active_jobs"`
	ExpiresAt    time.Time `json:"credential_expires_at"`
	ControllerID string    `json:"controller"`
}

// Submission is the answer to submit, rebuild and retry.
type Submission struct {
	Outcome        string   `json:"outcome"` // hit, joined or queued
	JobID          string   `json:"job_id,omitempty"`
	SubscriptionID string   `json:"subscription_id,omitempty"`
	Replayed       bool     `json:"replayed"`
	Key            string   `json:"key,omitempty"`
	Version        *Version `json:"version,omitempty"`
	Job            *Job     `json:"job,omitempty"`
}

// Job is a build attempt as a client sees it.
type Job struct {
	ID           string        `json:"id"`
	Key          string        `json:"key"`
	Generation   int64         `json:"generation"`
	Attempt      int           `json:"attempt"`
	RetryOf      string        `json:"retry_of,omitempty"`
	Refresh      bool          `json:"refresh"`
	State        string        `json:"state"`
	Terminal     bool          `json:"terminal"`
	ErrorCode    string        `json:"error_code,omitempty"`
	ErrorPhase   string        `json:"error_phase,omitempty"`
	Recovery     string        `json:"recovery,omitempty"`
	Execution    Execution     `json:"execution"`
	LogCursor    int64         `json:"log_cursor"`
	CreatedAt    time.Time     `json:"created_at"`
	UpdatedAt    time.Time     `json:"updated_at"`
	FinishedAt   *time.Time    `json:"finished_at,omitempty"`
	Subscription *Subscription `json:"subscription,omitempty"`
	// Version is the image a ready job made.
	Version *Version `json:"version,omitempty"`
}

// Subscription is one requester following a job.
type Subscription struct {
	ID        string `json:"id"`
	State     string `json:"state"`
	VersionID string `json:"version_id,omitempty"`
}

// Version is a verified image a Launch can create Machines from, by fingerprint.
type Version struct {
	ID              string    `json:"id"`
	Generation      int64     `json:"generation"`
	Fingerprint     string    `json:"fingerprint"`
	RecipeSHA256    string    `json:"recipe_sha256"`
	ContextDigest   string    `json:"context_digest"`
	Architecture    string    `json:"architecture"`
	ContractVersion int       `json:"contract_version"`
	BuiltFromCommit string    `json:"built_from_commit"`
	BuildID         string    `json:"build_id"`
	VerifiedAt      time.Time `json:"verified_at"`
}

// LogPage is a page of a job's log. Dropped says older lines were dropped to respect the log cap.
type LogPage struct {
	Lines   []LogLine `json:"lines"`
	Next    int64     `json:"next"`
	Dropped bool      `json:"dropped"`
	State   string    `json:"state"`
	Done    bool      `json:"done"`
}

// LogLine is one redacted line under the phase that wrote it.
type LogLine struct {
	Seq   int64  `json:"seq"`
	Phase string `json:"phase"`
	Line  string `json:"line"`
}

// Cancellation is the state after a cancel.
type Cancellation struct {
	JobID        string        `json:"job_id"`
	State        string        `json:"state"`
	Subscription *Subscription `json:"subscription,omitempty"`
}
