// Package client is the Kitchen's side of the image build controller's wire contract (#472, ADR-0042): it reads
// the service directory `sc-adm image-build enroll` wrote, pins the controller's certificate and presents the
// Kitchen's own client certificate.
package client

import (
	"bytes"
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/api"
)

// ServiceSchema versions ServiceFile.
const ServiceSchema = "sandcastle.image-build-service/v1"

// ServiceFileName is the file in the service directory that says where the controller is.
const ServiceFileName = "service.json"

// ServiceFile is what the enrollment wrote beside the client's identity: the controller's address, the
// fingerprint of its certificate, and the Launch Project the identity is enrolled for. It holds no secret.
type ServiceFile struct {
	Schema            string `json:"schema"`
	Address           string `json:"address"`
	ServerFingerprint string `json:"server_fingerprint"`
	Project           string `json:"project"`
}

// Client talks to one controller.
type Client struct {
	Service ServiceFile
	http    *http.Client
}

// Open reads dir: service.json, certificate.pem and key.pem.
func Open(dir string) (*Client, error) {
	data, err := os.ReadFile(filepath.Join(dir, ServiceFileName))
	if err != nil {
		return nil, fmt.Errorf("the image build service is not set up in %s: %w", dir, err)
	}
	var svc ServiceFile
	if err := json.Unmarshal(data, &svc); err != nil {
		return nil, fmt.Errorf("%s: %w", filepath.Join(dir, ServiceFileName), err)
	}
	if svc.Schema != ServiceSchema || svc.Address == "" || len(svc.ServerFingerprint) != 64 || svc.Project == "" {
		return nil, fmt.Errorf("%s is not a complete %s file", filepath.Join(dir, ServiceFileName), ServiceSchema)
	}
	id := api.IdentityIn(dir)
	pair, err := tls.LoadX509KeyPair(id.CertFile, id.KeyFile)
	if err != nil {
		return nil, fmt.Errorf("the client identity in %s: %w", dir, err)
	}
	return New(svc, pair), nil
}

// New is a client of svc with the client certificate pair.
func New(svc ServiceFile, pair tls.Certificate) *Client {
	pin := strings.ToLower(svc.ServerFingerprint)
	tlsConfig := &tls.Config{
		MinVersion:   tls.VersionTLS13,
		Certificates: []tls.Certificate{pair},
		// The controller's certificate is self-signed and pinned by fingerprint instead of a CA.
		InsecureSkipVerify: true,
		VerifyPeerCertificate: func(raw [][]byte, _ [][]*x509.Certificate) error {
			if len(raw) == 0 || api.Fingerprint(raw[0]) != pin {
				return errors.New("the image build controller's certificate is not the enrolled one")
			}
			return nil
		},
	}
	return &Client{Service: svc, http: &http.Client{Transport: &http.Transport{
		TLSClientConfig:       tlsConfig,
		ResponseHeaderTimeout: 2 * time.Minute,
		IdleConnTimeout:       time.Minute,
	}}}
}

// Handle is the client's handle for a repository.
func (c *Client) Handle(repositoryID int64) api.Handle {
	return api.Handle{Project: c.Service.Project, RepositoryID: repositoryID}
}

func (c *Client) url(op string) string { return "https://" + c.Service.Address + "/v1/" + op }

// Info asks what the controller offers.
func (c *Client) Info(ctx context.Context) (*api.Service, error) {
	var out api.Service
	return &out, c.call(ctx, api.OpService, api.ServiceRequest{API: api.APIVersion, Handle: c.Handle(0)}, &out)
}

// Submit sends a build with its tar.
func (c *Client) Submit(ctx context.Context, req api.SubmitRequest, tar []byte) (*api.Submission, error) {
	req.API = api.APIVersion
	envelope, err := json.Marshal(req)
	if err != nil {
		return nil, err
	}
	httpReq, err := http.NewRequestWithContext(ctx, http.MethodPost, c.url(api.OpSubmit), bytes.NewReader(tar))
	if err != nil {
		return nil, err
	}
	httpReq.Header.Set(api.SubmitHeader, string(envelope))
	httpReq.Header.Set("Content-Type", "application/x-tar")
	var out api.Submission
	return &out, c.do(httpReq, &out)
}

// Status reports a job.
func (c *Client) Status(ctx context.Context, req api.JobRequest) (*api.Job, error) {
	req.API = api.APIVersion
	var out api.Job
	return &out, c.call(ctx, api.OpStatus, req, &out)
}

// Logs pages a job's log.
func (c *Client) Logs(ctx context.Context, req api.LogsRequest) (*api.LogPage, error) {
	req.API = api.APIVersion
	var out api.LogPage
	return &out, c.call(ctx, api.OpLogs, req, &out)
}

// Cancel detaches a subscriber or cancels a job.
func (c *Client) Cancel(ctx context.Context, req api.CancelRequest) (*api.Cancellation, error) {
	req.API = api.APIVersion
	var out api.Cancellation
	return &out, c.call(ctx, api.OpCancel, req, &out)
}

// Fetch writes one file of a ready job's image to w.
func (c *Client) Fetch(ctx context.Context, req api.ArtifactRequest, w io.Writer) error {
	req.API = api.APIVersion
	body, err := json.Marshal(req)
	if err != nil {
		return err
	}
	httpReq, err := http.NewRequestWithContext(ctx, http.MethodPost, c.url(api.OpArtifact), bytes.NewReader(body))
	if err != nil {
		return err
	}
	resp, err := c.http.Do(httpReq)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return refusal(resp)
	}
	n, err := io.Copy(w, resp.Body)
	if err == nil && resp.ContentLength >= 0 && n != resp.ContentLength {
		err = fmt.Errorf("%s: %d of %d bytes", req.File, n, resp.ContentLength)
	}
	return err
}

func (c *Client) call(ctx context.Context, op string, req, out any) error {
	body, err := json.Marshal(req)
	if err != nil {
		return err
	}
	httpReq, err := http.NewRequestWithContext(ctx, http.MethodPost, c.url(op), bytes.NewReader(body))
	if err != nil {
		return err
	}
	httpReq.Header.Set("Content-Type", "application/json")
	return c.do(httpReq, out)
}

func (c *Client) do(httpReq *http.Request, out any) error {
	resp, err := c.http.Do(httpReq)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	var envelope struct {
		Result json.RawMessage `json:"result"`
		Error  *api.Error      `json:"error"`
	}
	if err := json.NewDecoder(io.LimitReader(resp.Body, 8<<20)).Decode(&envelope); err != nil {
		return fmt.Errorf("the image build controller answered %s without a readable body", resp.Status)
	}
	if envelope.Error != nil {
		return envelope.Error
	}
	if len(envelope.Result) == 0 {
		return fmt.Errorf("the image build controller answered %s without a result", resp.Status)
	}
	return json.Unmarshal(envelope.Result, out)
}

func refusal(resp *http.Response) error {
	var envelope struct {
		Error *api.Error `json:"error"`
	}
	if json.NewDecoder(io.LimitReader(resp.Body, 1<<20)).Decode(&envelope) == nil && envelope.Error != nil {
		return envelope.Error
	}
	return fmt.Errorf("the image build controller answered %s", resp.Status)
}
