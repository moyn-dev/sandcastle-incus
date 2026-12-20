// Package api is the wire contract of the image build controller (#472, ADR-0042): the request and response
// envelopes Kitchen's `sc image build` sends over the controller's private mTLS listener. Each operation is a
// POST of one JSON request to /v1/<op>, answered by one Response. Requests are decoded strictly (an unknown
// field is a malformed envelope); clients ignore response fields they do not know, so the controller can add
// fields without breaking an older client.
package api

import (
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/recipe"
)

// APIVersion names this contract. A request with another version is refused with CodeUnsupported.
const APIVersion = "sandcastle.image-build/v1"

// DefaultPort is the controller's listener on its Machine's tenant address.
const DefaultPort = 9471

// Operations, each served at /v1/<op>.
const (
	OpService   = "service"
	OpPlan      = "plan"
	OpSubmit    = "submit"
	OpStatus    = "status"
	OpLogs      = "logs"
	OpArtifacts = "artifacts"
	OpCancel    = "cancel"
	OpRetry     = "retry"
)

// Ops lists every operation.
var Ops = []string{OpService, OpPlan, OpSubmit, OpStatus, OpLogs, OpArtifacts, OpCancel, OpRetry}

// Bounds of one request. The controller reads at most these many bytes of a body, and only after the client's
// certificate is accepted.
const (
	// MaxSpecRequestBytes covers a Spec at its limits: its bytes are base64 in JSON.
	MaxSpecRequestBytes  = (recipe.MaxContextBytes+recipe.MaxRecipeBytes)/3*4 + 1<<20
	MaxSmallRequestBytes = 64 << 10
	MaxLogLines          = 500
	MaxRequestIDBytes    = 128
	MaxMessageBytes      = 4 << 10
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

// PlanRequest asks for the pinned plan of a Spec without recording anything.
type PlanRequest struct {
	API    string      `json:"api"`
	Handle Handle      `json:"handle"`
	Spec   recipe.Spec `json:"spec"`
}

// SubmitRequest asks for an image of a Spec. RequestID is unique within the scope: the same ID answers with the
// first answer, even after a lost reply. Refresh asks for a clean rebuild: a new generation even when a
// verified version exists.
type SubmitRequest struct {
	API       string      `json:"api"`
	Handle    Handle      `json:"handle"`
	RequestID string      `json:"request_id"`
	Refresh   bool        `json:"refresh,omitempty"`
	Spec      recipe.Spec `json:"spec"`
}

// JobRequest names a job, for status and artifacts. SubscriptionID, when set, adds that subscription's state.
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

// CancelRequest detaches one subscriber (SubscriptionID set) or cancels the whole job.
type CancelRequest struct {
	API            string `json:"api"`
	Handle         Handle `json:"handle"`
	JobID          string `json:"job_id,omitempty"`
	SubscriptionID string `json:"subscription_id,omitempty"`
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
	// CodeDisabled refuses a submission while no executor and verifier are configured.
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
)

// Service is what the controller offers this credential.
type Service struct {
	Execution    Execution `json:"execution"`
	Project      string    `json:"project"`
	GitHubHost   string    `json:"github_host"`
	Platforms    []string  `json:"platforms"`
	Planning     bool      `json:"planning"`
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

// Artifacts is what a job produced: the candidate's fingerprint while it is checked, and the version once ready.
type Artifacts struct {
	JobID     string   `json:"job_id"`
	State     string   `json:"state"`
	Candidate string   `json:"candidate,omitempty"`
	Version   *Version `json:"version,omitempty"`
}

// Cancellation is the state after a cancel.
type Cancellation struct {
	JobID        string        `json:"job_id"`
	State        string        `json:"state"`
	Subscription *Subscription `json:"subscription,omitempty"`
}
