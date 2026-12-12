package cli

import (
	"context"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
)

type recordingAuthAppRunner struct {
	plan authapp.ServePlan
}

func (r *recordingAuthAppRunner) Serve(_ context.Context, plan authapp.ServePlan) error {
	r.plan = plan
	return nil
}

func TestAuthAppServePassesOIDCLoginFlags(t *testing.T) {
	runner := &recordingAuthAppRunner{}
	_, err := executeAdminForTestWithConfig(t, commandConfig{name: "sc-adm", authApp: runner},
		"auth-app", "serve", "--database", t.TempDir()+"/auth.db", "--auth-hostname", "auth.example.com",
		"--oidc-issuer", "https://ring.example.com", "--oidc-client-id", "sandcastle",
		"--oidc-client-secret", "s3cret", "--oidc-display-name", "Ring",
		"--bootstrap-oidc-admin", "Thies=thies@example.com", "--bootstrap-oidc-admin", "")
	if err != nil {
		t.Fatal(err)
	}
	plan := runner.plan
	if plan.OIDCIssuer != "https://ring.example.com" || plan.OIDCClientID != "sandcastle" || plan.OIDCClientSecret != "s3cret" || plan.OIDCDisplayName != "Ring" {
		t.Fatalf("plan OIDC = %#v", plan)
	}
	if len(plan.BootstrapOIDCAdmins) != 1 || plan.BootstrapOIDCAdmins[0] != (authapp.OIDCAdmin{UserKey: "thies", Email: "thies@example.com"}) {
		t.Fatalf("bootstrap OIDC admins = %#v", plan.BootstrapOIDCAdmins)
	}
}

func TestAuthAppServeWithoutOIDCFlagsLeavesOIDCOff(t *testing.T) {
	runner := &recordingAuthAppRunner{}
	if _, err := executeAdminForTestWithConfig(t, commandConfig{name: "sc-adm", authApp: runner},
		"auth-app", "serve", "--database", t.TempDir()+"/auth.db", "--github-client-id", "id"); err != nil {
		t.Fatal(err)
	}
	if runner.plan.OIDCIssuer != "" || len(runner.plan.BootstrapOIDCAdmins) != 0 {
		t.Fatalf("plan OIDC = %#v", runner.plan)
	}
}

func TestAuthAppDeployRejectsIncompleteOIDCBeforeAnyWork(t *testing.T) {
	for args, want := range map[string]string{
		"--oidc-issuer https://ring.example.com": "--oidc-client-id is required",
		"--oidc-client-id sandcastle":            "need --oidc-issuer",
		"--oidc-issuer https://ring.example.com --oidc-client-id c --bootstrap-oidc-admin bad": "want <user_key>=<email>",
		"--oidc-issuer https://ring.example.com --oidc-client-id c --github-client-id gh":      "go together",
	} {
		_, err := executeAdminForTestWithConfig(t, commandConfig{name: "sc-adm"},
			append([]string{"auth-app", "deploy", "--binary", "/bin/true", "--auth-hostname", "auth.example.com"}, strings.Fields(args)...)...)
		if err == nil || !strings.Contains(err.Error(), want) {
			t.Fatalf("%s: err = %v, want %q", args, err, want)
		}
	}
}

// The appliance unit passes --default-project-domains=${VAR} with the env
// file's 'true' or 'false' (ADR-0036); both forms must parse, the setting
// is off when the flag is absent, and an unset variable (systemd expands it
// to an empty value) reads as off instead of failing the unit.
func TestAuthAppServeDefaultProjectDomainsFlag(t *testing.T) {
	for args, want := range map[string]bool{
		"":                                false,
		"--default-project-domains=":      false,
		"--default-project-domains":       true,
		"--default-project-domains=true":  true,
		"--default-project-domains=false": false,
	} {
		runner := &recordingAuthAppRunner{}
		argv := append([]string{"auth-app", "serve", "--database", t.TempDir() + "/auth.db", "--github-client-id", "id"}, strings.Fields(args)...)
		if _, err := executeAdminForTestWithConfig(t, commandConfig{name: "sc-adm", authApp: runner}, argv...); err != nil {
			t.Fatalf("%q: %v", args, err)
		}
		if runner.plan.DefaultProjectDomains != want {
			t.Fatalf("%q: DefaultProjectDomains = %v, want %v", args, runner.plan.DefaultProjectDomains, want)
		}
	}
}

// The appliance unit passes --default-project-routing=${VAR} (#376). An
// appliance whose env file predates the variable expands it to nothing,
// which reads as the default, sidecar-only; a bad value stops serve.
func TestAuthAppServeDefaultProjectRoutingFlag(t *testing.T) {
	for args, want := range map[string]authapp.ProjectRouting{
		"":                                       authapp.RoutingSidecarOnly,
		"--default-project-routing=":             authapp.RoutingSidecarOnly,
		"--default-project-routing=machine":      authapp.RoutingMachine,
		"--default-project-routing=sidecar":      authapp.RoutingSidecar,
		"--default-project-routing=sidecar-only": authapp.RoutingSidecarOnly,
	} {
		runner := &recordingAuthAppRunner{}
		argv := append([]string{"auth-app", "serve", "--database", t.TempDir() + "/auth.db", "--github-client-id", "id"}, strings.Fields(args)...)
		if _, err := executeAdminForTestWithConfig(t, commandConfig{name: "sc-adm", authApp: runner}, argv...); err != nil {
			t.Fatalf("%q: %v", args, err)
		}
		if runner.plan.DefaultProjectRouting != want {
			t.Fatalf("%q: DefaultProjectRouting = %q, want %q", args, runner.plan.DefaultProjectRouting, want)
		}
	}
	runner := &recordingAuthAppRunner{}
	_, err := executeAdminForTestWithConfig(t, commandConfig{name: "sc-adm", authApp: runner}, "auth-app", "serve", "--database", t.TempDir()+"/auth.db", "--github-client-id", "id", "--default-project-routing=caddy")
	if err == nil || !strings.Contains(err.Error(), `--default-project-routing: unknown routing "caddy"`) {
		t.Fatalf("bad routing: %v", err)
	}
}

// The deploy output names the routing new claims start on, and that a
// redeploy without the flag returns to the default.
func TestDefaultProjectRoutingLine(t *testing.T) {
	for value, want := range map[string]string{
		"":        "new project domain claims start on sidecar-only routing (the default;",
		"machine": "new project domain claims start on machine routing (--default-project-routing; a deploy without the flag returns to sidecar-only)",
	} {
		if got := defaultProjectRoutingLine(value); !strings.Contains(got, want) {
			t.Fatalf("%q: %q", value, got)
		}
	}
}
