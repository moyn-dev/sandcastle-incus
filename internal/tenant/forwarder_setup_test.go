package tenant

import (
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/sidecarroute"
)

func payloadFile(t *testing.T, path string) PlatformPayloadFile {
	t.Helper()
	files, _ := PlatformPayload()
	for _, f := range files {
		if f.Path == path {
			return f
		}
	}
	t.Fatalf("platform payload has no %s", path)
	return PlatformPayloadFile{}
}

// The forwarder's files and sc-port ship in the payload with the modes the
// Machine needs: a non-executable sc-port is not on PATH, and the unit must
// run what the build brief names.
func TestForwarderShipsInThePlatformPayload(t *testing.T) {
	for path, mode := range map[string]int{
		SCPayloadForwarderSetupPath:     0o755,
		SCPayloadSCPortPath:             0o755,
		SCPayloadForwarderCaddyfilePath: 0o644,
		SCPayloadForwarderUnitPath:      0o644,
		SCPayloadPublishPortSkillPath:   0o644,
	} {
		if f := payloadFile(t, path); f.Mode != mode {
			t.Errorf("%s mode %o, want %o", path, f.Mode, mode)
		}
	}
	unit := payloadFile(t, SCPayloadForwarderUnitPath).Content
	for _, want := range []string{
		"ExecStart=/.sc/platform/sbin/caddy run --config /etc/sandcastle/forwarder/Caddyfile --adapter caddyfile\n",
		"Restart=always\n",
		"EnvironmentFile=/etc/sandcastle/forwarder/machine.env\n",
		"WantedBy=multi-user.target\n",
		"NoNewPrivileges=yes\n",
		"ProtectSystem=full\n",
		"ProtectHome=read-only\n",
		"PrivateTmp=yes\n",
	} {
		if !strings.Contains(unit, want) {
			t.Errorf("unit lacks %q:\n%s", want, unit)
		}
	}
	caddyfile := payloadFile(t, SCPayloadForwarderCaddyfilePath).Content
	for _, want := range []string{":61080 {", "root /etc/sandcastle/ports.d", "admin off", "{$SANDCASTLE_MACHINE}"} {
		if !strings.Contains(caddyfile, want) {
			t.Errorf("forwarder Caddyfile lacks %q", want)
		}
	}
	skill := payloadFile(t, SCPayloadPublishPortSkillPath).Content
	for _, want := range []string{"name: publish-port\n", "sc-port open", "sc-port url", "allowedHosts", "ALLOWED_HOSTS", "CSRF_TRUSTED_ORIGINS", "config.hosts", "X-Forwarded-Proto", "host-only", "tailnet", "no login"} {
		if !strings.Contains(skill, want) {
			t.Errorf("skill lacks %q", want)
		}
	}
}

// forwarderSetupRoot runs the real forwarder-setup under sh against a
// throwaway root. Absolute paths are rebased textually, the platform payload
// is laid out under <root>/.sc/platform, and systemctl, chown, getent, uname
// and curl are stubs that log. machine.env gets the SIGNER a profile writes,
// whose host is the tenant sidecar's bridge address, before machineEnv.
type forwarderSetupRoot struct {
	t      *testing.T
	root   string
	script string
	shell  []string
	// out is the combined output of the last run.
	out string
}

func newForwarderSetupRoot(t *testing.T, machineEnv string) *forwarderSetupRoot {
	t.Helper()
	shell := posixShell(t)
	root := t.TempDir()
	r := &forwarderSetupRoot{t: t, root: root, shell: shell}
	stub := func(name, body string) {
		r.write("bin/"+name, "#!/bin/sh\necho \""+name+" $*\" >> \"$SC_TEST_LOG\"\n"+body)
		os.Chmod(filepath.Join(root, "bin", name), 0o755)
	}
	stub("systemctl", "exit 0\n")
	stub("chown", "exit 0\n")
	stub("uname", "echo testbox.default.acme\n")
	stub("getent", `case "$*" in
  "passwd 2000") echo 'dev:x:2000:2000::/home/dev:/bin/zsh' ;;
  "passwd caddy") [ ! -e "$SC_TEST_NO_CADDY" ] && echo 'caddy:x:999:999::/var/lib/caddy:/usr/sbin/nologin' ;;
  *) exit 2 ;;
esac
`)
	stub("curl", `cat "$SC_TEST_GUEST_PORT" 2>/dev/null || exit 22`+"\n")
	r.write("etc/sandcastle/machine.env", "SIGNER=http://10.131.0.3:9443\n"+machineEnv)
	if err := os.MkdirAll(filepath.Join(root, "etc/systemd/system"), 0o755); err != nil {
		t.Fatal(err)
	}
	r.layPayload()
	script := forwarderSetupScript
	for _, p := range []string{"/etc/sandcastle", "/etc/systemd", "/.sc/platform", "/dev/incus/sock", "/dev/lxd/sock", "/usr/local/bin"} {
		script = strings.ReplaceAll(script, p, root+p)
	}
	r.script = filepath.Join(root, "forwarder-setup")
	r.write("forwarder-setup", script)
	return r
}

func (r *forwarderSetupRoot) layPayload() {
	r.t.Helper()
	files, _ := PlatformPayload()
	for _, f := range files {
		r.write(".sc/platform/"+f.Path, f.Content)
	}
}

func (r *forwarderSetupRoot) write(path, content string) {
	r.t.Helper()
	full := filepath.Join(r.root, path)
	if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
		r.t.Fatal(err)
	}
	if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
		r.t.Fatal(err)
	}
}

func (r *forwarderSetupRoot) read(path string) string {
	r.t.Helper()
	data, err := os.ReadFile(filepath.Join(r.root, path))
	if err != nil {
		r.t.Fatalf("read %s: %v", path, err)
	}
	return string(data)
}

// guestAPI makes /dev/incus/sock a socket whose (stubbed) curl answer is
// value.
func (r *forwarderSetupRoot) guestAPI(value string) {
	r.t.Helper()
	if err := os.MkdirAll(filepath.Join(r.root, "dev", "incus"), 0o755); err != nil {
		r.t.Fatal(err)
	}
	l, err := net.Listen("unix", filepath.Join(r.root, "dev", "incus", "sock"))
	if err != nil {
		r.t.Skipf("unix socket: %v", err)
	}
	r.t.Cleanup(func() { l.Close() })
	r.write("guest-port", value)
}

// run returns the stub calls of one run.
func (r *forwarderSetupRoot) run() string {
	r.t.Helper()
	logPath := filepath.Join(r.root, "calls.log")
	os.Remove(logPath)
	cmd := exec.Command(r.shell[0], append(append([]string{}, r.shell[1:]...), r.script)...)
	cmd.Env = append(os.Environ(), "PATH="+filepath.Join(r.root, "bin")+":"+os.Getenv("PATH"), "SC_TEST_LOG="+logPath, "SC_TEST_GUEST_PORT="+filepath.Join(r.root, "guest-port"), "SC_TEST_NO_CADDY="+filepath.Join(r.root, "no-caddy-user"))
	out, err := cmd.CombinedOutput()
	r.out = string(out)
	if err != nil {
		r.t.Fatalf("forwarder-setup failed: %v\n%s", err, out)
	}
	calls, _ := os.ReadFile(logPath)
	return strings.ReplaceAll(string(calls), r.root, "{ROOT}")
}

func (r *forwarderSetupRoot) openPorts() []string {
	r.t.Helper()
	entries, err := os.ReadDir(filepath.Join(r.root, strings.TrimPrefix(sidecarroute.PortsDir, "/")))
	if err != nil {
		r.t.Fatal(err)
	}
	var ports []string
	for _, e := range entries {
		ports = append(ports, e.Name())
	}
	return ports
}

func (r *forwarderSetupRoot) systemCalls(log string) string {
	var out []string
	for _, line := range strings.Split(strings.TrimSpace(log), "\n") {
		if strings.HasPrefix(line, "systemctl ") {
			out = append(out, line)
		}
	}
	return strings.Join(out, "\n")
}

// First boot installs the payload's Caddyfile and unit, names the Machine by
// its short hostname (the FQDN would never match the sidecar's header),
// creates ports.d for the login user with the instance's default port open,
// and enables the forwarder.
func TestForwarderSetupFirstRun(t *testing.T) {
	r := newForwarderSetupRoot(t, "FQDN=testbox.default.acme\nHOME=/nonexistent\n")
	r.guestAPI("8080")
	log := r.run()
	if got := r.openPorts(); strings.Join(got, ",") != "8080" {
		t.Fatalf("open ports %v, want the instance key's 8080", got)
	}
	info, err := os.Stat(filepath.Join(r.root, "etc/sandcastle/ports.d"))
	if err != nil || info.Mode().Perm() != 0o755 {
		t.Fatalf("ports.d: %v %v", info, err)
	}
	if !strings.Contains(log, "chown -R 2000:2000 {ROOT}/etc/sandcastle/ports.d.new\n") || !strings.Contains(log, "chown 2000:2000 {ROOT}/etc/sandcastle/ports.d\n") {
		t.Fatalf("ports.d not handed to the UID-2000 login user:\n%s", log)
	}
	if got := r.read("etc/sandcastle/forwarder/Caddyfile"); got != forwarderCaddyfileContent {
		t.Fatalf("Caddyfile is not the payload's:\n%s", got)
	}
	if got := r.read("etc/systemd/system/" + ForwarderUnitName); got != forwarderUnit {
		t.Fatalf("unit is not the payload's:\n%s", got)
	}
	if got := r.read("etc/sandcastle/forwarder/machine.env"); got != "SANDCASTLE_MACHINE=testbox\nSANDCASTLE_SIDECAR=10.131.0.3\n" {
		t.Fatalf("machine.env = %q", got)
	}
	if got, want := r.systemCalls(log), "systemctl daemon-reload\nsystemctl enable --now "+ForwarderUnitName; got != want {
		t.Fatalf("systemctl calls:\n%s\nwant:\n%s", got, want)
	}
	// sc-port is on the PATH of a non-login shell (ssh machine sc-port ...),
	// which does not read the payload's shell rc.
	if got, err := os.Readlink(filepath.Join(r.root, "usr/local/bin/sc-port")); err != nil || got != filepath.Join(r.root, ".sc/platform", SCPayloadSCPortPath) {
		t.Fatalf("/usr/local/bin/sc-port -> %q, %v", got, err)
	}
}

// Without the caddy user, which the Caddy package creates, the unit cannot
// start. forwarder-setup says so and succeeds without installing or enabling
// the forwarder, so the next caddy-setup --refresh can finish the job. sc-port
// needs no Caddy, so it is linked onto the non-login PATH all the same.
func TestForwarderSetupWithoutCaddyUserOnlyLinksSCPort(t *testing.T) {
	r := newForwarderSetupRoot(t, "HOME=/nonexistent\n")
	r.write("no-caddy-user", "")
	log := r.run()
	if got := r.systemCalls(log); got != "" {
		t.Fatalf("systemctl calls without a caddy user:\n%s", got)
	}
	if !strings.Contains(r.out, "no caddy user") {
		t.Fatalf("no message about the missing caddy user:\n%s", r.out)
	}
	for _, path := range []string{"etc/systemd/system/" + ForwarderUnitName, "etc/sandcastle/ports.d", "etc/sandcastle/forwarder"} {
		if _, err := os.Stat(filepath.Join(r.root, path)); err == nil {
			t.Errorf("%s installed without a caddy user", path)
		}
	}
	if got, err := os.Readlink(filepath.Join(r.root, "usr/local/bin/sc-port")); err != nil || got != filepath.Join(r.root, ".sc/platform", SCPayloadSCPortPath) {
		t.Fatalf("/usr/local/bin/sc-port -> %q, %v", got, err)
	}
}

// The forwarder answers only the tenant sidecar, whose address is the host of
// SIGNER in machine.env. Without it forwarder-setup does not guess: it says so
// and installs nothing, as without the caddy user.
func TestForwarderSetupWithoutTheSidecarAddressInstallsNothing(t *testing.T) {
	for _, env := range []string{"HOME=/nonexistent\n", "SIGNER=http://signer.example:9443\nHOME=/nonexistent\n"} {
		r := newForwarderSetupRoot(t, "")
		r.write("etc/sandcastle/machine.env", env)
		log := r.run()
		if got := r.systemCalls(log); got != "" {
			t.Fatalf("%q: systemctl calls without the sidecar address:\n%s", env, got)
		}
		if !strings.Contains(r.out, "sidecar") || !strings.Contains(r.out, "not installed") {
			t.Fatalf("%q: no message about the sidecar address:\n%s", env, r.out)
		}
		for _, path := range []string{"etc/systemd/system/" + ForwarderUnitName, "etc/sandcastle/forwarder"} {
			if _, err := os.Stat(filepath.Join(r.root, path)); err == nil {
				t.Errorf("%q: %s installed without the sidecar address", env, path)
			}
		}
	}
}

// A Machine cloned from a saved image must not inherit the source's open
// ports or its forwarder name. The generalize step, which runs before
// forwarder-setup on the clone's first boot, removes both; forwarder-setup
// then opens the clone's own default port and names it.
func TestGeneralizeDropsTheForwarderState(t *testing.T) {
	shell := posixShell(t)
	root := t.TempDir()
	write := func(path, content string, mode os.FileMode) {
		t.Helper()
		full := filepath.Join(root, path)
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(content), mode); err != nil {
			t.Fatal(err)
		}
	}
	for _, name := range []string{"ssh-keygen", "systemd-machine-id-setup", "systemctl"} {
		write("bin/"+name, "#!/bin/sh\nexit 0\n", 0o755)
	}
	write("etc/sandcastle/ports.d/8123", "", 0o644)
	write("etc/sandcastle/ports.d/3000", "", 0o644)
	write("etc/sandcastle/forwarder/machine.env", "SANDCASTLE_MACHINE=source\n", 0o644)
	write("etc/sandcastle/forwarder/Caddyfile", forwarderCaddyfileContent, 0o644)
	script := strings.ReplaceAll(machineGeneralizeScript, "/etc/", root+"/etc/")
	script = strings.ReplaceAll(script, "/var/lib/", root+"/var/lib/")
	write("generalize", script, 0o755)
	cmd := exec.Command(shell[0], append(append([]string{}, shell[1:]...), filepath.Join(root, "generalize"))...)
	cmd.Env = append(os.Environ(), "PATH="+filepath.Join(root, "bin")+":"+os.Getenv("PATH"))
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("generalize: %v\n%s", err, out)
	}
	for _, path := range []string{"etc/sandcastle/ports.d", "etc/sandcastle/forwarder/machine.env"} {
		if _, err := os.Stat(filepath.Join(root, path)); err == nil {
			t.Errorf("clone keeps the source's %s", path)
		}
	}
}

// The default port falls back from the instance key to the Machine's own
// file to 3000; a key that is not a port is ignored.
func TestForwarderSetupDefaultPortFallbacks(t *testing.T) {
	for _, tc := range []struct {
		name, guest, file, want string
	}{
		{"no guest API, no file", "", "", "3000"},
		{"file", "", "3773\n", "3773"},
		{"key wins over file", "9000", "3773\n", "9000"},
		{"bad key", "abc", "3773\n", "3773"},
		{"bad key and bad file", "70000", "0", "3000"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			r := newForwarderSetupRoot(t, "HOME=/nonexistent\n")
			if tc.guest != "" {
				r.guestAPI(tc.guest)
			}
			if tc.file != "" {
				r.write("etc/sandcastle/default-port", tc.file)
			}
			r.run()
			if got := r.openPorts(); strings.Join(got, ",") != tc.want {
				t.Fatalf("open ports %v, want %s", got, tc.want)
			}
		})
	}
}

// The login user is the owner of HOME from machine.env, unless that is root
// (a bare Machine's /srv): then the UID-2000 user.
func TestForwarderSetupOwnerFromHome(t *testing.T) {
	if os.Getuid() == 0 {
		t.Skip("a temporary HOME would be owned by root")
	}
	mine := strconv.Itoa(os.Getuid()) + ":" + strconv.Itoa(os.Getgid())
	for home, owner := range map[string]string{t.TempDir(): mine, "/": "2000:2000"} {
		r := newForwarderSetupRoot(t, "HOME="+home+"\n")
		if log := r.run(); !strings.Contains(log, "chown "+owner+" ") {
			t.Fatalf("HOME=%s: ports.d not handed to %s:\n%s", home, owner, log)
		}
	}
}

// A second run changes nothing and calls nothing; a port the user closed,
// the default one included, stays closed; a payload update rewrites the
// files and restarts only a running forwarder, never enabling it again.
func TestForwarderSetupIsIdempotentAndKeepsTheUsersChoice(t *testing.T) {
	r := newForwarderSetupRoot(t, "HOME=/nonexistent\n")
	r.run()
	ports := filepath.Join(r.root, "etc/sandcastle/ports.d")
	if err := os.Remove(filepath.Join(ports, "3000")); err != nil {
		t.Fatal(err)
	}
	r.write("etc/sandcastle/ports.d/8123", "")

	if got := r.systemCalls(r.run()); got != "" {
		t.Fatalf("second run called systemctl:\n%s", got)
	}
	if got := r.openPorts(); strings.Join(got, ",") != "8123" {
		t.Fatalf("open ports %v after re-run, want the user's 8123 only", got)
	}

	r.write(".sc/platform/"+SCPayloadForwarderCaddyfilePath, forwarderCaddyfileContent+"# changed\n")
	if got, want := r.systemCalls(r.run()), "systemctl daemon-reload\nsystemctl try-restart "+ForwarderUnitName; got != want {
		t.Fatalf("payload update calls:\n%s\nwant:\n%s", got, want)
	}
	if got := r.read("etc/sandcastle/forwarder/Caddyfile"); !strings.HasSuffix(got, "# changed\n") {
		t.Fatal("payload update did not reach the Caddyfile")
	}
	if _, err := os.Stat(filepath.Join(r.root, "etc/sandcastle/forwarder/Caddyfile.new")); err == nil {
		t.Fatal("left Caddyfile.new behind")
	}
}

// scPortRoot runs the real sc-port against a throwaway root.
type scPortRoot struct {
	t     *testing.T
	root  string
	shell []string
	path  string
}

func newSCPortRoot(t *testing.T, machine string) *scPortRoot {
	t.Helper()
	root := t.TempDir()
	r := &scPortRoot{t: t, root: root, shell: posixShell(t)}
	if err := os.MkdirAll(filepath.Join(root, "bin"), 0o755); err != nil {
		t.Fatal(err)
	}
	// uname and tr log each call, so a test can count the lookups.
	if err := os.WriteFile(filepath.Join(root, "bin", "uname"), []byte("#!/bin/sh\necho uname >> \"$SC_TEST_LOG\"\necho "+machine+".default.acme\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	tr, err := exec.LookPath("tr")
	if err != nil {
		t.Skip("no tr")
	}
	if err := os.WriteFile(filepath.Join(root, "bin", "tr"), []byte("#!/bin/sh\necho tr >> \"$SC_TEST_LOG\"\nexec "+tr+" \"$@\"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(root, "etc/sandcastle/ports.d"), 0o755); err != nil {
		t.Fatal(err)
	}
	r.path = filepath.Join(root, "sc-port")
	if err := os.WriteFile(r.path, []byte(strings.ReplaceAll(scPortScript, "/etc/", root+"/etc/")), 0o755); err != nil {
		t.Fatal(err)
	}
	return r
}

func (r *scPortRoot) run(args ...string) (stdout, stderr string, code int) {
	r.t.Helper()
	cmd := exec.Command(r.shell[0], append(append(append([]string{}, r.shell[1:]...), r.path), args...)...)
	cmd.Env = append(os.Environ(), "PATH="+filepath.Join(r.root, "bin")+":"+os.Getenv("PATH"), "SC_TEST_LOG="+filepath.Join(r.root, "calls.log"))
	var out, errOut strings.Builder
	cmd.Stdout, cmd.Stderr = &out, &errOut
	err := cmd.Run()
	if exit, ok := err.(*exec.ExitError); ok {
		code = exit.ExitCode()
	} else if err != nil {
		r.t.Fatal(err)
	}
	return out.String(), strings.ReplaceAll(errOut.String(), r.root, "{ROOT}"), code
}

func (r *scPortRoot) domain(d string) {
	r.t.Helper()
	if err := os.WriteFile(filepath.Join(r.root, "etc/sandcastle/project-domain"), []byte(d), 0o644); err != nil {
		r.t.Fatal(err)
	}
}

func (r *scPortRoot) isOpen(port string) bool {
	_, err := os.Stat(filepath.Join(r.root, "etc/sandcastle/ports.d", port))
	return err == nil
}

func TestSCPortOpenListCloseURL(t *testing.T) {
	r := newSCPortRoot(t, "testbox")
	r.domain("default.thies.example.dev.\n")

	out, _, code := r.run("open", "8123", "9000")
	if code != 0 || out != "open 8123  https://8123-testbox.default.thies.example.dev\nopen 9000  https://9000-testbox.default.thies.example.dev\n" {
		t.Fatalf("open: %d %q", code, out)
	}
	if !r.isOpen("8123") || !r.isOpen("9000") {
		t.Fatal("open did not create the files")
	}
	// Files that are not ports (a leading zero, a name, a number above
	// 65535) are not listed: open and close refuse them too.
	for _, junk := range []string{"README", "08080", "65536", "99999"} {
		if err := os.WriteFile(filepath.Join(r.root, "etc/sandcastle/ports.d", junk), nil, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	r.run("open", "443")
	if out, _, code := r.run("list"); code != 0 || out != "443\n8123\n9000\n" {
		t.Fatalf("list: %d %q, want numeric order", code, out)
	}
	if out, _, code := r.run("close", "8123"); code != 0 || out != "closed 8123\n" || r.isOpen("8123") {
		t.Fatalf("close: %d %q", code, out)
	}
	if out, errOut, code := r.run("url", "8123"); code != 0 || out != "https://8123-testbox.default.thies.example.dev\n" || !strings.Contains(errOut, "sc-port open 8123") {
		t.Fatalf("url of a closed port: %d %q %q", code, out, errOut)
	}
	if out, errOut, code := r.run("url", "9000"); code != 0 || errOut != "" || out != "https://9000-testbox.default.thies.example.dev\n" {
		t.Fatalf("url of an open port: %d %q %q", code, out, errOut)
	}
}

// A Kitchen Box opens about a thousand ports in one call. sc-port reads the
// Machine name and the Project Domain once per call, not once per port, and
// still prints every port's URL.
func TestSCPortOpenLooksUpTheNamesOnce(t *testing.T) {
	r := newSCPortRoot(t, "testbox")
	r.domain("default.thies.example.dev\n")
	var args, want []string
	for p := 8000; p <= 9000; p++ {
		port := strconv.Itoa(p)
		args = append(args, port)
		want = append(want, "open "+port+"  https://"+port+"-testbox.default.thies.example.dev")
	}
	out, errOut, code := r.run(append([]string{"open"}, args...)...)
	if code != 0 || out != strings.Join(want, "\n")+"\n" {
		t.Fatalf("open of 1001 ports: %d %q", code, errOut)
	}
	calls, _ := os.ReadFile(filepath.Join(r.root, "calls.log"))
	if got := string(calls); strings.Count(got, "uname\n") != 1 || strings.Count(got, "tr\n") != 1 {
		t.Fatalf("lookups for one open:\n%s", got)
	}
}

func TestSCPortRefusesWhatIsNotAPort(t *testing.T) {
	r := newSCPortRoot(t, "testbox")
	for _, p := range []string{"0", "65536", "123456", "08080", "abc", "-1", "../x", ""} {
		if _, errOut, code := r.run("open", p); code != 2 || !strings.Contains(errOut, "1 to 65535") {
			t.Errorf("open %q: %d %q, want refused", p, code, errOut)
		}
	}
	if _, _, code := r.run("open", "8123", "x"); code != 2 || r.isOpen("8123") {
		t.Fatal("one bad port must refuse the whole command before anything opens")
	}
	if out, _, code := r.run("open", "65535"); code != 0 || out != "open 65535\n" {
		t.Fatalf("open 65535 without a domain: %d %q", code, out)
	}
	for _, args := range [][]string{nil, {"open"}, {"url"}, {"url", "1", "2"}, {"list", "1"}, {"frobnicate"}} {
		if _, errOut, code := r.run(args...); code != 2 || !strings.Contains(errOut, "usage: sc-port") {
			t.Errorf("%v: %d %q, want usage", args, code, errOut)
		}
	}
}

func TestSCPortURLNeedsADomainAndAShortLabel(t *testing.T) {
	r := newSCPortRoot(t, "testbox")
	if out, errOut, code := r.run("url", "8123"); code != 1 || out != "" || !strings.Contains(errOut, "has no domain") {
		t.Fatalf("url without a domain: %d %q %q", code, out, errOut)
	}
	long := newSCPortRoot(t, strings.Repeat("m", 59))
	long.domain("d.example\n")
	if _, errOut, code := long.run("url", "8123"); code != 1 || !strings.Contains(errOut, "longer than 63") {
		t.Fatalf("url with a 64-character label: %d %q", code, errOut)
	}
	if out, _, code := long.run("url", "812"); code != 0 || out != "https://812-"+strings.Repeat("m", 59)+".d.example\n" {
		t.Fatalf("url with a 63-character label: %d %q", code, out)
	}
}

func TestSCPortNamesTheFixWhenItCannotWrite(t *testing.T) {
	r := newSCPortRoot(t, "testbox")
	if err := os.Remove(filepath.Join(r.root, "etc/sandcastle/ports.d")); err != nil {
		t.Fatal(err)
	}
	if _, errOut, code := r.run("open", "8123"); code != 1 || !strings.Contains(errOut, "forwarder-setup") {
		t.Fatalf("open without ports.d: %d %q", code, errOut)
	}
	if out, _, code := r.run("list"); code != 0 || out != "" {
		t.Fatalf("list without ports.d: %d %q", code, out)
	}
	if os.Getuid() == 0 {
		t.Skip("root writes anything")
	}
	if err := os.Mkdir(filepath.Join(r.root, "etc/sandcastle/ports.d"), 0o555); err != nil {
		t.Fatal(err)
	}
	if _, errOut, code := r.run("open", "8123"); code != 1 || !strings.Contains(errOut, "cannot write") {
		t.Fatalf("open on a read-only ports.d: %d %q", code, errOut)
	}
}

// install-agentic.sh puts the payload's skill where Claude Code reads it,
// and only when claude is among the tools.
func TestInstallAgenticInstallsThePublishPortSkill(t *testing.T) {
	if _, err := exec.LookPath("sh"); err != nil {
		t.Skip("no sh")
	}
	dir := t.TempDir()
	home, bin, skill := dir+"/home", dir+"/bin", dir+"/skill"
	for _, d := range []string{home, bin, skill} {
		if err := os.MkdirAll(d, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.WriteFile(skill+"/SKILL.md", []byte(publishPortSkill), 0o644); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"mise", "herdr"} {
		if err := os.WriteFile(bin+"/"+name, []byte("#!/bin/sh\n"), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.WriteFile(bin+"/id", []byte("#!/bin/sh\necho 1000\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	run := func(tools string) {
		t.Helper()
		cmd := exec.Command("sh", "-c", installAgenticScript)
		cmd.Env = []string{"HOME=" + home, "PATH=" + bin + ":/usr/bin:/bin", "SC_HERDR_CONFIG=" + dir + "/none", "SC_PUBLISH_PORT_SKILL=" + skill, "SC_AGENTIC_TOOLS=" + tools}
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("install-agentic.sh: %v\n%s", err, out)
		}
	}
	installed := home + "/.claude/skills/publish-port/SKILL.md"
	run("codex")
	if _, err := os.Stat(installed); err == nil {
		t.Fatal("skill installed without claude")
	}
	run("claude")
	if got, err := os.ReadFile(installed); err != nil || string(got) != publishPortSkill {
		t.Fatalf("skill not installed for Claude Code: %v", err)
	}
	if !strings.Contains(installAgenticScript, SCPlatformPath+"/"+SCPayloadPublishPortSkillDir) {
		t.Fatal("install-agentic.sh does not read the payload's skill")
	}
}

// sc-port suggests sudo when it cannot write. Run so, it must not create or
// truncate the target of a symbolic link at ports.d/<port>.
func TestSCPortOpenRefusesASymlinkAtThePort(t *testing.T) {
	r := newSCPortRoot(t, "testbox")
	target := filepath.Join(r.root, "passwd")
	if err := os.WriteFile(target, []byte("keep\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(target, filepath.Join(r.root, "etc/sandcastle/ports.d/8123")); err != nil {
		t.Fatal(err)
	}
	_, errOut, code := r.run("open", "8123")
	if code == 0 || !strings.Contains(errOut, "symbolic link") {
		t.Fatalf("open over a link: %d %q", code, errOut)
	}
	if data, _ := os.ReadFile(target); string(data) != "keep\n" {
		t.Fatalf("the link's target was truncated: %q", data)
	}
}
