package kitchenmock

import (
	"encoding/base64"
	"net/http"
	"os/exec"
	"strings"
	"testing"
)

func lsTree(t *testing.T, m *Mock, treeish string) string {
	t.Helper()
	out, err := m.runGit(m.repos["acme/widgets"].dir, nil, "ls-tree", treeish)
	if err != nil {
		t.Fatal(err)
	}
	return out
}

func TestGitObjectsByIDFollowTheRepositoryAndModes(t *testing.T) {
	m, srv := newMock(t)
	alice := signIn(t, srv.URL, "")
	repo := srv.URL + "/repos/acme/widgets"
	status, body := call(t, "POST", srv.URL+"/_mock/commit", "", map[string]any{
		"repository": "acme/widgets",
		"files":      map[string]string{"tools/run.sh": "#!/bin/sh\n", "tools/link": "../README.md", "vendor/lib": strings.Repeat("a", 40)},
		"binary":     map[string]string{"tools/blob.bin": base64.StdEncoding.EncodeToString([]byte{0, 0xff, 0x80, '\n'})},
		"modes":      map[string]string{"tools/run.sh": "100755", "tools/link": "120000", "vendor/lib": "160000"},
		"remove":     []string{"README.md"},
	})
	if status != 200 {
		t.Fatalf("commit: %d %s", status, body)
	}
	commit := decode[map[string]string](t, body)["commit"]

	_, body = call(t, "GET", repo+"/git/ref/heads/main", alice.AccessToken, nil)
	if got := decode[map[string]any](t, body)["object"].(map[string]any)["sha"]; got != commit {
		t.Fatalf("main is at %v, not the new commit %s", got, commit)
	}
	_, body = call(t, "GET", repo+"/git/commits/"+commit, alice.AccessToken, nil)
	tree := decode[map[string]any](t, body)["tree"].(map[string]any)["sha"].(string)
	_, body = call(t, "GET", repo+"/git/trees/"+tree, alice.AccessToken, nil)
	root := decode[map[string]any](t, body)
	var tools string
	for _, e := range root["tree"].([]any) {
		entry := e.(map[string]any)
		if entry["path"] == "README.md" {
			t.Fatal("README.md was removed")
		}
		if entry["path"] == "tools" {
			if entry["mode"] != "040000" || entry["type"] != "tree" || entry["size"] != nil {
				t.Fatalf("a tree entry: %v", entry)
			}
			tools = entry["sha"].(string)
		}
	}
	_, body = call(t, "GET", repo+"/git/trees/"+tools, alice.AccessToken, nil)
	modes := map[string]string{}
	blobs := map[string]string{}
	for _, e := range decode[map[string]any](t, body)["tree"].([]any) {
		entry := e.(map[string]any)
		modes[entry["path"].(string)] = entry["mode"].(string)
		blobs[entry["path"].(string)] = entry["sha"].(string)
	}
	if modes["run.sh"] != "100755" || modes["link"] != "120000" || modes["blob.bin"] != "100644" {
		t.Fatalf("modes: %v", modes)
	}
	if !strings.Contains(lsTree(t, m, commit+":vendor"), "160000 commit "+strings.Repeat("a", 40)+"\tlib") {
		t.Fatalf("the gitlink: %s", lsTree(t, m, commit+":vendor"))
	}

	req, _ := http.NewRequest("GET", repo+"/git/blobs/"+blobs["blob.bin"], nil)
	req.Header.Set("Authorization", "Bearer "+alice.AccessToken)
	req.Header.Set("Accept", "application/vnd.github.raw")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	raw := make([]byte, 16)
	n, _ := resp.Body.Read(raw)
	resp.Body.Close()
	if string(raw[:n]) != string([]byte{0, 0xff, 0x80, '\n'}) {
		t.Fatalf("raw blob: %q", raw[:n])
	}
	cat := exec.Command("git", "cat-file", "blob", blobs["blob.bin"])
	cat.Dir = m.repos["acme/widgets"].dir
	if want, _ := cat.Output(); string(want) != string(raw[:n]) {
		t.Fatalf("git cat-file says %q", want)
	}

	if status, _ := call(t, "GET", repo+"/git/blobs/"+tools, alice.AccessToken, nil); status != 404 {
		t.Fatalf("a tree asked for as a blob: HTTP %d", status)
	}
	mallory := signIn(t, srv.URL, "mallory")
	if status, _ := call(t, "GET", repo+"/git/trees/"+tree, mallory.AccessToken, nil); status != 404 {
		t.Fatalf("mallory reads a tree: HTTP %d", status)
	}
}

func TestAnArmedCommitLandsBeforeTheFirstBlobAndObjectsCanBeMissingOrTruncated(t *testing.T) {
	m, srv := newMock(t)
	alice := signIn(t, srv.URL, "")
	repo := srv.URL + "/repos/acme/widgets"
	before := m.branchSHA(m.repos["acme/widgets"], "main")
	if status, body := call(t, "POST", srv.URL+"/_mock/commit", "", map[string]any{
		"repository": "acme/widgets", "on": "blob", "files": map[string]string{"README.md": "moved\n"},
	}); status != 200 {
		t.Fatalf("arm: %d %s", status, body)
	}
	_, body := call(t, "GET", repo+"/git/commits/"+before, alice.AccessToken, nil)
	tree := decode[map[string]any](t, body)["tree"].(map[string]any)["sha"].(string)
	_, body = call(t, "GET", repo+"/git/trees/"+tree, alice.AccessToken, nil)
	if m.branchSHA(m.repos["acme/widgets"], "main") != before {
		t.Fatal("main moved before a blob was asked for")
	}
	entries := decode[map[string]any](t, body)["tree"].([]any)
	readme := entries[0].(map[string]any)["sha"].(string)
	status, body := call(t, "GET", repo+"/git/blobs/"+readme, alice.AccessToken, nil)
	if status != 200 || !strings.Contains(string(body), base64.StdEncoding.EncodeToString([]byte("# widgets\n"))) {
		t.Fatalf("the old blob by its id: %d %s", status, body)
	}
	if m.branchSHA(m.repos["acme/widgets"], "main") == before {
		t.Fatal("main did not move at the first blob")
	}
	_, body = call(t, "GET", srv.URL+"/_mock/landed", "", nil)
	if !strings.Contains(string(body), `"on":"blob"`) {
		t.Fatalf("landed: %s", body)
	}

	call(t, "POST", srv.URL+"/_mock/objects", "", map[string]any{"repository": "acme/widgets", "sha": tree, "answer": "truncated"})
	_, body = call(t, "GET", repo+"/git/trees/"+tree, alice.AccessToken, nil)
	if got := decode[map[string]any](t, body); got["truncated"] != true || len(got["tree"].([]any)) != len(entries)-1 {
		t.Fatalf("truncated: %s", body)
	}
	call(t, "POST", srv.URL+"/_mock/objects", "", map[string]any{"repository": "acme/widgets", "sha": readme, "answer": "missing"})
	if status, _ := call(t, "GET", repo+"/git/blobs/"+readme, alice.AccessToken, nil); status != 404 {
		t.Fatalf("a missing blob: HTTP %d", status)
	}
	if status, _ := call(t, "GET", repo+"/git/trees/"+tree+"?recursive=1", alice.AccessToken, nil); status != 422 {
		t.Fatalf("a recursive tree: HTTP %d", status)
	}
	call(t, "POST", srv.URL+"/_mock/reset", "", nil)
	alice = signIn(t, srv.URL, "")
	if status, _ := call(t, "GET", repo+"/git/blobs/"+readme, alice.AccessToken, nil); status != 200 {
		t.Fatalf("a reset forgets the missing blob: HTTP %d", status)
	}
}
