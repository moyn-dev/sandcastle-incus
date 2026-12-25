package cli

import (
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

	"github.com/moyn-dev/sandcastle-incus/internal/workstation"
)

// signUpKitchen answers the Workstation sign-up: pending polls first, then the approval.
func signUpKitchen(t *testing.T, pending int) (*httptest.Server, *[]string) {
	t.Helper()
	var mu sync.Mutex
	var bodies []string
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		mu.Lock()
		bodies = append(bodies, r.URL.Path+" "+string(body))
		mu.Unlock()
		w.Header().Set("Content-Type", "application/json")
		switch r.URL.Path {
		case "/api/workstation/sign-ups":
			_, _ = w.Write([]byte(`{"user_code":"ABCD-EFGH","secret":"s3cret","url":"https://k.example/settings/workstations/approve","interval":0,"expires_in":600}`))
		case "/api/workstation/sign-ups/poll":
			if pending > 0 {
				pending--
				_, _ = w.Write([]byte(`{"state":"pending"}`))
				return
			}
			_, _ = w.Write([]byte(`{"state":"approved","key":"scws_abc","workstation":{"id":"W-3","name":"laptop"},"login":"alice"}`))
		}
	}))
	t.Cleanup(server.Close)
	return server, &bodies
}

func workstationTestRun(t *testing.T) commandConfig {
	t.Helper()
	t.Setenv("HOME", t.TempDir())
	t.Setenv("PATH", t.TempDir()) // no t3
	floor := workstationPollFloor
	workstationPollFloor = time.Millisecond
	t.Cleanup(func() { workstationPollFloor = floor })
	return commandConfig{adminConfig: testAdminConfig()}
}

func TestWorkstationSignUpWritesTheKeyAndRefusesToOverwriteIt(t *testing.T) {
	config := workstationTestRun(t)
	server, bodies := signUpKitchen(t, 2)

	stdout, stderr, err := executeForTestWithConfigAndStderr(t, config, "workstation", "sign-up", "--kitchen", server.URL+"/", "--name", "laptop")
	if err != nil {
		t.Fatalf("sign-up: %v\n%s", err, stderr)
	}
	if !strings.Contains(stderr, "https://k.example/settings/workstations/approve") || !strings.Contains(stderr, "ABCD-EFGH") || strings.Contains(stderr, "?code=") {
		t.Fatalf("stderr:\n%s", stderr)
	}
	if !strings.Contains(stdout, "Approved by alice") || !strings.Contains(stdout, "W-3") {
		t.Fatalf("stdout:\n%s", stdout)
	}
	if !strings.Contains((*bodies)[0], `"hostname":"laptop"`) {
		t.Fatalf("the sign-up sent %s", (*bodies)[0])
	}
	dir := workstationDir()
	for path, mode := range map[string]os.FileMode{string(dir): 0o700, dir.Key(): 0o600} {
		info, err := os.Stat(path)
		if err != nil || info.Mode().Perm() != mode {
			t.Fatalf("%s: %v, %v", path, info.Mode(), err)
		}
	}
	if key, _ := dir.ReadKey(); key != "scws_abc" {
		t.Fatalf("key %q", key)
	}
	saved, err := dir.ReadConfig()
	if err != nil || saved != (workstation.Config{Kitchen: server.URL, Workstation: "W-3", Name: "laptop"}) {
		t.Fatalf("config %+v, %v", saved, err)
	}
	if data, _ := os.ReadFile(dir.State()); !strings.Contains(string(data), `"links": {}`) {
		t.Fatalf("state.json %s", data)
	}
	if strings.Contains(stdout+stderr, "scws_abc") {
		t.Fatal("the key was printed")
	}

	if _, _, err := executeForTestWithConfigAndStderr(t, config, "workstation", "sign-up", "--kitchen", server.URL); err == nil || !strings.Contains(err.Error(), "--replace") {
		t.Fatalf("a second sign-up: %v", err)
	}
	if _, _, err := executeForTestWithConfigAndStderr(t, config, "workstation", "sign-up", "--kitchen", server.URL, "--replace"); err != nil {
		t.Fatalf("--replace: %v", err)
	}
}

func TestWorkstationStatusShowsTheLinksAndNeverTheKey(t *testing.T) {
	config := workstationTestRun(t)
	dir := workstationDir()
	if err := dir.SignedUp("scws_secret", workstation.Config{Kitchen: "https://k.example", Workstation: "W-3", Name: "laptop"}); err != nil {
		t.Fatal(err)
	}
	until := time.Date(2027, 1, 24, 0, 0, 0, 0, time.UTC)
	if err := dir.WriteState(workstation.State{Links: map[string]workstation.Link{"B-12": {EnvironmentID: "env-9", URL: "https://a.example", Access: "auto", LinkUntil: until}}}); err != nil {
		t.Fatal(err)
	}
	stdout, _, err := executeForTestWithConfigAndStderr(t, config, "workstation", "status")
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"Workstation W-3 (laptop) of https://k.example", "key: present", "B-12", "env-9", "2027-01-24T00:00:00Z"} {
		if !strings.Contains(stdout, want) {
			t.Fatalf("status lacks %q:\n%s", want, stdout)
		}
	}
	stdout, _, err = executeForTestWithConfigAndStderr(t, config, "workstation", "status", "--json")
	if err != nil {
		t.Fatal(err)
	}
	var answer map[string]any
	if err := json.Unmarshal([]byte(stdout), &answer); err != nil || answer["key_present"] != true || answer["workstation"] != "W-3" {
		t.Fatalf("json %v, %v", answer, err)
	}
	if strings.Contains(stdout, "scws_secret") {
		t.Fatal("status printed the key")
	}
}

func TestWorkstationRunStopsWithExit3WhenTheKitchenRefusesTheKey(t *testing.T) {
	config := workstationTestRun(t)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(401)
		_, _ = w.Write([]byte(`{"error":"unauthenticated"}`))
	}))
	t.Cleanup(server.Close)
	t.Setenv("T3CODE_HOME", t.TempDir())
	if err := workstationDir().SignedUp("scws_old", workstation.Config{Kitchen: server.URL, Workstation: "W-3"}); err != nil {
		t.Fatal(err)
	}
	_, _, err := executeForTestWithConfigAndStderr(t, config, "workstation", "run")
	var status *exitStatusError
	if !errors.As(err, &status) || status.code != workstation.ExitStopped || !errors.Is(err, workstation.ErrUnauthorized) {
		t.Fatalf("run = %v, want exit 3", err)
	}
	settings, _ := os.ReadFile(filepath.Join(os.Getenv("T3CODE_HOME"), "userdata", "settings.json"))
	if !strings.Contains(string(settings), `"linkedEnvironmentsEnabled": true`) {
		t.Fatalf("T3 settings %s", settings)
	}

	t.Setenv(workstation.StopExitEnv, "0")
	if _, _, err := executeForTestWithConfigAndStderr(t, config, "workstation", "run"); !errors.As(err, &status) || status.code != 0 {
		t.Fatalf("under launchd: %v", err)
	}
}

func TestWorkstationRunWithoutASignUpStopsWithExit3(t *testing.T) {
	config := workstationTestRun(t)
	_, _, err := executeForTestWithConfigAndStderr(t, config, "workstation", "run")
	var status *exitStatusError
	if !errors.As(err, &status) || status.code != workstation.ExitStopped {
		t.Fatalf("run = %v", err)
	}
}

func TestWorkstationBoxLaunchSendsLinkToOnlyWhenGiven(t *testing.T) {
	kitchen := newFakeKitchen(t)
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	if _, _, err := run.sc("box", "launch", "moyn-dev/kitchen#12", "--detach", "--link-to", "laptop"); err != nil {
		t.Fatal(err)
	}
	if _, _, err := run.sc("box", "launch", "moyn-dev/kitchen#12", "--detach"); err != nil {
		t.Fatal(err)
	}
	if len(kitchen.launchBodies) != 2 || kitchen.launchBodies[0]["link_to"] != "laptop" {
		t.Fatalf("sent %v", kitchen.launchBodies)
	}
	if _, has := kitchen.launchBodies[1]["link_to"]; has {
		t.Fatalf("a launch without --link-to sent %v", kitchen.launchBodies[1])
	}
	if _, _, err := run.sc("box", "launch", "moyn-dev/kitchen#12", "--link-to", " "); err == nil {
		t.Fatal("an empty --link-to was taken")
	}
}

func TestWorkstationSignUpRefusesPlainHTTPOffLoopback(t *testing.T) {
	config := workstationTestRun(t)
	for _, kitchen := range []string{"http://kitchen.example.ts.net", "http://100.64.0.9:8080", "ftp://kitchen.example", "kitchen.example"} {
		if _, _, err := executeForTestWithConfigAndStderr(t, config, "workstation", "sign-up", "--kitchen", kitchen); err == nil {
			t.Fatalf("--kitchen %s was taken", kitchen)
		}
	}
	for _, kitchen := range []string{"https://kitchen.example.ts.net", "http://localhost:8000", "http://127.0.0.1:8000", "http://[::1]:8000"} {
		if err := checkKitchenURL(kitchen); err != nil {
			t.Fatalf("--kitchen %s: %v", kitchen, err)
		}
	}
}
