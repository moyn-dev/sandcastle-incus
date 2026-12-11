package tenant

import (
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"gopkg.in/yaml.v2"
)

func TestParseMachineKeyCheckReadsTheStateLine(t *testing.T) {
	for _, state := range []MachineKeyState{
		MachineKeysMountMissing, MachineKeysNotInstalled, MachineKeysNotEffective,
		MachineKeysFileMissing, MachineKeysFileRefused, MachineKeysEffective,
	} {
		got, err := ParseMachineKeyCheck("  + wrote something\nauthorized-keys: " + string(state) + " (why (nested))\n")
		if err != nil || got.State != state || got.Detail != "why (nested)" {
			t.Fatalf("%s: got %+v, %v", state, got, err)
		}
	}
	if got, err := ParseMachineKeyCheck("authorized-keys: effective\n"); err != nil || got != (MachineKeyCheck{State: MachineKeysEffective}) {
		t.Fatalf("got %+v, %v", got, err)
	}
	// A Machine cannot report the states only the caller can know, and a
	// script that died says nothing: neither may read as a state.
	for _, output := range []string{"authorized-keys: stopped\n", "authorized-keys: unknown\n", "authorized-keys: OK\n", "login user dev does not exist on this Machine\n", ""} {
		if got, err := ParseMachineKeyCheck(output); err == nil {
			t.Fatalf("%q parsed as %+v", output, got)
		}
	}
}

func TestOnlyEffectiveStoppedAndBareAreSettled(t *testing.T) {
	settled := map[MachineKeyState]bool{MachineKeysEffective: true, MachineKeysStopped: true, MachineKeysBare: true}
	for _, state := range []MachineKeyState{
		MachineKeysMountMissing, MachineKeysNotInstalled, MachineKeysNotEffective, MachineKeysFileMissing,
		MachineKeysFileRefused, MachineKeysEffective, MachineKeysStopped, MachineKeysBare, MachineKeysUnknown,
	} {
		if state.Settled() != settled[state] {
			t.Fatalf("%s: Settled() = %v", state, state.Settled())
		}
	}
}

func TestMachineKeyRepairNamesWhoActs(t *testing.T) {
	for state, want := range map[MachineKeyState]string{
		MachineKeysMountMissing: "sc-adm tenant keys-sync acme",
		MachineKeysNotInstalled: "sc fix web:dev --only authorized-keys",
		MachineKeysNotEffective: "sc fix web:dev --only authorized-keys",
		MachineKeysFileMissing:  "sc-adm tenant keys-sync acme",
		MachineKeysFileRefused:  "sc-adm tenant keys-sync acme",
	} {
		if got := state.Repair("acme", "web:dev"); !strings.Contains(got, want) {
			t.Fatalf("%s: repair %q lacks %q", state, got, want)
		}
	}
	// The setup is the Machine's to install; the publication is not.
	if got := MachineKeysFileMissing.Repair("acme", "web:dev"); strings.Contains(got, "sc fix") {
		t.Fatalf("file-missing sends the user to sc fix, which cannot publish: %q", got)
	}
	if got := MachineKeysEffective.Repair("acme", "web:dev"); got != "" {
		t.Fatalf("effective has a repair: %q", got)
	}
}

func TestSSHDKeysSetupRefusesANameAMatchBlockCannotCarry(t *testing.T) {
	for _, name := range []string{"", "a b", "*", "dev,root", "!root", "dev\nMatch all", "Dev", "dev'x", "-dev"} {
		if _, err := NewSSHDKeysSetup(name); err == nil {
			t.Fatalf("login user %q was accepted", name)
		}
	}
	for _, name := range []string{"dev", "thies", "kitchen-bot", "_svc", "u2000"} {
		if _, err := NewSSHDKeysSetup(name); err != nil {
			t.Fatalf("login user %q: %v", name, err)
		}
	}
}

func TestSSHDKeysDropInScopesTheKeyFileToTheLoginUser(t *testing.T) {
	setup, _ := NewSSHDKeysSetup("dev")
	var directives []string
	for _, line := range strings.Split(setup.DropIn(), "\n") {
		if line = strings.TrimSpace(line); line != "" && !strings.HasPrefix(line, "#") {
			directives = append(directives, line)
		}
	}
	// The Match line must come first: a directive above it would be global,
	// and root would read /.sc/keys/root. The default paths come before the
	// volume, so every key that logs in today still does.
	want := []string{"Match User dev", "AuthorizedKeysFile .ssh/authorized_keys .ssh/authorized_keys2 /.sc/keys/%u"}
	if strings.Join(directives, "|") != strings.Join(want, "|") {
		t.Fatalf("drop-in directives = %q, want %q", directives, want)
	}
}

func TestSSHDKeysWaitNeverKeepsSSHDFromStarting(t *testing.T) {
	var exec string
	for _, line := range strings.Split(SSHDKeysWaitUnit, "\n") {
		if strings.HasPrefix(line, "ExecStartPre=") {
			exec = strings.TrimPrefix(line, "ExecStartPre=")
		}
	}
	// "-" makes systemd ignore a failing wait, and the loop is bounded.
	if !strings.HasPrefix(exec, "-/bin/sh -c '") || !strings.Contains(exec, "[ $$i -lt 300 ]") || !strings.Contains(exec, "sleep 0.1") {
		t.Fatalf("ExecStartPre = %q", exec)
	}
	if strings.Contains(strings.ReplaceAll(exec, "$$", ""), "$") {
		t.Fatalf("a single $ is expanded by systemd, not by the shell: %q", exec)
	}
	if runtime.GOOS != "linux" {
		t.Skip("the wait loop needs a Linux shell")
	}
	// Run what systemd runs, with a mountpoint that never succeeds and a
	// sleep that returns at once: the loop must end by itself, say so, and
	// exit 0.
	stubs := t.TempDir()
	writeStub(t, stubs, "mountpoint", "echo poll >> \"$SC_STUB/polls\"; exit 1")
	writeStub(t, stubs, "sleep", "exit 0")
	script := strings.TrimSuffix(strings.TrimPrefix(strings.ReplaceAll(exec, "$$", "$"), "-/bin/sh -c '"), "'")
	cmd := osexec("/bin/sh", "-c", script)
	cmd.Env = append(os.Environ(), "PATH="+stubs+":"+os.Getenv("PATH"), "SC_STUB="+stubs)
	out, err := cmd.CombinedOutput()
	if err != nil || !strings.Contains(string(out), "not mounted after 30s, starting sshd anyway") {
		t.Fatalf("wait on a missing mount: %v\n%s", err, out)
	}
	polls, _ := os.ReadFile(filepath.Join(stubs, "polls"))
	// 30 s: 300 polls of 0.1 s, the poll that ends the loop, and the final one.
	if got := strings.Count(string(polls), "poll"); got != 302 {
		t.Fatalf("the wait polled %d times, want 302", got)
	}
}

var osexec = exec.Command

func TestCloudInitInstallsTheSSHDKeysSetup(t *testing.T) {
	setup, _ := NewSSHDKeysSetup("dev")
	docs := map[string]string{
		"profile with ingress": V2DefaultProfileUserData("dev", "ssh-ed25519 AAAA", "default", "acme", "http://10.0.0.3:9443"),
		"profile minimal":      V2DefaultProfileUserData("dev", "ssh-ed25519 AAAA", "", "", ""),
		"dev image":            V2DevUserData("dev", "ssh-ed25519 AAAA", "default.acme", true),
	}
	for name, doc := range docs {
		for _, want := range []string{
			"  - path: " + SSHDKeysDropInPath + "\n    permissions: '0644'\n    content: |\n" + indentBlock(setup.DropIn(), 6),
			"  - path: " + SSHDKeysWaitPath + "\n    permissions: '0644'\n    content: |\n" + indentBlock(SSHDKeysWaitUnit, 6),
		} {
			if !strings.Contains(doc, want) {
				t.Fatalf("%s: missing write_files entry:\n%s\nin:\n%s", name, want, doc)
			}
		}
		// The reload must come after sshd is installed and enabled, and only
		// after sshd -t accepted the configuration.
		enable := strings.Index(doc, "  - [systemctl, enable, --now, ssh]\n")
		activate := strings.Index(doc, sshdKeysRuncmd)
		if enable < 0 || activate < enable {
			t.Fatalf("%s: the sshd reload is missing or runs before sshd is enabled:\n%s", name, doc)
		}
		if !strings.Contains(sshdKeysRuncmd, "if sshd -t; then systemctl try-reload-or-restart ssh; else rm -f "+SSHDKeysDropInPath) {
			t.Fatalf("runcmd = %q", sshdKeysRuncmd)
		}
		// Baked keys are unchanged.
		if !strings.Contains(doc, "    ssh_authorized_keys:\n      - ssh-ed25519 AAAA\n") {
			t.Fatalf("%s: baked keys changed:\n%s", name, doc)
		}
	}

	// The document without jinja is plain YAML: what cloud-init will write
	// must be the files themselves, byte for byte.
	var parsed struct {
		WriteFiles []struct {
			Path, Content, Permissions string
		} `yaml:"write_files"`
		Runcmd []interface{} `yaml:"runcmd"`
	}
	if err := yaml.Unmarshal([]byte(docs["profile minimal"]), &parsed); err != nil {
		t.Fatal(err)
	}
	written := map[string]string{}
	for _, file := range parsed.WriteFiles {
		written[file.Path] = file.Content
	}
	if written[SSHDKeysDropInPath] != setup.DropIn() || written[SSHDKeysWaitPath] != SSHDKeysWaitUnit {
		t.Fatalf("cloud-init would write %q and %q", written[SSHDKeysDropInPath], written[SSHDKeysWaitPath])
	}
	found := false
	for _, entry := range parsed.Runcmd {
		if argv, ok := entry.([]interface{}); ok && len(argv) == 3 && argv[2] == sshdKeysActivate("ssh", SSHDKeysDropInPath) {
			found = true
		}
	}
	if !found {
		t.Fatalf("runcmd does not run the activation as one sh -c argument: %v", parsed.Runcmd)
	}
}

func TestCloudInitLeavesOutTheSSHDKeysSetupWhereItCannotWork(t *testing.T) {
	for name, doc := range map[string]string{
		// No login user and no sshd.
		"bare": V2BareUserData("default.acme", "http://10.0.0.3:9443"),
		// The project's profile predates the volume.
		"dev image of an older profile": V2DevUserData("dev", "ssh-ed25519 AAAA", "default.acme", false),
		// No Match block can name this user.
		"login user no Match can carry": V2DefaultProfileUserData("dev*", "ssh-ed25519 AAAA", "default", "acme", "http://10.0.0.3:9443"),
	} {
		for _, forbidden := range []string{SSHDKeysDropInPath, SSHDKeysWaitPath, "try-reload-or-restart"} {
			if strings.Contains(doc, forbidden) {
				t.Fatalf("%s: user-data carries %q:\n%s", name, forbidden, doc)
			}
		}
	}
}

// machineKeyHost is a directory tree and a set of command stubs the Machine
// key scripts run against: the files are real, sshd and systemd are played
// by stubs that read them.
type machineKeyHost struct {
	t     *testing.T
	root  string
	stubs string
	setup SSHDKeysSetup
}

func writeStub(t *testing.T, dir string, name string, body string) {
	t.Helper()
	if err := os.WriteFile(filepath.Join(dir, name), []byte("#!/bin/sh\n"+body+"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
}

func newMachineKeyHost(t *testing.T) *machineKeyHost {
	t.Helper()
	if runtime.GOOS != "linux" {
		t.Skip("the Machine key scripts need GNU stat and date")
	}
	realID, err := exec.LookPath("id")
	if err != nil {
		t.Skip(err)
	}
	realStat, err := exec.LookPath("stat")
	if err != nil {
		t.Skip(err)
	}
	h := &machineKeyHost{t: t, root: t.TempDir(), stubs: t.TempDir()}
	if err := os.Chmod(h.root, 0o755); err != nil {
		t.Fatal(err)
	}
	h.setup = SSHDKeysSetup{loginUser: "dev", root: h.root}
	dropIn := h.root + SSHDKeysDropInPath
	// sshd: -t fails on request; -T answers from the drop-in the way sshd
	// does, a Match block applying to its user only.
	writeStub(t, h.stubs, "sshd", `case "$1" in
-t)
  [ -e "$SC_STUB/sshd-invalid" ] && exit 1
  [ -e "$SC_STUB/sshd-refuses-drop-in" ] && [ -e "`+dropIn+`" ] && exit 1
  exit 0 ;;
-T)
  user="${3#user=}"; user="${user%%,*}"
  if [ -e "$SC_STUB/another-file-wins" ]; then echo "authorizedkeysfile .ssh/authorized_keys"
  elif grep -qx "Match User $user" "`+dropIn+`" 2>/dev/null || { [ -e "$SC_STUB/match-leaks" ] && [ -e "`+dropIn+`" ]; }; then
    sed -n 's/^ *AuthorizedKeysFile /authorizedkeysfile /p' "`+dropIn+`"
  else echo "authorizedkeysfile .ssh/authorized_keys .ssh/authorized_keys2"; fi ;;
esac`)
	// systemd: knows one ssh unit, loads the wait drop-in on daemon-reload,
	// and moves the state-change time on a reload.
	writeStub(t, h.stubs, "systemctl", `svc="$(cat "$SC_STUB/service")"
wait="`+h.root+`/etc/systemd/system/$svc.service.d/`+sshdKeysWaitFile+`"
case "$1" in
cat) [ "$2" = "$svc.service" ] ;;
daemon-reload) echo daemon-reload >> "$SC_STUB/calls"; rm -f "$SC_STUB/loaded-wait"; [ -e "$wait" ] && cp "$wait" "$SC_STUB/loaded-wait"; exit 0 ;;
try-reload-or-restart) echo "reload $2" >> "$SC_STUB/calls"; date +%s > "$SC_STUB/state-change" ;;
show)
  case "$*" in
  *ExecStartPre*) [ -e "$SC_STUB/loaded-wait" ] && sed -n 's/^ExecStartPre=/ExecStartPre={ argv[]=/p' "$SC_STUB/loaded-wait"; exit 0 ;;
  *ActiveState*) cat "$SC_STUB/active" ;;
  *StateChangeTimestamp*) date -u -d "@$(cat "$SC_STUB/state-change")" '+%a %Y-%m-%d %H:%M:%S UTC' ;;
  esac ;;
esac`)
	writeStub(t, h.stubs, "mountpoint", `[ -e "$SC_STUB/mounted" ]`)
	writeStub(t, h.stubs, "runuser", `shift 3; exec "$@"`)
	writeStub(t, h.stubs, "id", `[ "$2" = dev ] && exec `+realID+` -u`)
	// stat: real, but the key file's owner can be played, since a test
	// cannot chown.
	writeStub(t, h.stubs, "stat", `if [ -e "$SC_STUB/key-file-owner" ] && [ "$3" = "`+h.root+SCKeysPath+`/dev" ]; then
  case "$2" in %u|%g) cat "$SC_STUB/key-file-owner"; exit 0 ;; esac
fi
exec `+realStat+` "$@"`)
	h.stub("service", "ssh")
	h.stub("active", "active")
	h.stub("state-change", "1000000000")
	h.stub("mounted", "")
	if err := os.MkdirAll(h.root+SCKeysPath, 0o755); err != nil {
		t.Fatal(err)
	}
	h.writeKeyFile(0o644)
	return h
}

func (h *machineKeyHost) stub(name string, content string) {
	h.t.Helper()
	if err := os.WriteFile(filepath.Join(h.stubs, name), []byte(content), 0o644); err != nil {
		h.t.Fatal(err)
	}
}

func (h *machineKeyHost) unstub(name string) { os.Remove(filepath.Join(h.stubs, name)) }

func (h *machineKeyHost) writeKeyFile(mode os.FileMode) {
	h.t.Helper()
	path := h.root + SCKeysPath + "/dev"
	os.Remove(path)
	if err := os.WriteFile(path, []byte("ssh-ed25519 AAAA dev\n"), 0o644); err != nil {
		h.t.Fatal(err)
	}
	if err := os.Chmod(path, mode); err != nil {
		h.t.Fatal(err)
	}
}

func (h *machineKeyHost) calls() string {
	calls, _ := os.ReadFile(filepath.Join(h.stubs, "calls"))
	return string(calls)
}

// files lists every file under the Machine's /etc with its content.
func (h *machineKeyHost) files() map[string]string {
	files := map[string]string{}
	filepath.Walk(filepath.Join(h.root, "etc"), func(path string, info os.FileInfo, err error) error {
		if err == nil && info.Mode().IsRegular() {
			content, _ := os.ReadFile(path)
			files[strings.TrimPrefix(path, h.root)] = string(content)
		}
		return nil
	})
	return files
}

func (h *machineKeyHost) run(script string) (MachineKeyCheck, int, string) {
	h.t.Helper()
	cmd := exec.Command("/bin/sh", "-c", script)
	cmd.Env = append(os.Environ(), "PATH="+h.stubs+":"+os.Getenv("PATH"), "SC_STUB="+h.stubs)
	out, err := cmd.CombinedOutput()
	code := 0
	if err != nil {
		exit, ok := err.(*exec.ExitError)
		if !ok {
			h.t.Fatal(err)
		}
		code = exit.ExitCode()
	}
	check, _ := ParseMachineKeyCheck(string(out))
	return check, code, string(out)
}

func (h *machineKeyHost) check() MachineKeyCheck {
	h.t.Helper()
	before, calls := h.files(), h.calls()
	check, code, out := h.run(h.setup.CheckScript())
	if code != 0 {
		h.t.Fatalf("the check exited %d:\n%s", code, out)
	}
	after := h.files()
	if len(before) != len(after) || h.calls() != calls {
		h.t.Fatalf("the check changed the Machine: files %v -> %v, calls %q", before, after, h.calls())
	}
	for path, content := range before {
		if after[path] != content {
			h.t.Fatalf("the check rewrote %s", path)
		}
	}
	return check
}

func (h *machineKeyHost) expect(step string, got MachineKeyCheck, state MachineKeyState, detail string) {
	h.t.Helper()
	if got.State != state || !strings.Contains(got.Detail, detail) {
		h.t.Fatalf("%s: state %q (%s), want %q with detail %q", step, got.State, got.Detail, state, detail)
	}
}

func (h *machineKeyHost) apply() (MachineKeyCheck, int) {
	h.t.Helper()
	check, code, out := h.run(h.setup.ApplyScript())
	h.t.Logf("apply exit %d:\n%s", code, out)
	return check, code
}

func TestMachineKeyApplyTakesAMachineFromNotInstalledToEffective(t *testing.T) {
	h := newMachineKeyHost(t)
	h.expect("a Machine created before the setup shipped", h.check(), MachineKeysNotInstalled, SSHDKeysDropInPath)

	got, code := h.apply()
	h.expect("after the apply", got, MachineKeysEffective, "")
	if code != 0 {
		t.Fatalf("apply exited %d", code)
	}
	files := h.files()
	if files[SSHDKeysDropInPath] != h.setup.DropIn() || files[SSHDKeysWaitPath] != SSHDKeysWaitUnit || len(files) != 2 {
		t.Fatalf("the apply left these files: %v", files)
	}
	if h.calls() != "daemon-reload\nreload ssh\n" {
		t.Fatalf("the apply ran %q, want one daemon-reload and one sshd reload", h.calls())
	}
	h.expect("the check agrees", h.check(), MachineKeysEffective, "")

	got, code = h.apply()
	h.expect("a second apply", got, MachineKeysEffective, "")
	if code != 0 || h.calls() != "daemon-reload\nreload ssh\n" {
		t.Fatalf("a second apply was not a no-op: exit %d, calls %q", code, h.calls())
	}
}

func TestMachineKeyApplyInstallsNothingWithoutTheMount(t *testing.T) {
	h := newMachineKeyHost(t)
	h.unstub("mounted")
	h.expect("no volume", h.check(), MachineKeysMountMissing, "not installed")
	got, code := h.apply()
	h.expect("apply without the mount", got, MachineKeysMountMissing, "")
	if code != 0 || len(h.files()) != 0 || h.calls() != "" {
		t.Fatalf("apply without the mount: exit %d, files %v, calls %q", code, h.files(), h.calls())
	}

	// A Machine that lost the device after it was set up says so too.
	h.stub("mounted", "")
	h.apply()
	h.unstub("mounted")
	h.expect("device detached after the setup", h.check(), MachineKeysMountMissing, "drop-in is installed")
}

func TestMachineKeyCheckNamesWhatIsWrongWithTheKeyFile(t *testing.T) {
	h := newMachineKeyHost(t)
	h.apply()

	os.Remove(h.root + SCKeysPath + "/dev")
	h.expect("no key file", h.check(), MachineKeysFileMissing, "/dev does not exist")
	got, code := h.apply()
	h.expect("the apply cannot publish", got, MachineKeysFileMissing, "")
	if code != 0 {
		t.Fatalf("a missing key file failed the apply (exit %d): it is the publication's to repair", code)
	}

	h.writeKeyFile(0o666)
	h.expect("world-writable key file", h.check(), MachineKeysFileRefused, "has mode 666")
	h.writeKeyFile(0o664)
	h.expect("group-writable key file", h.check(), MachineKeysFileRefused, "has mode 664")

	h.writeKeyFile(0o644)
	h.stub("key-file-owner", "65534")
	h.expect("a file a host without idmapped mounts shows as nobody", h.check(), MachineKeysFileRefused, "belongs to 65534:65534")
	h.unstub("key-file-owner")

	if err := os.Chmod(h.root+SCKeysPath, 0o775); err != nil {
		t.Fatal(err)
	}
	h.expect("group-writable volume root", h.check(), MachineKeysFileRefused, SCKeysPath+" has mode 775")
	os.Chmod(h.root+SCKeysPath, 0o755)

	if os.Getuid() != 0 {
		h.writeKeyFile(0o000)
		h.expect("a file the login user cannot read", h.check(), MachineKeysFileRefused, "cannot read")
	}

	h.writeKeyFile(0o644)
	h.expect("repaired", h.check(), MachineKeysEffective, "")
}

func TestMachineKeyCheckAsksSSHDAndSystemdNotTheFiles(t *testing.T) {
	h := newMachineKeyHost(t)
	h.apply()

	h.stub("another-file-wins", "")
	h.expect("another AuthorizedKeysFile wins", h.check(), MachineKeysNotEffective, "sshd resolves AuthorizedKeysFile '.ssh/authorized_keys' for dev")
	got, code := h.apply()
	h.expect("the apply cannot win either", got, MachineKeysNotEffective, "")
	if code == 0 {
		t.Fatal("the apply exited 0 with the setup not in effect")
	}
	h.unstub("another-file-wins")

	h.stub("match-leaks", "")
	h.expect("the drop-in reaches root", h.check(), MachineKeysNotEffective, "for root as well")
	h.unstub("match-leaks")

	h.unstub("loaded-wait")
	h.expect("systemd has not loaded the wait", h.check(), MachineKeysNotEffective, "systemctl daemon-reload")
	h.stub("calls", "")
	got, _ = h.apply()
	h.expect("the apply reloads systemd", got, MachineKeysEffective, "")
	if !strings.Contains(h.calls(), "daemon-reload") {
		t.Fatalf("calls = %q", h.calls())
	}
}

// An apply that stops between writing the drop-in and reloading sshd leaves
// both files in place with the old sshd still serving. The check must not
// call that effective, and the next apply must finish the job.
func TestMachineKeyApplyCompletesAnInterruptedRun(t *testing.T) {
	h := newMachineKeyHost(t)
	h.apply()
	h.stub("state-change", "1000000000")
	now := time.Now()
	if err := os.Chtimes(h.root+SSHDKeysDropInPath, now, now); err != nil {
		t.Fatal(err)
	}
	h.expect("sshd not reloaded since the write", h.check(), MachineKeysNotEffective, "started or reloaded before")

	// A socket-activated sshd that is not running reads the file at its
	// next start.
	h.stub("active", "inactive")
	h.expect("sshd not running", h.check(), MachineKeysEffective, "")
	h.stub("active", "active")

	h.stub("calls", "")
	got, code := h.apply()
	h.expect("the next apply", got, MachineKeysEffective, "")
	if code != 0 || !strings.Contains(h.calls(), "reload ssh") {
		t.Fatalf("exit %d, calls %q", code, h.calls())
	}

	// Stopped after the first file.
	os.Remove(h.root + SSHDKeysDropInPath)
	h.expect("only the wait was written", h.check(), MachineKeysNotInstalled, SSHDKeysDropInPath)
	got, _ = h.apply()
	h.expect("completed", got, MachineKeysEffective, "")
	// Stopped with the drop-in in place and the wait gone: a VM restart
	// would refuse logins again, so this is not effective either.
	os.Remove(h.root + SSHDKeysWaitPath)
	h.expect("only the drop-in is there", h.check(), MachineKeysNotInstalled, sshdKeysWaitFile)
	got, _ = h.apply()
	h.expect("completed again", got, MachineKeysEffective, "")
	// A leftover temporary file is no drop-in: sshd includes *.conf only.
	for path := range h.files() {
		if strings.HasPrefix(path, "/etc/ssh/sshd_config.d/") && path != SSHDKeysDropInPath {
			t.Fatalf("the apply left %s next to the drop-in", path)
		}
	}
}

func TestMachineKeyApplyNeverLeavesSSHDWithAConfigurationItRefuses(t *testing.T) {
	h := newMachineKeyHost(t)
	h.stub("sshd-invalid", "")
	got, code := h.apply()
	h.expect("sshd -t fails before any change", got, MachineKeysNotInstalled, "")
	if code == 0 || len(h.files()) != 0 || h.calls() != "" {
		t.Fatalf("exit %d, files %v, calls %q: nothing may be written or reloaded", code, h.files(), h.calls())
	}
	h.unstub("sshd-invalid")

	h.stub("sshd-refuses-drop-in", "")
	got, code = h.apply()
	h.expect("sshd refuses the drop-in", got, MachineKeysNotInstalled, SSHDKeysDropInPath)
	if _, there := h.files()[SSHDKeysDropInPath]; there || code == 0 || strings.Contains(h.calls(), "reload ssh") {
		t.Fatalf("exit %d, files %v, calls %q: the refused drop-in must be gone and sshd not reloaded", code, h.files(), h.calls())
	}
}

func TestMachineKeyScriptsUseTheServiceNameOfTheImage(t *testing.T) {
	h := newMachineKeyHost(t)
	h.stub("service", "sshd")
	got, _ := h.apply()
	h.expect("an image whose unit is sshd.service", got, MachineKeysEffective, "")
	wait := "/etc/systemd/system/sshd.service.d/" + sshdKeysWaitFile
	if h.files()[wait] != SSHDKeysWaitUnit || h.calls() != "daemon-reload\nreload sshd\n" {
		t.Fatalf("files %v, calls %q", h.files(), h.calls())
	}
}

func TestMachineKeyScriptsReportNoStateForAMissingLoginUser(t *testing.T) {
	h := newMachineKeyHost(t)
	h.setup.loginUser = "nobody-here"
	for _, script := range []string{h.setup.CheckScript(), h.setup.ApplyScript()} {
		check, code, out := h.run(script)
		if code == 0 || check.State != "" || !strings.Contains(out, "does not exist on this Machine") || len(h.files()) != 0 {
			t.Fatalf("exit %d, state %q, files %v:\n%s", code, check.State, h.files(), out)
		}
	}
}
