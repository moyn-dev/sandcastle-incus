package cli

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
)

// authTokenErrorSetup enrolls two remotes; only alpha holds a CLI Auth Token.
// The global selection is beta, so a command run outside any selection file
// also lacks a token.
func authTokenErrorSetup(t *testing.T) string {
	t.Helper()
	t.Setenv("HOME", t.TempDir())
	for _, key := range []string{"SANDCASTLE_REMOTE", "SANDCASTLE_PROJECT", "SANDCASTLE_TENANT", "SANDCASTLE_AUTH_TOKEN", "SANDCASTLE_BROKER", "SANDCASTLE_AUTH_HOSTNAME"} {
		t.Setenv(key, "")
	}
	global := scconfig.SandcastleConfig{Remote: "beta", Project: "default", Tenant: "acme", Installs: map[string]string{"alpha": "a.test", "beta": "b.test"}, RemoteTenants: map[string]string{"alpha": "acme", "beta": "acme"}, RemoteAuthTokens: map[string]string{"alpha": "alpha-secret"}}
	if err := scconfig.SaveSandcastleConfig(scconfig.DefaultConfigPath(), global); err != nil {
		t.Fatal(err)
	}
	return t.TempDir()
}

func runWithLoadedConfig(t *testing.T, dir string, args ...string) error {
	t.Helper()
	t.Chdir(dir)
	cfg, err := scconfig.LoadUserWithError()
	if err != nil {
		t.Fatal(err)
	}
	_, _, err = executeForTestWithConfigAndStderr(t, commandConfig{adminConfig: cfg}, args...)
	if err == nil {
		t.Fatalf("%v: expected an error", args)
	}
	return err
}

func writeSelectionFile(t *testing.T, dir, name, remote string) string {
	t.Helper()
	path := filepath.Join(dir, name)
	if err := os.WriteFile(path, []byte("remote: "+remote+"\nproject: default\n"), 0600); err != nil {
		t.Fatal(err)
	}
	return path
}

func TestMissingAuthTokenNamesTheSelectionFile(t *testing.T) {
	root := authTokenErrorSetup(t)
	path := writeSelectionFile(t, root, scconfig.DirectoryConfigFile, "beta")
	for _, args := range [][]string{{"tenant", "list"}, {"route", "list", "--tenant", "acme"}} {
		err := runWithLoadedConfig(t, root, args...)
		for _, want := range []string{`remote "beta"`, "selected by " + path, "sc login b.test", "sc remote switch", "remove " + path} {
			if !strings.Contains(err.Error(), want) {
				t.Errorf("%v: error lacks %q: %v", args, want, err)
			}
		}
	}
}

func TestMissingAuthTokenWithoutSelectionFileKeepsTodaysText(t *testing.T) {
	root := authTokenErrorSetup(t)
	err := runWithLoadedConfig(t, root, "tenant", "list")
	if err.Error() != "CLI Auth Token is required; run sc login" {
		t.Fatalf("error = %v", err)
	}
}

func TestMissingAuthTokenNamesTheLegacySelectionFile(t *testing.T) {
	root := authTokenErrorSetup(t)
	path := writeSelectionFile(t, root, ".sandcastle", "beta")
	err := runWithLoadedConfig(t, root, "tenant", "list")
	if !strings.Contains(err.Error(), "selected by "+path) {
		t.Fatalf("error = %v", err)
	}
}

func TestMissingAuthTokenWithRemoteFromEnvironmentKeepsTodaysText(t *testing.T) {
	root := authTokenErrorSetup(t)
	writeSelectionFile(t, root, scconfig.DirectoryConfigFile, "alpha")
	t.Setenv("SANDCASTLE_REMOTE", "beta")
	err := runWithLoadedConfig(t, root, "tenant", "list")
	if err.Error() != "CLI Auth Token is required; run sc login" {
		t.Fatalf("error = %v", err)
	}
}

// A command that switches remote itself (`sc ls /<install>` binds another
// remote) keeps the file's path in its config; the file did not choose that
// remote, so the error must not blame it.
func TestMissingAuthTokenOnAnotherRemoteThanTheFilesKeepsTodaysText(t *testing.T) {
	root := authTokenErrorSetup(t)
	writeSelectionFile(t, root, scconfig.DirectoryConfigFile, "alpha")
	t.Chdir(root)
	cfg, err := scconfig.LoadUserWithError()
	if err != nil {
		t.Fatal(err)
	}
	if _, err := tenantClient(commandConfig{adminConfig: cfg}); err != nil {
		t.Fatalf("alpha has a token: %v", err)
	}
	_, err = tenantClient(commandConfig{adminConfig: adminForRemote(cfg, "beta")})
	if err == nil || err.Error() != "CLI Auth Token is required; run sc login" {
		t.Fatalf("error = %v", err)
	}
}
