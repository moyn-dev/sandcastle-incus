package workstation

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"
)

const theCode = "PAIR-0123456789abcdef"

// standInT3 is a t3 on PATH that keeps one list in a file, writes its argv and stdin to files,
// and fails a link, saying the code, while $dir/fail exists.
const standInT3 = `#!/usr/bin/env bash
dir="$(dirname "$0")"
echo "$*" >> "$dir/argv.log"
case "$1 $2" in
"environment list") cat "$dir/list.json" 2>/dev/null || echo '[]' ;;
"environment link")
  read -r url code
  echo "$url $code" >> "$dir/stdin.log"
  if [ -e "$dir/fail" ]; then echo "T3 refused the pairing code $code for $url" >&2; exit 1; fi
  n=$(( $(cat "$dir/n" 2>/dev/null || echo 0) + 1 )); echo $n > "$dir/n"
  printf '[{"environmentId":"env-%s","urls":["%s"],"access":"%s","expiresAt":"2027-01-24T12:00:00Z","status":"reachable"}]\n' "$n" "$url" "$6" > "$dir/list.json" ;;
"environment unlink") echo '[]' > "$dir/list.json" ;;
*) echo "t3 0.1.17" ;;
esac
`

type recorded struct {
	method, path, auth string
	body               []byte
}

type fakeKitchen struct {
	t        *testing.T
	mu       sync.Mutex
	server   *httptest.Server
	requests []recorded
	list     BoxList
	// pairing answers the pairing route: a status and a body.
	pairing func(renew bool) (int, any)
}

func newFakeKitchen(t *testing.T) *fakeKitchen {
	k := &fakeKitchen{t: t}
	k.pairing = func(bool) (int, any) {
		return 200, map[string]any{"url": "https://alice-a.example.ts.net", "code": theCode, "expires_at": "2026-12-25T12:02:00Z"}
	}
	k.server = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		k.mu.Lock()
		k.requests = append(k.requests, recorded{r.Method, r.URL.RequestURI(), r.Header.Get("Authorization"), body})
		k.mu.Unlock()
		w.Header().Set("Content-Type", "application/json")
		if r.Header.Get("Authorization") != "Bearer scws_key" {
			w.WriteHeader(401)
			_, _ = w.Write([]byte(`{"error":"unauthenticated"}`))
			return
		}
		switch {
		case r.Method == "GET" && r.URL.Path == "/api/workstation/boxes":
			_ = json.NewEncoder(w).Encode(k.list)
		case r.Method == "POST" && strings.HasSuffix(r.URL.Path, "/pairing"):
			var req struct{ Renew bool }
			_ = json.Unmarshal(body, &req)
			status, answer := k.pairing(req.Renew)
			w.Header().Set("Cache-Control", "no-store")
			w.WriteHeader(status)
			_ = json.NewEncoder(w).Encode(answer)
		case r.Method == "POST" && r.URL.Path == "/api/workstation/reports":
			w.WriteHeader(204)
		default:
			w.WriteHeader(404)
		}
	}))
	t.Cleanup(k.server.Close)
	return k
}

func (k *fakeKitchen) reports() []Report {
	k.mu.Lock()
	defer k.mu.Unlock()
	var out []Report
	for _, r := range k.requests {
		if r.path == "/api/workstation/reports" {
			var report Report
			if err := json.Unmarshal(r.body, &report); err != nil {
				k.t.Fatal(err)
			}
			out = append(out, report)
		}
	}
	return out
}

type serviceRun struct {
	kitchen *fakeKitchen
	service *Service
	t3dir   string
	log     *bytes.Buffer
}

func newServiceRun(t *testing.T) *serviceRun {
	t.Helper()
	t3dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(t3dir, "t3"), []byte(standInT3), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", t3dir+string(os.PathListSeparator)+os.Getenv("PATH"))
	kitchen := newFakeKitchen(t)
	kitchen.list = listOf("auto", running("B-1", "https://alice-a.example.ts.net"))
	log := &bytes.Buffer{}
	return &serviceRun{kitchen: kitchen, t3dir: t3dir, log: log, service: &Service{
		Dir:    Dir(filepath.Join(t.TempDir(), "workstation")),
		Client: Client{Base: kitchen.server.URL, Key: "scws_key"},
		T3:     T3CLI{},
		Log:    log,
		Now:    func() time.Time { return now },
		Sleep:  func(ctx context.Context, d time.Duration) error { return ctx.Err() },
	}}
}

func (r *serviceRun) read(name string) string {
	data, _ := os.ReadFile(filepath.Join(r.t3dir, name))
	return string(data)
}

// codeOnlyWhereAllowed fails when the code is anywhere but the pairing answer and t3's stdin.
func (r *serviceRun) codeOnlyWhereAllowed(t *testing.T) {
	t.Helper()
	for _, req := range r.kitchen.requests {
		if strings.Contains(req.path+string(req.body)+req.auth, theCode) {
			t.Fatalf("a request carries the code: %s %s %s", req.method, req.path, req.body)
		}
	}
	state, _ := os.ReadFile(r.service.Dir.State())
	for where, text := range map[string]string{"the log": r.log.String(), "t3's argv": r.read("argv.log"), "state.json": string(state)} {
		if strings.Contains(text, theCode) {
			t.Fatalf("%s carries the code:\n%s", where, text)
		}
	}
}

func TestWorkstationServiceLinksWithTheCodeOnStdinOnly(t *testing.T) {
	run := newServiceRun(t)
	if _, err := run.service.Converge(context.Background(), run.kitchen.list); err != nil {
		t.Fatal(err)
	}
	if got := run.read("stdin.log"); got != "https://alice-a.example.ts.net "+theCode+"\n" {
		t.Fatalf("t3 read %q on stdin", got)
	}
	if !strings.Contains(run.read("argv.log"), "environment link --from - --access auto") {
		t.Fatalf("t3 ran %q", run.read("argv.log"))
	}
	state, err := run.service.Dir.ReadState()
	if err != nil {
		t.Fatal(err)
	}
	link := state.Links["B-1"]
	if link.EnvironmentID != "env-1" || link.Access != "auto" || !link.LinkUntil.Equal(time.Date(2027, 1, 24, 12, 0, 0, 0, time.UTC)) {
		t.Fatalf("state.json holds %+v", state.Links)
	}
	reports := run.kitchen.reports()
	if len(reports) != 1 || reports[0].Result != "linked" || reports[0].Box != "B-1" || reports[0].LinkUntil == nil {
		t.Fatalf("reports %+v", reports)
	}
	run.codeOnlyWhereAllowed(t)

	// A second pass with the same list does nothing.
	before := len(run.kitchen.requests)
	if _, err := run.service.Converge(context.Background(), run.kitchen.list); err != nil {
		t.Fatal(err)
	}
	if len(run.kitchen.requests) != before {
		t.Fatalf("a second pass asked the Kitchen: %+v", run.kitchen.requests[before:])
	}

	// The Box leaves the list: unlinked, forgotten, reported.
	run.kitchen.list = listOf("auto")
	if _, err := run.service.Converge(context.Background(), run.kitchen.list); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(run.read("argv.log"), "environment unlink env-1") {
		t.Fatalf("t3 ran %q", run.read("argv.log"))
	}
	if state, _ := run.service.Dir.ReadState(); len(state.Links) != 0 {
		t.Fatalf("state.json still holds %+v", state.Links)
	}
	if reports := run.kitchen.reports(); reports[len(reports)-1].Result != "unlinked" {
		t.Fatalf("reports %+v", reports)
	}
}

func TestWorkstationServiceReportsAFailedLinkWithoutTheCode(t *testing.T) {
	run := newServiceRun(t)
	if err := os.WriteFile(filepath.Join(run.t3dir, "fail"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := run.service.Converge(context.Background(), run.kitchen.list); err != nil {
		t.Fatal(err)
	}
	reports := run.kitchen.reports()
	if len(reports) != 1 || reports[0].Result != "failed" || !strings.Contains(reports[0].Message, "refused the pairing code [code]") || len([]rune(reports[0].Message)) > MaxMessage {
		t.Fatalf("reports %+v", reports)
	}
	run.codeOnlyWhereAllowed(t)
	if state, _ := run.service.Dir.ReadState(); len(state.Links) != 0 {
		t.Fatalf("a failed link is in state.json: %+v", state.Links)
	}
	// The same failure again is not reported twice.
	if _, err := run.service.Converge(context.Background(), run.kitchen.list); err != nil {
		t.Fatal(err)
	}
	if len(run.kitchen.reports()) != 1 {
		t.Fatalf("reports %+v", run.kitchen.reports())
	}
}

func TestWorkstationServiceWaitsOutABusyRenewal(t *testing.T) {
	run := newServiceRun(t)
	run.kitchen.pairing = func(renew bool) (int, any) {
		return 409, map[string]any{"error": "busy", "retry_after": 90}
	}
	retryAt, err := run.service.Converge(context.Background(), run.kitchen.list)
	if err != nil {
		t.Fatal(err)
	}
	if !retryAt.Equal(now.Add(90 * time.Second)) {
		t.Fatalf("retry at %v", retryAt)
	}
	if len(run.kitchen.reports()) != 0 || run.read("stdin.log") != "" {
		t.Fatalf("a busy answer linked or reported: %+v", run.kitchen.reports())
	}
}

func TestWorkstationServiceStopsOnARefusedKey(t *testing.T) {
	run := newServiceRun(t)
	run.service.Client.Key = "scws_wrong"
	if err := run.service.Dir.SignedUp("scws_wrong", Config{Kitchen: run.kitchen.server.URL, Workstation: "W-1"}); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	if err := run.service.Run(ctx); !errors.Is(err, ErrUnauthorized) {
		t.Fatalf("Run = %v, want ErrUnauthorized", err)
	}
}

func TestWorkstationServiceRunConvergesFromTheLongPoll(t *testing.T) {
	run := newServiceRun(t)
	if err := run.service.Dir.SignedUp("scws_key", Config{Kitchen: run.kitchen.server.URL, Workstation: "W-1"}); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() { done <- run.service.Run(ctx) }()
	deadline := time.Now().Add(10 * time.Second)
	for len(run.kitchen.reports()) == 0 && time.Now().Before(deadline) {
		time.Sleep(20 * time.Millisecond)
	}
	cancel()
	if err := <-done; !errors.Is(err, context.Canceled) {
		t.Fatalf("Run = %v", err)
	}
	if reports := run.kitchen.reports(); len(reports) == 0 || reports[0].Result != "linked" {
		t.Fatalf("reports %+v", reports)
	}
	var polls []string
	for _, req := range run.kitchen.requests {
		if strings.HasPrefix(req.path, "/api/workstation/boxes?") {
			polls = append(polls, req.path)
		}
	}
	if len(polls) < 2 || polls[0] != "/api/workstation/boxes?after=" || polls[1] != "/api/workstation/boxes?after=v1" {
		t.Fatalf("polls %q, want after= then after=v1", polls)
	}
	run.codeOnlyWhereAllowed(t)
}

func TestWorkstationAllowLinkedEnvironmentsKeepsTheOtherKeys(t *testing.T) {
	path := filepath.Join(t.TempDir(), "userdata", "settings.json")
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(`{"theme":"dark","providerInstances":{"a":1}}`), 0o640); err != nil {
		t.Fatal(err)
	}
	if changed, err := AllowLinkedEnvironments(path); err != nil || !changed {
		t.Fatalf("changed %v, %v", changed, err)
	}
	var settings map[string]any
	data, _ := os.ReadFile(path)
	if err := json.Unmarshal(data, &settings); err != nil {
		t.Fatal(err)
	}
	if settings["linkedEnvironmentsEnabled"] != true || settings["theme"] != "dark" || settings["providerInstances"] == nil {
		t.Fatalf("settings %v", settings)
	}
	if info, _ := os.Stat(path); info.Mode().Perm() != 0o640 {
		t.Fatalf("mode %v", info.Mode())
	}
	if changed, err := AllowLinkedEnvironments(path); err != nil || changed {
		t.Fatalf("a second run changed %v, %v", changed, err)
	}
	if err := os.WriteFile(path, []byte(`[1]`), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := AllowLinkedEnvironments(path); err == nil {
		t.Fatal("a file that is no JSON object was rewritten")
	}
}

func TestWorkstationAllowLinkedEnvironmentsKeepsKeyOrderAndLargeIntegers(t *testing.T) {
	path := filepath.Join(t.TempDir(), "userdata", "settings.json")
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		t.Fatal(err)
	}
	before := `{"zeta":9007199254740993,"linkedEnvironmentsEnabled":false,"alpha":{"b":1.50,"a":[12345678901234567890]},"mid":"x"}`
	if err := os.WriteFile(path, []byte(before), 0o600); err != nil {
		t.Fatal(err)
	}
	if changed, err := AllowLinkedEnvironments(path); err != nil || !changed {
		t.Fatalf("changed %v, %v", changed, err)
	}
	data, _ := os.ReadFile(path)
	var compact bytes.Buffer
	if err := json.Compact(&compact, data); err != nil {
		t.Fatal(err)
	}
	want := `{"zeta":9007199254740993,"linkedEnvironmentsEnabled":true,"alpha":{"b":1.50,"a":[12345678901234567890]},"mid":"x"}`
	if compact.String() != want {
		t.Fatalf("settings\n%s\nwant\n%s", compact.String(), want)
	}
	if _, err := os.Stat(filepath.Join(filepath.Dir(path), ".kitchen-linked-environments.lock")); err != nil {
		t.Fatalf("no lock file beside the settings: %v", err)
	}
	for _, bad := range []string{`{"a":1} {"b":2}`, `{"a":}`, `"x"`} {
		if err := os.WriteFile(path, []byte(bad), 0o600); err != nil {
			t.Fatal(err)
		}
		if _, err := AllowLinkedEnvironments(path); err == nil {
			t.Fatalf("%s was rewritten", bad)
		}
	}
}

func TestWorkstationServiceInstallWritesTheUnitOnceAndUninstalls(t *testing.T) {
	bin := t.TempDir()
	stub := "#!/bin/sh\necho \"$*\" >> \"" + filepath.Join(bin, "calls") + "\"\n"
	if err := os.WriteFile(filepath.Join(bin, "systemctl"), []byte(stub), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))
	home := t.TempDir()
	out := &bytes.Buffer{}
	installer := Installer{Home: home, GOOS: "linux", SC: "/home/a/.local/bin/sc", Path: "/home/a/.local/bin:/usr/bin", Out: out}
	for range 2 {
		if err := installer.Install(); err != nil {
			t.Fatal(err)
		}
	}
	unit, err := os.ReadFile(filepath.Join(home, ".config", "systemd", "user", UnitName))
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"ExecStart=/home/a/.local/bin/sc workstation run", "Restart=on-failure", "RestartPreventExitStatus=3", "WantedBy=default.target"} {
		if !strings.Contains(string(unit), want) {
			t.Fatalf("the unit lacks %q:\n%s", want, unit)
		}
	}
	calls, _ := os.ReadFile(filepath.Join(bin, "calls"))
	if got := strings.Count(string(calls), "restart "+UnitName); got != 1 {
		t.Fatalf("restarted %d times; calls:\n%s", got, calls)
	}
	if err := installer.Uninstall(); err != nil {
		t.Fatal(err)
	}
	if err := installer.Uninstall(); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(home, ".config", "systemd", "user", UnitName)); !os.IsNotExist(err) {
		t.Fatalf("the unit is still there: %v", err)
	}
	if plist := (Installer{Home: home, SC: "/opt/sc & co/sc", Path: "/usr/bin"}).Plist(); !strings.Contains(plist, "/opt/sc &amp; co/sc") || !strings.Contains(plist, StopExitEnv) {
		t.Fatalf("plist:\n%s", plist)
	}
}
