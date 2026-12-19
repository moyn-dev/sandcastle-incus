package cli

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestImageBuildFilterNarrowsTheSelection(t *testing.T) {
	in := filepath.Join(t.TempDir(), "in.json")
	body := `{"recipe":"Dockerfile","paths":["Dockerfile","packages.txt","notes/a.md"],"ignore_rules":"notes\n!packages.txt\n!sentinel\n"}`
	if err := os.WriteFile(in, []byte(body), 0o600); err != nil {
		t.Fatal(err)
	}
	out, err := executeForTest(t, "sc", "image", "build", "filter", "--input", in, "--output", "json")
	if err != nil {
		t.Fatal(err)
	}
	var res struct {
		Kept    []string `json:"kept"`
		Ignored []string `json:"ignored"`
		Visible bool     `json:"recipe_visible_to_copy"`
	}
	if err := json.Unmarshal([]byte(out), &res); err != nil {
		t.Fatalf("%v: %s", err, out)
	}
	if strings.Join(res.Kept, ",") != "Dockerfile,packages.txt" || strings.Join(res.Ignored, ",") != "notes/a.md" || !res.Visible {
		t.Fatalf("result %+v", res)
	}
}

func TestImageBuildFilterRefusesUnsafeNamesAndUnknownFields(t *testing.T) {
	dir := t.TempDir()
	for name, body := range map[string]string{
		"traversal": `{"recipe":"Dockerfile","paths":["../etc/passwd"]}`,
		"unknown":   `{"recipe":"Dockerfile","paths":[],"extra":1}`,
	} {
		in := filepath.Join(dir, name)
		_ = os.WriteFile(in, []byte(body), 0o600)
		if _, err := executeForTest(t, "sc", "image", "build", "filter", "--input", in); err == nil {
			t.Errorf("%s: accepted", name)
		}
	}
}

func TestImageBuildPlanNeedsASignedApprovalList(t *testing.T) {
	dir := t.TempDir()
	_ = os.WriteFile(filepath.Join(dir, "Dockerfile"), []byte("FROM sandcastle/kitchen-base:1\n"), 0o644)
	approvals := filepath.Join(dir, "approvals.json")
	_ = os.WriteFile(approvals, []byte(`{}`), 0o644)
	_, err := executeForTest(t, "sc", "image", "build", "plan", "--repo", dir, "--dockerfile", "Dockerfile",
		"--approvals", approvals, "--allowed-signers", filepath.Join(dir, "signers"))
	if err == nil || !strings.Contains(err.Error(), "signature") {
		t.Fatalf("err = %v", err)
	}
}
