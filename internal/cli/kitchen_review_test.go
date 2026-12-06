package cli

import (
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"os"
	"os/signal"
	"reflect"
	"strings"
	"syscall"
	"testing"
	"time"
)

// These are the tests of what the review of #313 found in `sc box` and
// `sc kitchen`: one test for each finding.

func (k *fakeKitchen) asked() int {
	k.mu.Lock()
	defer k.mu.Unlock()
	total := 0
	for _, count := range k.requests {
		total += count
	}
	return total
}

func TestKitchenFollowOutlastsItsTokenAndItsGrant(t *testing.T) {
	for status, want := range map[int]string{
		http.StatusPreconditionRequired: kitchenReadRenewal,
		http.StatusUnauthorized:         "Sign in to the Kitchen",
	} {
		kitchen := newFakeKitchen(t)
		// The first request for the job is the command's own read, the second
		// the first poll of the follow.
		kitchen.faultOn = map[string]map[int]int{"job": {2: status}}
		run := newKitchenRun(t, kitchen)
		run.signedIn()

		stdout, stderr, err := run.sc("kitchen", "job", "show", "7", "--follow", "--json")

		if err != nil {
			t.Fatalf("a %d in the middle of a follow ended it: %v", status, err)
		}
		if !strings.Contains(stderr, want) || len(run.opened) != 1 {
			t.Fatalf("after a %d sc opened %d browser trips and said:\n%s", status, len(run.opened), stderr)
		}
		var job map[string]any
		if json.Unmarshal([]byte(stdout), &job) != nil || job["state"] != "done" {
			t.Fatalf("after a %d the follow did not end with the job:\n%s", status, stdout)
		}
	}
}

func TestAFailedJobIsPrintedUnderJSONBeforeTheCommandFails(t *testing.T) {
	for name, args := range map[string][]string{
		"job show --follow": {"kitchen", "job", "show", "7", "--follow", "--json"},
		"box log --follow":  {"box", "log", "alice-kitchen-12", "--follow", "--json"},
		"box stop":          {"box", "stop", "alice-kitchen-12", "--json"},
		"box launch":        {"box", "launch", "moyn-dev/kitchen#12", "--json"},
	} {
		kitchen := newFakeKitchen(t)
		kitchen.failJob = true
		kitchen.handle("GET", "/cli/boxes/{box}", func(fakeKitchenCall) (int, any) {
			return 200, map[string]any{"machine": "alice-kitchen-12", "launch_job": 7}
		})
		kitchen.handle("POST", "/cli/boxes/{box}/stop", func(fakeKitchenCall) (int, any) {
			return 202, map[string]any{"job": 7, "kind": "stop", "machine": "alice-kitchen-12"}
		})
		run := newKitchenRun(t, kitchen)
		run.signedIn()

		stdout, _, err := run.sc(args...)

		if err == nil || !strings.Contains(err.Error(), "the checkout failed") {
			t.Fatalf("%s: a failed job is no error: %v", name, err)
		}
		var job map[string]any
		if json.Unmarshal([]byte(stdout), &job) != nil || job["state"] != "failed" || job["failure"] != "the checkout failed" {
			t.Fatalf("%s: stdout is not the failed job: %q", name, stdout)
		}
	}
}

// countedReader counts what a command read of its stdin.
type countedReader struct {
	from io.Reader
	read int
}

func (r *countedReader) Read(p []byte) (int, error) {
	n, err := r.from.Read(p)
	r.read += n
	return n, err
}

func TestSecretSetRefusesAValueTheKitchenCannotStoreAsItIs(t *testing.T) {
	for name, value := range map[string][]byte{
		"not valid UTF-8":    []byte("sk-live-\xff\xfe-RepositorySecret\n"),
		"larger than 64 KiB": bytes.Repeat([]byte("a"), 1<<20),
	} {
		kitchen, values := secretsKitchen(t)
		run := newKitchenRun(t, kitchen)
		run.signedIn()
		stdin := &countedReader{from: bytes.NewReader(value)}
		run.config.stdin = stdin
		run.config.stdinIsTerminal = func(io.Reader) bool { return false }
		before := kitchen.asked()

		stdout, _, err := run.sc("kitchen", "secret", "set", "API_KEY", "--repo", "acme/widgets")

		if err == nil || !strings.Contains(err.Error(), name) {
			t.Fatalf("a value that is %s: err = %v, stdout %q, sent %d values", name, err, stdout, len(*values))
		}
		if asked := kitchen.asked() - before; asked != 0 || len(*values) != 0 {
			t.Fatalf("a value that is %s was refused after %d requests", name, asked)
		}
		if most := kitchenSecretMaxBytes + 3; stdin.read > most {
			t.Fatalf("sc read %d bytes of a value that is %s, more than the %d that settle it", stdin.read, name, most)
		}
	}
}

func TestSecretSetDropsOneNewlineAndNothingElse(t *testing.T) {
	limit := strings.Repeat("a", kitchenSecretMaxBytes)
	for typed, want := range map[string]string{
		testSecretValue + "\n":     testSecretValue,
		testSecretValue + "\r\n":   testSecretValue,
		testSecretValue + "\r":     testSecretValue + "\r",
		testSecretValue + "\n\n":   testSecretValue + "\n",
		testSecretValue + "\r\r\n": testSecretValue + "\r",
		limit + "\r\n":             limit,
	} {
		kitchen, values := secretsKitchen(t)
		run := newKitchenRun(t, kitchen)
		run.signedIn()
		pipedStdin(run, typed)

		if _, _, err := run.sc("kitchen", "secret", "set", "API_KEY", "--repo", "acme/widgets"); err != nil {
			t.Fatalf("%.40q: %v", typed, err)
		}
		if len(*values) != 1 || (*values)[0] != want {
			t.Fatalf("%.40q was sent as %.40q", typed, *values)
		}
	}
}

func TestSecretUnsetIsSentOnceAndSaysWhenItDoesNotKnow(t *testing.T) {
	kitchen := newFakeKitchen(t)
	deletes := 0
	kitchen.handle("DELETE", "/cli/repositories/{owner}/{repo}/secrets/{name}", func(call fakeKitchenCall) (int, any) {
		deletes++
		if deletes == 1 {
			// The value is removed, and the answer is lost on the way.
			return 0, nil
		}
		return 200, map[string]any{"name": call.Params["name"], "had_value": false}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()

	stdout, _, err := run.sc("kitchen", "secret", "unset", "API_KEY", "--repo", "acme/widgets", "--yes")

	if err == nil || !strings.Contains(err.Error(), "does not know whether the value of API_KEY was removed") {
		t.Fatalf("err = %v, stdout %q", err, stdout)
	}
	if deletes != 1 || stdout != "" {
		t.Fatalf("sc sent the DELETE %d times and printed %q", deletes, stdout)
	}
}

func TestSlowRoutesGetTheTimeTheKitchenGivesThem(t *testing.T) {
	previous := kitchenAnswerTimeout
	t.Cleanup(func() { kitchenAnswerTimeout = previous })
	slow := func(answer map[string]any) func(fakeKitchenCall) (int, any) {
		return func(fakeKitchenCall) (int, any) {
			time.Sleep(300 * time.Millisecond)
			return 200, answer
		}
	}
	for name, args := range map[string][]string{
		"pairing":        {"box", "pair", "alice-kitchen-12"},
		"sessions":       {"box", "session", "list", "alice-kitchen-12"},
		"session":        {"box", "session", "show", "alice-kitchen-12", "5f0c"},
		"kitchen status": {"kitchen", "status"},
	} {
		kitchen := newFakeKitchen(t)
		kitchen.handle("POST", "/cli/boxes/{box}/pairing", slow(map[string]any{"pairing_url": "https://box/pair", "app_link": "t3code://pair", "minutes_left": 15}))
		kitchen.handle("GET", "/cli/boxes/{box}/sessions", slow(map[string]any{"machine": "alice-kitchen-12", "state": "running", "sessions": []any{}}))
		kitchen.handle("GET", "/cli/boxes/{box}/sessions/{session}", slow(map[string]any{"machine": "alice-kitchen-12", "state": "running", "session": "5f0c"}))
		kitchen.handle("GET", "/cli/me", slow(map[string]any{"login": "alice"}))
		run := newKitchenRun(t, kitchen)
		run.signedIn()
		// After newKitchenRun, which sets how long sc is patient in a test.
		kitchenAnswerTimeout, kitchenLaunchPatience = 50*time.Millisecond, 100*time.Millisecond

		_, _, err := run.sc(args...)

		if name == "kitchen status" {
			if err == nil {
				t.Fatalf("%s: a route with no time of its own outlasted kitchenAnswerTimeout", name)
			}
			continue
		}
		if err != nil {
			t.Fatalf("%s: sc gave up before the Kitchen's own timeout: %v", name, err)
		}
	}
}

func TestCtrlCDuringADownloadLeavesNoFile(t *testing.T) {
	// Until the download handles the signal itself, this keeps it from ending
	// the test.
	signals := make(chan os.Signal, 1)
	signal.Notify(signals, os.Interrupt)
	defer signal.Stop(signals)

	kitchen := newFakeKitchen(t)
	half := bytes.Repeat([]byte("zstd"), 16<<10)
	kitchen.handle("GET", "/cli/archives/{archive}/download", func(fakeKitchenCall) (int, any) {
		return 200, fakeKitchenStream(func(w http.ResponseWriter, r *http.Request) {
			w.Header().Set("Content-Disposition", `attachment; filename="alice-kitchen-12.tar.zst"`)
			w.WriteHeader(200)
			_, _ = w.Write(half)
			w.(http.Flusher).Flush()
			_ = syscall.Kill(os.Getpid(), syscall.SIGINT)
			select {
			case <-r.Context().Done():
			case <-time.After(2 * time.Second):
				_, _ = w.Write(half)
			}
		})
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	dir := t.TempDir()
	t.Chdir(dir)

	stdout, _, err := run.sc("box", "archive", "download", "3")

	if err == nil || !strings.Contains(err.Error(), "interrupted") {
		t.Fatalf("SIGINT did not end the download: err = %v, stdout %q", err, stdout)
	}
	if left, _ := os.ReadDir(dir); len(left) != 0 {
		t.Fatalf("an interrupted download left %v", left)
	}
}

func TestSecretCommandsTakeTheOriginOnlyFromGitHub(t *testing.T) {
	for origin, mine := range map[string]bool{
		"git@github.com:acme/widgets.git":                  true,
		"https://github.com/acme/widgets":                  true,
		"https://alice@GitHub.com/acme/widgets.git":        true,
		"ssh://git@ssh.github.com:443/acme/widgets.git":    true,
		"https://gitlab.com/acme/widgets.git":              false,
		"git@gitlab.com:acme/widgets.git":                  false,
		"ssh://git@git.example.com:2222/acme/widgets":      false,
		"https://github.com.evil.example/acme/widgets":     false,
		"https://evil.example/github.com/acme/widgets":     false,
		"git@github.example.com:acme/widgets.git":          false,
		"https://github.com@evil.example/acme/widgets":     false,
		"https://evil.example:443/acme/widgets?github.com": false,
	} {
		kitchen, values := secretsKitchen(t)
		run := newKitchenRun(t, kitchen)
		run.signedIn()
		inClone(t, origin)
		pipedStdin(run, testSecretValue+"\n")
		before := kitchen.asked()

		_, _, err := run.sc("kitchen", "secret", "set", "API_KEY")

		switch {
		case mine && (err != nil || len(*values) != 1):
			t.Fatalf("origin %s: err = %v, values sent %d", origin, err, len(*values))
		case !mine && (err == nil || !strings.Contains(err.Error(), "--repo owner/repo") || kitchen.asked() != before):
			t.Fatalf("origin %s: sc asked the Kitchen %d times, err = %v", origin, kitchen.asked()-before, err)
		}
	}
}

func TestANameThatWouldLeaveItsRouteIsRefusedBeforeAnyRequest(t *testing.T) {
	for _, bad := range []string{"", ".", "..", "a/b"} {
		for _, args := range [][]string{
			{"box", "show", bad},
			{"box", "log", bad},
			{"box", "stop", bad},
			{"box", "delete", bad, "--yes"},
			{"box", "pair", bad},
			{"box", "session", "list", bad},
			{"box", "session", "show", bad, "5f0c"},
			{"box", "session", "show", "alice-kitchen-12", bad},
			{"box", "archive", "show", bad},
			{"box", "archive", "download", bad},
			{"box", "archive", "session", bad, "5f0c"},
			{"box", "archive", "session", "3", bad},
			{"kitchen", "job", "show", bad},
			{"kitchen", "cleanup", "run", bad, "--yes"},
			{"kitchen", "secret", "set", bad, "--repo", "acme/widgets"},
			{"kitchen", "secret", "unset", bad, "--repo", "acme/widgets", "--yes"},
		} {
			kitchen := newFakeKitchen(t)
			run := newKitchenRun(t, kitchen)
			run.signedIn()
			pipedStdin(run, testSecretValue+"\n")

			_, _, err := run.sc(args...)

			if err == nil || kitchen.asked() != 0 {
				t.Errorf("sc %q: %d requests, err = %v", args, kitchen.asked(), err)
			}
		}
	}
}

// A read prints the Kitchen's answer as it came: a field sc does not know
// and a null are in it, and a null is not a zero.
func TestEveryReadPrintsTheKitchensAnswerUnchanged(t *testing.T) {
	job := func(lines string) json.RawMessage {
		return json.RawMessage(`{"id":9,"kind":"launch","state":"done","machine":"alice-kitchen-12","exit":null,"failure":null,"later":{"x":null},` +
			`"phases":[{"n":1,"name":"create","outcome":null}],"lines":` + lines + `}`)
	}
	answers := map[string]json.RawMessage{
		"GET /cli/jobs": json.RawMessage(`{"running":[],"past":[{"id":20,"login":null,"later":1}],"github_error":null,"later":null}`),
		"GET /cli/me":   json.RawMessage(`{"login":"alice","kitchen_admin":false,"github":"ready","version":"1","org":null,"later":[null]}`),
		"GET /cli/repositories/{owner}/{repo}/secrets": json.RawMessage(`{"repository":"acme/widgets","file":{"state":"none","later":null},"asked":[],"others":[],"later":0}`),
		"GET /cli/boxes/{box}/sessions":                json.RawMessage(`{"machine":"alice-kitchen-12","state":"running","sessions":null,"limit":50,"error":null,"later":""}`),
		"GET /cli/boxes/{box}/sessions/{session}":      json.RawMessage(`{"machine":"alice-kitchen-12","state":"running","session":"5f0c","chunk":null,"error":null,"later":{}}`),
	}
	for name, read := range map[string]struct {
		args []string
		want json.RawMessage
	}{
		"job list":        {[]string{"kitchen", "job", "list"}, answers["GET /cli/jobs"]},
		"status":          {[]string{"kitchen", "status"}, answers["GET /cli/me"]},
		"secret list":     {[]string{"kitchen", "secret", "list", "--repo", "acme/widgets"}, answers["GET /cli/repositories/{owner}/{repo}/secrets"]},
		"session list":    {[]string{"box", "session", "list", "alice-kitchen-12"}, answers["GET /cli/boxes/{box}/sessions"]},
		"session show":    {[]string{"box", "session", "show", "alice-kitchen-12", "5f0c"}, answers["GET /cli/boxes/{box}/sessions/{session}"]},
		"job show":        {[]string{"kitchen", "job", "show", "9"}, job(`[{"id":1,"phase":null,"text":"queued"},{"id":2,"phase":1,"text":"created","later":null}]`)},
		"job show follow": {[]string{"kitchen", "job", "show", "9", "--follow"}, job(`[]`)},
	} {
		kitchen := newFakeKitchen(t)
		for route, answer := range answers {
			method, path, _ := strings.Cut(route, " ")
			kitchen.handle(method, path, func(fakeKitchenCall) (int, any) { return 200, answer })
		}
		// The Kitchen sends a job's lines a page at a time.
		kitchen.handle("GET", "/cli/jobs/{job}", func(call fakeKitchenCall) (int, any) {
			switch call.Query.Get("after") {
			case "", "0":
				return 200, job(`[{"id":1,"phase":null,"text":"queued"}]`)
			case "1":
				return 200, job(`[{"id":2,"phase":1,"text":"created","later":null}]`)
			}
			return 200, job(`[]`)
		})
		run := newKitchenRun(t, kitchen)
		run.signedIn()

		stdout, _, err := run.sc(append(read.args, "--json")...)

		if err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		var printed, want any
		if err := json.Unmarshal([]byte(stdout), &printed); err != nil {
			t.Fatalf("%s printed no JSON: %v\n%s", name, err, stdout)
		}
		if err := json.Unmarshal(read.want, &want); err != nil {
			t.Fatal(err)
		}
		if !reflect.DeepEqual(printed, want) {
			t.Errorf("%s printed\n%s\nwant the Kitchen's answer\n%s", name, stdout, read.want)
		}
	}
}

func TestArchiveDownloadWritesToStdoutWithADash(t *testing.T) {
	kitchen := newFakeKitchen(t)
	archive := []byte(strings.Repeat("zstd bytes ", 1000))
	kitchen.handle("GET", "/cli/archives/{archive}/download", func(fakeKitchenCall) (int, any) {
		return 200, fakeKitchenFile{Name: "alice-kitchen-12.tar.zst", Data: archive}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	dir := t.TempDir()
	t.Chdir(dir)

	stdout, stderr, err := run.sc("box", "archive", "download", "3", "-o", "-")

	if err != nil || stdout != string(archive) || !strings.Contains(stderr, "Wrote archive 3 to stdout.") {
		t.Fatalf("err = %v, %d bytes on stdout, stderr:\n%s", err, len(stdout), stderr)
	}
	if left, _ := os.ReadDir(dir); len(left) != 0 {
		t.Fatalf("-o - wrote %v", left)
	}

	before := kitchen.asked()
	stdout, _, err = run.sc("box", "archive", "download", "3", "-o", "-", "--json")
	if err == nil || !strings.Contains(err.Error(), "--json") || stdout != "" || kitchen.asked() != before {
		t.Fatalf("-o - with --json: err = %v, %d bytes on stdout", err, len(stdout))
	}
}

func TestYesHasTheShortFormY(t *testing.T) {
	kitchen := newFakeKitchen(t)
	kitchen.handle("DELETE", "/cli/boxes/{box}", func(call fakeKitchenCall) (int, any) {
		return 202, map[string]any{"job": 8, "kind": "delete", "machine": call.Params["box"]}
	})
	kitchen.handle("PUT", "/cli/cleanup/mode", func(call fakeKitchenCall) (int, any) {
		return 200, map[string]any{"mode": call.Body["mode"]}
	})
	kitchen.handle("POST", "/cli/cleanup/runs", func(fakeKitchenCall) (int, any) {
		return 202, map[string]any{"started": "run"}
	})
	run := newKitchenRun(t, kitchen)
	run.signedIn()
	run.config.stdinIsTerminal = func(io.Reader) bool { return false }

	for _, args := range [][]string{
		{"box", "delete", "alice-kitchen-12", "-y", "--detach"},
		{"kitchen", "cleanup", "set-mode", "act", "-y"},
		{"kitchen", "cleanup", "run", "-y"},
	} {
		if _, _, err := run.sc(args...); err != nil {
			t.Errorf("sc %s: %v", strings.Join(args, " "), err)
		}
	}
}
