package incusx

import (
	"context"
	"encoding/json"
	"fmt"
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

// A hand-edited line the deploy reads safely is kept byte for byte; one it
// cannot, such as a quoted value over several lines, refuses the deploy by
// its number, so no part of a value passes for a setting or reaches the
// output.
func TestDeployKitchenKeepsHandEditedLinesAsWrittenAndRefusesWhatItCannotRead(t *testing.T) {
	host, _ := deployKitchenWithProxy(t)
	creator := TenantCreator{Server: host}
	kept0 := host.machine.files[KitchenEnvPath]
	for name, line := range map[string]string{
		"a double-quoted value over several lines": "KITCHEN_CERT=\"-----BEGIN-----\nFRAG=leaked-part\n-----END-----\"\n",
		"a line continuation":                      "KITCHEN_LONG=first \\\nFRAG=leaked-part\n",
		"an escape in a bare value":                "KITCHEN_ESC=a\\nb\n",
		"an unknown escape in double quotes":       "KITCHEN_ESC=\"a\\nb\"\n",
		"a comment that continues":                 "# note \\\nFRAG=leaked-part\n",
	} {
		host.machine.files[KitchenEnvPath] = kept0 + line
		before := host.machine.files[KitchenEnvPath]
		host.machine.writes = nil
		_, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
		if err == nil || !strings.Contains(err.Error(), fmt.Sprintf("line %d of %s", strings.Count(kept0, "\n")+1, KitchenEnvPath)) {
			t.Errorf("%s: err = %v, want a refusal that names the line of the entry", name, err)
			continue
		}
		if strings.Contains(err.Error(), "FRAG") || strings.Contains(err.Error(), "leaked") || strings.Contains(err.Error(), "BEGIN") {
			t.Errorf("%s: the refusal carries file content: %v", name, err)
		}
		if host.machine.files[KitchenEnvPath] != before || len(host.machine.writes) != 0 {
			t.Errorf("%s: a refused deploy wrote %v", name, host.machine.writes)
		}
	}
	host.machine.files[KitchenEnvPath] = kept0
	handEdited := "KITCHEN_SINGLE='a b\\c'\n" + "KITCHEN_SPACED =plain-value\n" + "# a comment\n" + "KITCHEN_BARE=x=y\n"
	host.machine.files[KitchenEnvPath] += handEdited

	kept, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
	if err == nil {
		t.Fatalf("a single-quoted value with a backslash is not refused: %+v", kept.ExtraEnv)
	}
	host.machine.files[KitchenEnvPath] = strings.Replace(host.machine.files[KitchenEnvPath], `a b\c`, "a b c", 1)
	handEdited = strings.Replace(handEdited, `a b\c`, "a b c", 1)

	if kept, err = creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret")); err != nil {
		t.Fatal(err)
	}
	if env := host.machine.files[KitchenEnvPath]; !strings.HasSuffix(env, strings.Replace(handEdited, "# a comment\n", "", 1)) {
		t.Fatalf("the hand-edited lines are not kept as written:\n%s", env)
	}
	if want := []string{"KITCHEN_PROXY_URL", "KITCHEN_PROXY_API_KEY", "KITCHEN_SINGLE", "KITCHEN_SPACED", "KITCHEN_BARE"}; !slices.Equal(kept.ExtraEnv.Kept, want) {
		t.Fatalf("kept %v, want %v", kept.ExtraEnv.Kept, want)
	}

}

// An --unset-env argument that is no name is never echoed: a pasted
// KEY=value would print the value.
func TestKitchenUnsetEnvRefusalNeverEchoesTheArgument(t *testing.T) {
	for _, arg := range []string{"KITCHEN_PROXY_API_KEY=sk-s3cret", "sk-s3cret", "lower=sk-s3cret"} {
		err := ValidateKitchenUnsetEnv([]string{"KITCHEN_X", arg}, nil)
		if err == nil || strings.Contains(err.Error(), "s3cret") || !strings.Contains(err.Error(), "number 2") {
			t.Errorf("--unset-env %s: %v", arg, err)
		}
	}
}

// Deploy A reads the file, B writes a setting meanwhile: A refuses instead
// of writing its stale copy over B's.
func TestDeployKitchenRefusesAnEnvironmentFileChangedDuringTheDeploy(t *testing.T) {
	host, _ := deployKitchenWithProxy(t)
	var other string
	host.machine.beforeSum = func() {
		host.machine.files[KitchenEnvPath] += `KITCHEN_DAILY_PAGE_FETCHES="50"` + "\n"
		other = host.machine.files[KitchenEnvPath]
	}
	req := kitchenTestRequest("s3cret")
	req.Settings.Admins = []string{"alice", "bob"}
	_, err := TenantCreator{Server: host}.DeployKitchen(context.Background(), req)
	if err == nil || !strings.Contains(err.Error(), "changed during this deploy") || !strings.Contains(err.Error(), "run the deploy again") {
		t.Fatalf("err = %v, want the overlapping write refused", err)
	}
	if host.machine.files[KitchenEnvPath] != other {
		t.Fatalf("the other deploy's setting was overwritten:\n%s", host.machine.files[KitchenEnvPath])
	}
}

// `sc-adm kitchen status` reads what it can, as on main: a file it cannot
// read gives the default admission, not a failure.
func TestKitchenStatusFallsBackOnAnUnreadableEnvironmentFile(t *testing.T) {
	host, _ := deployKitchenWithProxy(t)
	host.machine.unreadableEnv = true
	status, err := TenantCreator{Server: host}.KitchenStatus(context.Background(), "sc2", "acme")
	if err != nil || status.Admission != KitchenDefaultAdmission {
		t.Fatalf("status = %+v, err = %v; want the default admission", status, err)
	}
}

// A rename refused by the environment file leaves the record on the old
// hostname: the file is read before anything is written.
func TestDeployKitchenRefusedRenameKeepsTheRecord(t *testing.T) {
	host, _ := deployKitchenWithProxy(t)
	recorded := *host.record(t)
	host.machine.unreadableEnv = true
	host.machine.writes = nil
	renamed := kitchenTestRequest("s3cret")
	renamed.Hostname = "cook.example.com"
	if _, err := (TenantCreator{Server: host}).DeployKitchen(context.Background(), renamed); err == nil {
		t.Fatal("a deploy that cannot read the environment file is not refused")
	}
	if *host.record(t) != recorded || len(host.machine.writes) != 0 {
		t.Fatalf("a refused rename changed the record to %+v, wrote %v", *host.record(t), host.machine.writes)
	}
}

// systemd trims only ASCII whitespace and reads a line that is not UTF-8
// into the journal. A non-breaking space around a name, or bytes that are
// not UTF-8, refuse the deploy by line number: read leniently, the first
// would pass for a valid name and drop the working line, and the second
// would be kept.
func TestDeployKitchenRefusesNonASCIISpaceAndInvalidUTF8(t *testing.T) {
	host, _ := deployKitchenWithProxy(t)
	creator := TenantCreator{Server: host}
	kept0 := host.machine.files[KitchenEnvPath]
	line := strings.Count(kept0, "\n") + 1
	for name, entry := range map[string]string{
		"a non-breaking space before =":      "KITCHEN_PROXY_URL =\"http://leaked\"\n",
		"a non-breaking space before a name": " KITCHEN_OTHER=leaked\n",
		"a non-breaking space before a #":    " #=\"leaked\n",
		"a value that is not UTF-8":          "KITCHEN_BYTES=\"leaked\xff\"\n",
		"a comment that is not UTF-8":        "# leaked \xfe\n",
		"a value with a noncharacter":        "KITCHEN_PROXY_API_KEY=\"leaked\uFDD0\"\n",
		"a value with a plane noncharacter":  "KITCHEN_PROXY_API_KEY=\"leaked\U0010FFFF\"\n",
		"a padded token on its own line":     "LEAKEDTOKENBODY======\n",
		"a value with a NUL":                 "KITCHEN_PROXY_API_KEY=\"leaked\x00\"\n",
	} {
		host.machine.files[KitchenEnvPath] = kept0 + entry
		host.machine.writes = nil
		_, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret"))
		if err == nil || !strings.Contains(err.Error(), fmt.Sprintf("line %d of %s", line, KitchenEnvPath)) || strings.Contains(err.Error(), "leaked") {
			t.Errorf("%s: err = %v, want a refusal by line %d without content", name, err, line)
		}
		if len(host.machine.writes) != 0 {
			t.Errorf("%s: a refused deploy wrote %v", name, host.machine.writes)
		}
	}
}

// Status and admission read the file as they always did: with CRLF line
// endings, which systemd reads as LF, KITCHEN_ADMISSION="network" is network.
func TestKitchenStatusAndAdmissionReadCRLF(t *testing.T) {
	host, _ := deployKitchenWithProxy(t)
	creator := TenantCreator{Server: host}
	host.machine.files[KitchenEnvPath] = strings.ReplaceAll(
		strings.Replace(host.machine.files[KitchenEnvPath], `KITCHEN_ADMISSION="organization"`, `KITCHEN_ADMISSION="network"`, 1),
		"\n", "\r\n")
	status, err := creator.KitchenStatus(context.Background(), "sc2", "acme")
	if err != nil || status.Admission != "network" {
		t.Fatalf("status = %+v, err = %v; want network", status, err)
	}
	change, err := creator.SetKitchenAdmission("sc2", "acme", "organization")
	if err != nil || change.Previous != "network" || !change.Changed {
		t.Fatalf("change = %+v, err = %v; want network changed to organization", change, err)
	}
}

// A rename refused because the environment file changed during the deploy
// leaves the record on the old hostname: the compare comes before the save.
func TestDeployKitchenConcurrentChangeKeepsTheRecord(t *testing.T) {
	host, _ := deployKitchenWithProxy(t)
	recorded := *host.record(t)
	host.machine.beforeSum = func() {
		host.machine.files[KitchenEnvPath] += `KITCHEN_DAILY_PAGE_FETCHES="50"` + "\n"
	}
	renamed := kitchenTestRequest("s3cret")
	renamed.Hostname = "cook.example.com"
	if _, err := (TenantCreator{Server: host}).DeployKitchen(context.Background(), renamed); err == nil || !strings.Contains(err.Error(), "changed during this deploy") {
		t.Fatalf("err = %v, want the overlapping write refused", err)
	}
	if *host.record(t) != recorded {
		t.Fatalf("a refused rename changed the record to %+v", *host.record(t))
	}
}

// A value that starts with "=" is a setting, and the padding guard looks at
// extra settings only: main took both, so a redeploy must too.
func TestDeployKitchenKeepsValuesThatStartWithEquals(t *testing.T) {
	host, _ := deployKitchenWithProxy(t)
	creator := TenantCreator{Server: host}
	host.machine.files[KitchenEnvPath] += "KITCHEN_NOTE=\"=literal\"\nKITCHEN_GITHUB_CLIENT_ID=\"===\"\n"
	if _, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret")); err != nil {
		t.Fatalf("deploy refused a value that starts with = or an owned value of =: %v", err)
	}
	if !strings.Contains(host.machine.files[KitchenEnvPath], "KITCHEN_NOTE=\"=literal\"\n") {
		t.Fatalf("KITCHEN_NOTE was not kept:\n%s", host.machine.files[KitchenEnvPath])
	}
}

// A kept line has no size limit: the deploy copies it as written, so a line
// an earlier deploy wrote, quotes and all, never refuses the next one.
func TestDeployKitchenKeepsALongLine(t *testing.T) {
	host, _ := deployKitchenWithProxy(t)
	creator := TenantCreator{Server: host}
	long := "KITCHEN_LONG=\"" + strings.Repeat("x", KitchenEnvMaxLine) + "\""
	host.machine.files[KitchenEnvPath] += long + "\n"
	if _, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret")); err != nil {
		t.Fatalf("deploy refused a kept line of %d bytes: %v", len(long), err)
	}
	if !strings.Contains(host.machine.files[KitchenEnvPath], long+"\n") {
		t.Fatal("the long line was not kept as written")
	}
}

// A kept extra setting of nothing but "=" is refused by its line number,
// unless this run removes or replaces it: --unset-env is the way out.
func TestDeployKitchenPaddingLineCanBeUnset(t *testing.T) {
	host, _ := deployKitchenWithProxy(t)
	creator := TenantCreator{Server: host}
	host.machine.files[KitchenEnvPath] += "LEAKEDTOKENBODY=\"==\"\n"
	if _, err := creator.DeployKitchen(context.Background(), kitchenTestRequest("s3cret")); err == nil || strings.Contains(err.Error(), "LEAKED") {
		t.Fatalf("err = %v, want a refusal by line number", err)
	}
	req := kitchenTestRequest("s3cret")
	req.Settings.UnsetExtra = []string{"LEAKEDTOKENBODY"}
	if _, err := creator.DeployKitchen(context.Background(), req); err != nil {
		t.Fatalf("--unset-env of the line was refused: %v", err)
	}
	if strings.Contains(host.machine.files[KitchenEnvPath], "LEAKEDTOKENBODY") {
		t.Fatal("the unset line is still in the file")
	}
}
