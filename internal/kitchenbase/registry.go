package kitchenbase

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
	"net/url"
	"os"
	"strconv"
	"strings"
	"time"
)

// RegistryConfig is how the loader reaches an install's registry: the address, the push credential, and the CA
// that signs its certificate. PlainHTTP is for a registry on the loopback interface only.
type RegistryConfig struct {
	Address   string // host or host:port
	Username  string
	Password  string
	CAFile    string
	PlainHTTP bool
}

// registry speaks the OCI distribution API, as much as a push by digest needs.
type registry struct {
	base   *url.URL
	user   string
	pass   string
	client *http.Client
	token  string
}

func newRegistry(c RegistryConfig) (*registry, error) {
	host := strings.TrimSpace(c.Address)
	if host == "" || strings.ContainsAny(host, "/@?#") {
		return nil, fmt.Errorf("registry %q: give host or host:port", c.Address)
	}
	scheme := "https"
	if c.PlainHTTP {
		if !loopback(host) {
			return nil, fmt.Errorf("registry %s: plain HTTP is for a registry on the loopback interface only", host)
		}
		scheme = "http"
	}
	transport := http.DefaultTransport.(*http.Transport).Clone()
	if c.CAFile != "" {
		pem, err := os.ReadFile(c.CAFile)
		if err != nil {
			return nil, err
		}
		pool := x509.NewCertPool()
		if !pool.AppendCertsFromPEM(pem) {
			return nil, fmt.Errorf("%s holds no PEM certificate", c.CAFile)
		}
		transport.TLSClientConfig = &tls.Config{RootCAs: pool, MinVersion: tls.VersionTLS12}
	}
	return &registry{
		base:   &url.URL{Scheme: scheme, Host: host},
		user:   c.Username,
		pass:   c.Password,
		client: &http.Client{Transport: transport, Timeout: 30 * time.Minute},
	}, nil
}

func loopback(host string) bool {
	h := host
	if hh, _, err := net.SplitHostPort(host); err == nil {
		h = hh
	}
	if h == "localhost" {
		return true
	}
	ip := net.ParseIP(strings.Trim(h, "[]"))
	return ip != nil && ip.IsLoopback()
}

// do sends a request, answering one authentication challenge: Basic with the credential, or Bearer with a token
// fetched with it. body makes the request body again for the retry.
func (r *registry) do(ctx context.Context, method, ref string, header http.Header, body func() io.Reader) (*http.Response, error) {
	u, err := r.base.Parse(ref)
	if err != nil {
		return nil, err
	}
	for attempt := 0; ; attempt++ {
		var rd io.Reader
		if body != nil {
			rd = body()
		}
		req, err := http.NewRequestWithContext(ctx, method, u.String(), rd)
		if err != nil {
			return nil, err
		}
		for k, v := range header {
			req.Header[k] = v
		}
		if cl := req.Header.Get("Content-Length"); cl != "" {
			req.ContentLength, _ = strconv.ParseInt(cl, 10, 64)
			req.Header.Del("Content-Length")
		}
		if r.token != "" {
			req.Header.Set("Authorization", "Bearer "+r.token)
		} else if r.user != "" {
			req.SetBasicAuth(r.user, r.pass)
		}
		resp, err := r.client.Do(req)
		if err != nil {
			return nil, err
		}
		if resp.StatusCode != http.StatusUnauthorized || attempt > 0 {
			return resp, nil
		}
		challenge := resp.Header.Get("WWW-Authenticate")
		drain(resp)
		if !strings.HasPrefix(strings.ToLower(challenge), "bearer ") {
			if r.user == "" {
				return nil, fmt.Errorf("%s %s: the registry asks for a credential", method, u.Path)
			}
			return nil, fmt.Errorf("%s %s: the registry refused the credential of %s", method, u.Path, r.user)
		}
		if err := r.fetchToken(ctx, challenge); err != nil {
			return nil, err
		}
	}
}

func (r *registry) fetchToken(ctx context.Context, challenge string) error {
	params := map[string]string{}
	for _, part := range strings.Split(challenge[len("bearer "):], ",") {
		k, v, ok := strings.Cut(strings.TrimSpace(part), "=")
		if ok {
			params[strings.ToLower(k)] = strings.Trim(v, `"`)
		}
	}
	realm, err := url.Parse(params["realm"])
	if err != nil || realm.Host == "" {
		return fmt.Errorf("registry token challenge without a realm")
	}
	q := realm.Query()
	for _, k := range []string{"service", "scope"} {
		if params[k] != "" {
			q.Set(k, params[k])
		}
	}
	realm.RawQuery = q.Encode()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, realm.String(), nil)
	if err != nil {
		return err
	}
	if r.user != "" {
		req.SetBasicAuth(r.user, r.pass)
	}
	resp, err := r.client.Do(req)
	if err != nil {
		return err
	}
	defer drain(resp)
	if resp.StatusCode != http.StatusOK {
		return fmt.Errorf("registry token: %s", resp.Status)
	}
	var tok struct {
		Token       string `json:"token"`
		AccessToken string `json:"access_token"`
	}
	if err := json.NewDecoder(io.LimitReader(resp.Body, 1<<20)).Decode(&tok); err != nil {
		return err
	}
	r.token = tok.Token
	if r.token == "" {
		r.token = tok.AccessToken
	}
	if r.token == "" {
		return errors.New("registry token: empty")
	}
	return nil
}

func drain(resp *http.Response) {
	_, _ = io.Copy(io.Discard, io.LimitReader(resp.Body, 1<<20))
	resp.Body.Close()
}

func statusError(what string, resp *http.Response) error {
	msg, _ := io.ReadAll(io.LimitReader(resp.Body, 4096))
	resp.Body.Close()
	return fmt.Errorf("%s: %s %s", what, resp.Status, strings.TrimSpace(string(msg)))
}

func (r *registry) hasBlob(ctx context.Context, repo, digest string) (bool, error) {
	resp, err := r.do(ctx, http.MethodHead, "/v2/"+repo+"/blobs/"+digest, nil, nil)
	if err != nil {
		return false, err
	}
	drain(resp)
	switch resp.StatusCode {
	case http.StatusOK:
		return true, nil
	case http.StatusNotFound:
		return false, nil
	}
	return false, fmt.Errorf("HEAD blob %s: %s", digest, resp.Status)
}

// pushBlob uploads one blob in a single PUT; the registry checks it against the digest.
func (r *registry) pushBlob(ctx context.Context, repo, digest string, size int64, path string) error {
	resp, err := r.do(ctx, http.MethodPost, "/v2/"+repo+"/blobs/uploads/", nil, nil)
	if err != nil {
		return err
	}
	if resp.StatusCode != http.StatusAccepted {
		return statusError("start upload of "+digest, resp)
	}
	loc := resp.Header.Get("Location")
	drain(resp)
	u, err := r.base.Parse(loc)
	if err != nil || loc == "" {
		return fmt.Errorf("upload of %s: the registry gave no upload location", digest)
	}
	q := u.Query()
	q.Set("digest", digest)
	u.RawQuery = q.Encode()
	var opened []*os.File
	defer func() {
		for _, f := range opened {
			f.Close()
		}
	}()
	resp, err = r.do(ctx, http.MethodPut, u.String(), http.Header{
		"Content-Type":   {"application/octet-stream"},
		"Content-Length": {fmt.Sprint(size)},
	}, func() io.Reader {
		f, err := os.Open(path)
		if err != nil {
			return errReader{err}
		}
		opened = append(opened, f)
		return f
	})
	if err != nil {
		return err
	}
	if resp.StatusCode != http.StatusCreated {
		return statusError("upload of "+digest, resp)
	}
	drain(resp)
	return nil
}

type errReader struct{ err error }

func (e errReader) Read([]byte) (int, error) { return 0, e.err }

const manifestAccept = mediaOCIIndex + ", " + mediaOCIManifest + ", " + mediaDockerManif + ", application/vnd.docker.distribution.manifest.list.v2+json"

// manifest returns the manifest a tag or digest names, its digest, and false when there is none.
func (r *registry) manifest(ctx context.Context, repo, ref string) ([]byte, string, bool, error) {
	resp, err := r.do(ctx, http.MethodGet, "/v2/"+repo+"/manifests/"+ref, http.Header{"Accept": {manifestAccept}}, nil)
	if err != nil {
		return nil, "", false, err
	}
	if resp.StatusCode == http.StatusNotFound {
		drain(resp)
		return nil, "", false, nil
	}
	if resp.StatusCode != http.StatusOK {
		return nil, "", false, statusError("GET manifest "+ref, resp)
	}
	defer drain(resp)
	body, err := io.ReadAll(io.LimitReader(resp.Body, 4<<20))
	if err != nil {
		return nil, "", false, err
	}
	return body, digestOf(body), true, nil
}

func (r *registry) putManifest(ctx context.Context, repo, ref, mediaType string, body []byte) error {
	resp, err := r.do(ctx, http.MethodPut, "/v2/"+repo+"/manifests/"+ref, http.Header{"Content-Type": {mediaType}},
		func() io.Reader { return bytes.NewReader(body) })
	if err != nil {
		return err
	}
	if resp.StatusCode != http.StatusCreated {
		return statusError("PUT manifest "+ref, resp)
	}
	got := resp.Header.Get("Docker-Content-Digest")
	drain(resp)
	if want := digestOf(body); got != "" && got != want {
		return fmt.Errorf("PUT manifest %s: the registry stored %s, not %s", ref, got, want)
	}
	return nil
}

// Registry reads manifests and blobs from a registry, for a planner that resolves references to digests. It
// answers one authentication challenge per request, anonymously when the config has no credential.
type Registry struct{ r *registry }

// OpenRegistry connects to a registry for reading.
func OpenRegistry(c RegistryConfig) (*Registry, error) {
	r, err := newRegistry(c)
	if err != nil {
		return nil, err
	}
	return &Registry{r: r}, nil
}

// Manifest returns the manifest a tag or digest names and the digest of its bytes, or found false for none. A
// digest reference whose bytes have another digest is an error.
func (r *Registry) Manifest(ctx context.Context, repo, ref string) (body []byte, digest string, found bool, err error) {
	body, digest, found, err = r.r.manifest(ctx, repo, ref)
	if err == nil && found && strings.HasPrefix(ref, "sha256:") && digest != ref {
		return nil, "", false, fmt.Errorf("manifest %s of %s has the digest %s", ref, repo, digest)
	}
	return body, digest, found, err
}

// Blob returns a blob of at most limit bytes, checked against its digest.
func (r *Registry) Blob(ctx context.Context, repo, digest string, limit int64) ([]byte, error) {
	resp, err := r.r.do(ctx, http.MethodGet, "/v2/"+repo+"/blobs/"+digest, nil, nil)
	if err != nil {
		return nil, err
	}
	if resp.StatusCode != http.StatusOK {
		return nil, statusError("GET blob "+digest, resp)
	}
	defer drain(resp)
	body, err := io.ReadAll(io.LimitReader(resp.Body, limit+1))
	if err != nil {
		return nil, err
	}
	if int64(len(body)) > limit {
		return nil, fmt.Errorf("blob %s of %s is more than %d bytes", digest, repo, limit)
	}
	if got := digestOf(body); got != digest {
		return nil, fmt.Errorf("blob %s of %s has the digest %s", digest, repo, got)
	}
	return body, nil
}
