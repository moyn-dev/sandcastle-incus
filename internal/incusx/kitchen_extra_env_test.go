package incusx

import (
	"context"
	"encoding/json"
	"slices"
	"strings"
	"testing"
)

const (
	kitchenTestProxyURLLine = `KITCHEN_PROXY_URL="http://proxy.example.com"` + "\n"
	kitchenTestProxyKey     = "proxy-s3cret-key"
)

func kitchenProxyRequest() KitchenDeployRequest {
	req := kitchenTestRequest("s3cret")
	req.Settings.Extra = []KitchenEnvLine{
		{Key: "KITCHEN_PROXY_URL", Value: "http://proxy.example.com"},
		{Key: "KITCHEN_PROXY_API_KEY", Value: kitchenTestProxyKey},
	}
	return req
}

func deployKitchenWithProxy(t *testing.T) (*fakeKitchenHost, string) {
	t.Helper()
	host := newFakeKitchenHost()
	first, err := TenantCreator{Server: host}.DeployKitchen(context.Background(), kitchenProxyRequest())
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(first.ExtraEnv.Added, []string{"KITCHEN_PROXY_URL", "KITCHEN_PROXY_API_KEY"}) || len(first.ExtraEnv.Kept) != 0 {
		t.Fatalf("the first deploy reports %+v", first.ExtraEnv)
	}
	env := host.machine.files[KitchenEnvPath]
	if !strings.Contains(env, kitchenTestProxyURLLine) || !strings.Contains(env, `KITCHEN_PROXY_API_KEY="`+kitchenTestProxyKey+`"`) {
		t.Fatalf("the --env-file lines are not written:\n%s", env)
	}
	return host, env
}

// #622: a redeploy without --env-file keeps the extra settings the Kitchen has.
func TestDeployKitchenKeepsExtraSettingsWithoutTheEnvFile(t *testing.T) {
	host, env := deployKitchenWithProxy(t)
	host.machine.writes = nil

	kept, err := TenantCreator{Server: host}.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
	if err != nil {
		t.Fatal(err)
	}
	if host.machine.files[KitchenEnvPath] != env || len(kept.Changed) != 0 || len(host.machine.writes) != 0 {
		t.Fatalf("a redeploy without --env-file changed %v:\n%s", kept.Changed, host.machine.files[KitchenEnvPath])
	}
	if !slices.Equal(kept.ExtraEnv.Kept, []string{"KITCHEN_PROXY_URL", "KITCHEN_PROXY_API_KEY"}) || len(kept.ExtraEnv.Added)+len(kept.ExtraEnv.Removed) != 0 {
		t.Fatalf("ExtraEnv = %+v, want both kept", kept.ExtraEnv)
	}
	out, err := json.Marshal(kept)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(out), kitchenTestProxyKey) || strings.Contains(string(out), "proxy.example.com") {
		t.Fatalf("the result carries a value of an extra setting: %s", out)
	}
}

// A line of this run's --env-file replaces the kept one in its place; the
// rest stays.
func TestDeployKitchenReplacesAKeptExtraSettingByName(t *testing.T) {
	host, _ := deployKitchenWithProxy(t)
	req := kitchenTestRequest("s3cret")
	req.Settings.Extra = []KitchenEnvLine{{Key: "KITCHEN_PROXY_URL", Value: "http://proxy2.example.com"}, {Key: "KITCHEN_DAILY_PAGE_FETCHES", Value: "50"}}

	replaced, err := TenantCreator{Server: host}.DeployKitchen(context.Background(), req)
	if err != nil {
		t.Fatal(err)
	}
	env := host.machine.files[KitchenEnvPath]
	tail := env[strings.Index(env, "KITCHEN_PROXY_URL="):]
	want := `KITCHEN_PROXY_URL="http://proxy2.example.com"` + "\n" + `KITCHEN_PROXY_API_KEY="` + kitchenTestProxyKey + `"` + "\n" + `KITCHEN_DAILY_PAGE_FETCHES="50"` + "\n"
	if tail != want || strings.Count(env, "KITCHEN_PROXY_URL=") != 1 {
		t.Fatalf("extra settings after the replace:\n%s", env)
	}
	if !slices.Equal(replaced.ExtraEnv.Kept, []string{"KITCHEN_PROXY_API_KEY"}) ||
		!slices.Equal(replaced.ExtraEnv.Added, []string{"KITCHEN_PROXY_URL", "KITCHEN_DAILY_PAGE_FETCHES"}) {
		t.Fatalf("ExtraEnv = %+v", replaced.ExtraEnv)
	}
}

// Only --unset-env removes a kept setting, and removing it again changes nothing.
func TestDeployKitchenRemovesAnExtraSettingOnlyWhenUnset(t *testing.T) {
	host, _ := deployKitchenWithProxy(t)
	creator := TenantCreator{Server: host}
	req := kitchenTestRequest("s3cret")
	req.Settings.UnsetExtra = []string{"KITCHEN_PROXY_API_KEY"}

	removed, err := creator.DeployKitchen(context.Background(), req)
	if err != nil {
		t.Fatal(err)
	}
	env := host.machine.files[KitchenEnvPath]
	if strings.Contains(env, "KITCHEN_PROXY_API_KEY") || !strings.Contains(env, kitchenTestProxyURLLine) {
		t.Fatalf("--unset-env KITCHEN_PROXY_API_KEY left:\n%s", env)
	}
	if !slices.Equal(removed.ExtraEnv.Removed, []string{"KITCHEN_PROXY_API_KEY"}) || !slices.Equal(removed.ExtraEnv.Kept, []string{"KITCHEN_PROXY_URL"}) {
		t.Fatalf("ExtraEnv = %+v", removed.ExtraEnv)
	}

	again, err := creator.DeployKitchen(context.Background(), req)
	if err != nil {
		t.Fatal(err)
	}
	if host.machine.files[KitchenEnvPath] != env || len(again.Changed) != 0 || len(again.ExtraEnv.Removed) != 0 {
		t.Fatalf("unsetting a setting the Kitchen no longer has changed %v, reports %+v", again.Changed, again.ExtraEnv)
	}
}

// A file that is there and cannot be read refuses the deploy: an empty
// reading would drop every extra setting.
func TestDeployKitchenRefusesAnEnvironmentFileItCannotRead(t *testing.T) {
	host, env := deployKitchenWithProxy(t)
	host.machine.unreadableEnv = true

	_, err := TenantCreator{Server: host}.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
	if err == nil || !strings.Contains(err.Error(), KitchenEnvPath) {
		t.Fatalf("err = %v, want the deploy refused", err)
	}
	if host.machine.files[KitchenEnvPath] != env {
		t.Fatalf("a refused deploy rewrote the environment:\n%s", host.machine.files[KitchenEnvPath])
	}
}

// A setting the deploy writes itself is never an extra one: --unset-env
// cannot remove it, and a hand-edited line of it is not kept past the flag.
func TestKitchenExtraSettingsLeaveDeployOwnedNamesToTheDeploy(t *testing.T) {
	for _, name := range []string{"KITCHEN_ADMINS", "GITHUB_CLIENT_SECRET", "KITCHEN_1PASSWORD_TOKEN", "KITCHEN_OP_BIN", "lower"} {
		if ValidateKitchenUnsetEnv([]string{name}, nil) == nil {
			t.Errorf("--unset-env %s is not refused", name)
		}
	}
	if ValidateKitchenUnsetEnv([]string{"KITCHEN_PROXY_URL"}, []KitchenEnvLine{{Key: "KITCHEN_PROXY_URL", Value: "x"}}) == nil {
		t.Error("a name both set and unset in one run is not refused")
	}
	if err := ValidateKitchenUnsetEnv([]string{"KITCHEN_NOT_THERE"}, nil); err != nil {
		t.Errorf("--unset-env of a name the Kitchen does not have: %v", err)
	}

	host, _ := deployKitchenWithProxy(t)
	host.machine.files[KitchenEnvPath] += `KITCHEN_ADMINS="mallory"` + "\n"
	if _, err := (TenantCreator{Server: host}).DeployKitchen(context.Background(), kitchenTestRequest("s3cret")); err != nil {
		t.Fatal(err)
	}
	if env := host.machine.files[KitchenEnvPath]; strings.Contains(env, "mallory") || !strings.Contains(env, "KITCHEN_PROXY_API_KEY") {
		t.Fatalf("a deploy-owned line was kept as an extra setting:\n%s", env)
	}
}

// `sc-adm update` replaces the binaries and leaves the environment file, and
// with it the extra settings, as it is.
func TestUpdateKitchenKeepsExtraSettings(t *testing.T) {
	host, env := deployKitchenWithProxy(t)
	if _, err := (TenantCreator{Server: host}).UpdateKitchen("sc2-acme-services", "kitchen",
		KitchenBinaries{Kitchen: []byte("new-kitchen"), SC: []byte("new-sc"), Version: "v0.31.0"}); err != nil {
		t.Fatal(err)
	}
	if host.machine.files[KitchenEnvPath] != env {
		t.Fatalf("an update changed the environment:\n%s", host.machine.files[KitchenEnvPath])
	}
}
