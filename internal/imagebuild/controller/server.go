package controller

import (
	"bytes"
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"strconv"
	"strings"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/api"
)

// Server is the controller's private mTLS listener. A client certificate that no enrollment admits fails the
// TLS handshake, so no request byte of an unknown client is read; each request checks the enrollment again, so
// a revocation reaches a connection that is already open.
type Server struct {
	svc         *Service
	enrollments *Enrollments
	now         func() time.Time
}

// NewServer serves svc to the clients enrollments admit.
func NewServer(svc *Service, enrollments *Enrollments) *Server {
	return &Server{svc: svc, enrollments: enrollments, now: time.Now}
}

// TLSConfig requires a client certificate and refuses one that is not enrolled, expired or not yet valid.
func (s *Server) TLSConfig(certificate tls.Certificate) *tls.Config {
	return &tls.Config{
		MinVersion:   tls.VersionTLS13,
		Certificates: []tls.Certificate{certificate},
		ClientAuth:   tls.RequireAnyClientCert,
		VerifyPeerCertificate: func(raw [][]byte, _ [][]*x509.Certificate) error {
			if len(raw) == 0 {
				return errors.New("no client certificate")
			}
			if _, ok := s.who(raw[0]); !ok {
				return errors.New("client certificate is not enrolled")
			}
			return nil
		},
	}
}

// who maps a client certificate to its enrollment: enrolled by fingerprint, inside the certificate's own
// validity and the enrollment's.
func (s *Server) who(der []byte) (Enrollment, bool) {
	cert, err := x509.ParseCertificate(der)
	now := s.now()
	if err != nil || now.Before(cert.NotBefore) || now.After(cert.NotAfter) {
		return Enrollment{}, false
	}
	return s.enrollments.Lookup(api.Fingerprint(der), now)
}

// Serve answers on l, which the caller wrapped in TLS, until ctx ends.
func (s *Server) Serve(ctx context.Context, l net.Listener) error {
	srv := &http.Server{
		Handler:           s,
		ReadHeaderTimeout: 10 * time.Second,
		IdleTimeout:       2 * time.Minute,
		MaxHeaderBytes:    32 << 10,
		ErrorLog:          nil,
	}
	go func() {
		<-ctx.Done()
		shut, cancel := context.WithTimeout(context.Background(), 10*time.Second)
		defer cancel()
		_ = srv.Shutdown(shut)
	}()
	if err := srv.Serve(l); !errors.Is(err, http.ErrServerClosed) {
		return err
	}
	return nil
}

// ServeHTTP routes POST /v1/<op>.
func (s *Server) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if r.TLS == nil || len(r.TLS.PeerCertificates) == 0 {
		writeError(w, &api.Error{Code: api.CodeUnauthenticated, Message: "a client certificate is required"})
		return
	}
	who, ok := s.who(r.TLS.PeerCertificates[0].Raw)
	if !ok {
		writeError(w, &api.Error{Code: api.CodeUnauthenticated, Message: "this client certificate is not enrolled"})
		return
	}
	op, found := strings.CutPrefix(r.URL.Path, "/v1/")
	if r.Method != http.MethodPost || !found {
		writeError(w, &api.Error{Code: api.CodeMalformed, Message: "POST /v1/<operation>"})
		return
	}
	ctx := r.Context()
	switch op {
	case api.OpService:
		var req api.ServiceRequest
		if e := decode(r, &req, &req.API); e != nil {
			writeError(w, e)
			return
		}
		result, e := s.svc.Info(who, req)
		answer(w, result, e)
	case api.OpSubmit:
		s.submit(w, r, who)
	case api.OpStatus:
		var req api.JobRequest
		if e := decode(r, &req, &req.API); e != nil {
			writeError(w, e)
			return
		}
		result, e := s.svc.Status(ctx, who, req)
		answer(w, result, e)
	case api.OpLogs:
		var req api.LogsRequest
		if e := decode(r, &req, &req.API); e != nil {
			writeError(w, e)
			return
		}
		result, e := s.svc.Logs(ctx, who, req)
		answer(w, result, e)
	case api.OpCancel:
		var req api.CancelRequest
		if e := decode(r, &req, &req.API); e != nil {
			writeError(w, e)
			return
		}
		result, e := s.svc.Cancel(ctx, who, req)
		answer(w, result, e)
	case api.OpRetry:
		var req api.RetryRequest
		if e := decode(r, &req, &req.API); e != nil {
			writeError(w, e)
			return
		}
		result, e := s.svc.Retry(ctx, who, req)
		answer(w, result, e)
	case api.OpArtifact:
		var req api.ArtifactRequest
		if e := decode(r, &req, &req.API); e != nil {
			writeError(w, e)
			return
		}
		path, e := s.svc.Artifact(ctx, who, req)
		if e != nil {
			writeError(w, e)
			return
		}
		serveFile(w, path)
	default:
		writeError(w, &api.Error{Code: api.CodeMalformed, Message: "unknown operation"})
	}
}

// submit reads the envelope from its header, checks it, and only then reads the body.
func (s *Server) submit(w http.ResponseWriter, r *http.Request, who Enrollment) {
	header := r.Header.Get(api.SubmitHeader)
	if header == "" || len(header) > api.MaxSubmitHeaderBytes {
		writeError(w, &api.Error{Code: api.CodeMalformed, Message: "the submission envelope is missing or too large"})
		return
	}
	var req api.SubmitRequest
	if e := strict([]byte(header), &req); e != nil {
		writeError(w, e)
		return
	}
	if req.API != api.APIVersion {
		writeError(w, unsupported(req.API))
		return
	}
	if r.ContentLength > api.MaxContextTarBytes {
		writeError(w, &api.Error{Code: api.CodeTooLarge, Message: fmt.Sprintf("the build tar is larger than %d bytes", api.MaxContextTarBytes)})
		return
	}
	body := http.MaxBytesReader(w, r.Body, api.MaxContextTarBytes+1)
	result, e := s.svc.Submit(r.Context(), who, req, body)
	answer(w, result, e)
}

func decode(r *http.Request, v any, version *string) *api.Error {
	data, err := io.ReadAll(io.LimitReader(r.Body, api.MaxSmallRequestBytes+1))
	if err != nil {
		return &api.Error{Code: api.CodeMalformed, Message: "the request could not be read"}
	}
	if len(data) > api.MaxSmallRequestBytes {
		return &api.Error{Code: api.CodeTooLarge, Message: "the request is too large"}
	}
	if e := strict(data, v); e != nil {
		return e
	}
	if *version != api.APIVersion {
		return unsupported(*version)
	}
	return nil
}

func strict(data []byte, v any) *api.Error {
	dec := json.NewDecoder(bytes.NewReader(data))
	dec.DisallowUnknownFields()
	if err := dec.Decode(v); err != nil || dec.More() {
		return &api.Error{Code: api.CodeMalformed, Message: "the request is not a valid envelope"}
	}
	return nil
}

func unsupported(got string) *api.Error {
	return &api.Error{Code: api.CodeUnsupported, Message: fmt.Sprintf("api %q is not %q", got, api.APIVersion)}
}

func answer[T any](w http.ResponseWriter, result *T, e *api.Error) {
	if e != nil {
		writeError(w, e)
		return
	}
	writeJSON(w, http.StatusOK, api.Response[T]{API: api.APIVersion, Result: result})
}

func writeError(w http.ResponseWriter, e *api.Error) {
	writeJSON(w, statusOf(e.Code), api.Response[struct{}]{API: api.APIVersion, Error: e})
}

func statusOf(code api.Code) int {
	switch code {
	case api.CodeNotFound:
		return http.StatusNotFound
	case api.CodeUnauthenticated:
		return http.StatusUnauthorized
	case api.CodeTooLarge:
		return http.StatusRequestEntityTooLarge
	case api.CodeQuota, api.CodeBusy:
		return http.StatusTooManyRequests
	case api.CodeConflict:
		return http.StatusConflict
	case api.CodeDisabled, api.CodeUnavailable:
		return http.StatusServiceUnavailable
	case api.CodeInternal:
		return http.StatusInternalServerError
	}
	return http.StatusBadRequest
}

func writeJSON(w http.ResponseWriter, status int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(v)
}

func serveFile(w http.ResponseWriter, path string) {
	f, err := os.Open(path)
	if err != nil {
		writeError(w, errNotFound)
		return
	}
	defer f.Close()
	info, err := f.Stat()
	if err != nil {
		writeError(w, errNotFound)
		return
	}
	w.Header().Set("Content-Type", "application/octet-stream")
	w.Header().Set("Content-Length", strconv.FormatInt(info.Size(), 10))
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(http.StatusOK)
	_, _ = io.Copy(w, f)
}
