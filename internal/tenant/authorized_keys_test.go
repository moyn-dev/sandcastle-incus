package tenant

import (
	"bytes"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

const (
	testKeyA = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGXGOy4DnBsG/2BXJiynWSbSotOhgOPz7VIcBFfSoCiq a@test"
	testKeyB = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMOd7C2rifE6QjqXhhwbIu5ZD34kCHEP1v2FtQnOIV0r b@test"
	testKeyC = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMA8Y/O2WnynE6TDCjfdEKcFQVLIW/27xC7h/w9g9Jys c@test"
	testKeyD = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMlCZny9b1w/0r5VtA/IJjoKjZAbDBKvIwrPjASooFow kitchen@box"
)

func sampleKeyFacts() KeyFacts {
	return KeyFacts{
		LoginUser:  "dev",
		TenantKeys: []string{testKeyA, "  " + testKeyB + "  ", ""},
		Members: []MemberKeys{
			{Member: "zoe", Keys: []string{testKeyC}},
			{Member: "carol", Keys: []string{testKeyB + "\n" + "ssh-ed25519 CAROL carol@laptop"}},
			{Member: "mallory"},
		},
		KitchenKey: testKeyD,
	}
}

func TestDeriveAuthorizedKeysOrdersAndDeduplicates(t *testing.T) {
	keys := DeriveAuthorizedKeys(sampleKeyFacts())
	want := []string{testKeyA, testKeyB, "ssh-ed25519 CAROL carol@laptop", testKeyC, testKeyD}
	if got := keys.Lines(); !slices.Equal(got, want) {
		t.Fatalf("Lines() = %q, want %q", got, want)
	}
	wantFile := "# Tenant Authorized Keys. Written by Sandcastle. Edits are overwritten.\n" +
		"# origin tenant\n" + testKeyA + "\n" + testKeyB + "\n" +
		"# origin member carol\nssh-ed25519 CAROL carol@laptop\n" +
		"# origin member zoe\n" + testKeyC + "\n" +
		"# origin kitchen\n" + testKeyD + "\n"
	header, body, _ := strings.Cut(string(keys.File().Content), "\n")
	if body != wantFile {
		t.Fatalf("file body:\n%s\nwant:\n%s", body, wantFile)
	}
	if header != "# sandcastle-authorized-keys 1 "+string(keys.ID()) {
		t.Fatalf("header = %q, ID = %q", header, keys.ID())
	}
	if file := keys.File(); file.Name != "dev" || file.Mode != 0o644 {
		t.Fatalf("file name/mode = %q/%o", file.Name, file.Mode)
	}
}

func TestDeriveAuthorizedKeysIsDeterministic(t *testing.T) {
	first := DeriveAuthorizedKeys(sampleKeyFacts())
	shuffled := sampleKeyFacts()
	slices.Reverse(shuffled.Members)
	for _, facts := range []KeyFacts{sampleKeyFacts(), shuffled} {
		got := DeriveAuthorizedKeys(facts)
		if got.ID() != first.ID() || !bytes.Equal(got.File().Content, first.File().Content) {
			t.Fatalf("same facts gave a different set:\n%s\nvs\n%s", got.File().Content, first.File().Content)
		}
	}
	changed := sampleKeyFacts()
	changed.Members = changed.Members[1:]
	if DeriveAuthorizedKeys(changed).ID() == first.ID() {
		t.Fatal("a revoked member must change the set's ID")
	}
}

func TestDeriveAuthorizedKeysDefaultsTheLoginUser(t *testing.T) {
	if got := DeriveAuthorizedKeys(KeyFacts{}).File().Name; got != DefaultV2UnixUser {
		t.Fatalf("file name = %q", got)
	}
}

func TestParseKeyFileRoundTrips(t *testing.T) {
	for name, facts := range map[string]KeyFacts{"full": sampleKeyFacts(), "empty": {LoginUser: "dev"}} {
		t.Run(name, func(t *testing.T) {
			want := DeriveAuthorizedKeys(facts)
			got, err := ParseKeyFile("dev", want.File().Content)
			if err != nil {
				t.Fatal(err)
			}
			if got.ID() != want.ID() || !slices.Equal(got.Lines(), want.Lines()) || !slices.Equal(got.Floor(), want.Floor()) ||
				!bytes.Equal(got.File().Content, want.File().Content) || got.LoginUser() != "dev" {
				t.Fatalf("round trip differs:\n%s\nvs\n%s", got.File().Content, want.File().Content)
			}
		})
	}
}

func TestParseKeyFileNeverTakesACutFileForCurrent(t *testing.T) {
	want := DeriveAuthorizedKeys(sampleKeyFacts())
	content := want.File().Content
	for n := range len(content) {
		got, err := ParseKeyFile("dev", content[:n])
		if err == nil && got.ID() == want.ID() {
			t.Fatalf("a file cut at byte %d of %d parses as the current set", n, len(content))
		}
		if err != nil && !errors.Is(err, ErrKeyFileTorn) {
			t.Fatalf("a file cut at byte %d: err = %v, want ErrKeyFileTorn", n, err)
		}
	}
}

func TestParseKeyFileDetectsABodyEdit(t *testing.T) {
	content := DeriveAuthorizedKeys(sampleKeyFacts()).File().Content
	for name, edited := range map[string][]byte{
		"key added":   append(bytes.Clone(content), []byte("ssh-ed25519 EVIL mallory\n")...),
		"key removed": bytes.Replace(content, []byte(testKeyC+"\n"), nil, 1),
		"key changed": bytes.Replace(content, []byte("CAROL"), []byte("MALLO"), 1),
	} {
		if _, err := ParseKeyFile("dev", edited); !errors.Is(err, ErrKeyFileTorn) {
			t.Fatalf("%s: err = %v, want ErrKeyFileTorn", name, err)
		}
	}
}

func TestParseKeyFileRejectsAForeignFile(t *testing.T) {
	for name, content := range map[string]string{
		"plain authorized_keys": testKeyA + "\n",
		"other version":         "# sandcastle-authorized-keys 2 sha256:00\n",
	} {
		_, err := ParseKeyFile("dev", []byte(content))
		if err == nil || errors.Is(err, ErrKeyFileTorn) {
			t.Fatalf("%s: err = %v, want a format error", name, err)
		}
	}
}

func TestAuthorizedKeysAuthorizesByKeyMaterial(t *testing.T) {
	keys := DeriveAuthorizedKeys(sampleKeyFacts())
	material := SSHKeyMaterial(testKeyC)
	for key, want := range map[string]bool{
		testKeyC:                      true,
		material:                      true,
		material + " another-comment": true,
		testKeyD:                      true,
		"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOTHER c@test": false,
		"ssh-rsa " + strings.Fields(testKeyC)[1]:            false,
		"":                                                  false,
	} {
		if got := keys.Authorizes(key); got != want {
			t.Errorf("Authorizes(%q) = %v, want %v", key, got, want)
		}
	}
}

func TestAuthorizedKeysFloorIsTheTenantsOwnKeys(t *testing.T) {
	facts := sampleKeyFacts()
	facts.KitchenKey = testKeyA
	got := DeriveAuthorizedKeys(facts).Floor()
	if want := []string{testKeyA, testKeyB}; !slices.Equal(got, want) {
		t.Fatalf("Floor() = %q, want %q", got, want)
	}
}

func TestEmptyKeyFileHoldsOnlyComments(t *testing.T) {
	content := DeriveAuthorizedKeys(KeyFacts{LoginUser: "dev"}).File().Content
	for _, line := range strings.Split(strings.TrimSuffix(string(content), "\n"), "\n") {
		if !strings.HasPrefix(line, "#") {
			t.Fatalf("an empty set renders a non-comment line %q:\n%s", line, content)
		}
	}
}

func TestKeyFileIsReadBySSHKeygen(t *testing.T) {
	sshKeygen, err := exec.LookPath("ssh-keygen")
	if err != nil {
		t.Skip("ssh-keygen not on PATH")
	}
	keys := DeriveAuthorizedKeys(KeyFacts{LoginUser: "dev", TenantKeys: []string{testKeyA, testKeyB}, Members: []MemberKeys{{Member: "carol", Keys: []string{testKeyC}}}, KitchenKey: testKeyD})
	path := filepath.Join(t.TempDir(), "dev")
	if err := os.WriteFile(path, keys.File().Content, 0o644); err != nil {
		t.Fatal(err)
	}
	out, err := exec.Command(sshKeygen, "-lf", path).CombinedOutput()
	if err != nil {
		t.Fatalf("ssh-keygen -lf: %v\n%s", err, out)
	}
	if got := strings.Count(strings.TrimSpace(string(out)), "\n") + 1; got != len(keys.Lines()) {
		t.Fatalf("ssh-keygen printed %d fingerprints for %d keys:\n%s", got, len(keys.Lines()), out)
	}
}
