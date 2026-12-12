package tenant

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"testing"
)

// stripHost is the part of a Machine the strip scripts touch: a login user
// "dev" with a real ~/.ssh under a temporary root.
type stripHost struct {
	t     *testing.T
	root  string
	stubs string
	ssh   string
}

func newStripHost(t *testing.T) *stripHost {
	t.Helper()
	if runtime.GOOS != "linux" {
		t.Skip("the strip scripts need GNU stat and readlink")
	}
	realID, err := exec.LookPath("id")
	if err != nil {
		t.Skip(err)
	}
	h := &stripHost{t: t, root: t.TempDir(), stubs: t.TempDir()}
	h.ssh = filepath.Join(h.root, "home/dev/.ssh")
	if err := os.MkdirAll(h.ssh, 0o700); err != nil {
		t.Fatal(err)
	}
	writeStub(t, h.stubs, "id", `[ -z "${2:-}" ] || [ "$2" = dev ] && exec `+realID+` -u`)
	writeStub(t, h.stubs, "getent", `[ "$2" = dev ] && echo "dev:x:2000:2000::/home/dev:/bin/bash"`)
	return h
}

func (h *stripHost) write(name string, mode os.FileMode, lines ...string) {
	h.t.Helper()
	path := filepath.Join(h.ssh, name)
	if err := os.WriteFile(path, []byte(strings.Join(lines, "\n")+"\n"), mode); err != nil {
		h.t.Fatal(err)
	}
	if err := os.Chmod(path, mode); err != nil {
		h.t.Fatal(err)
	}
}

func (h *stripHost) read(name string) string {
	h.t.Helper()
	content, err := os.ReadFile(filepath.Join(h.ssh, name))
	if err != nil {
		h.t.Fatal(err)
	}
	return string(content)
}

func (h *stripHost) publish(lines ...string) {
	h.t.Helper()
	if err := os.MkdirAll(h.root+SCKeysPath, 0o755); err != nil {
		h.t.Fatal(err)
	}
	if err := os.WriteFile(h.root+SCKeysPath+"/dev", []byte(strings.Join(lines, "\n")+"\n"), 0o644); err != nil {
		h.t.Fatal(err)
	}
}

func (h *stripHost) strip(current []string, revoked ...string) KeyStrip {
	removed, _ := RemovedKeys(nil).Record(removedAt, RemovedKeyOriginMember("gone"), revoked...)
	return KeyStrip{loginUser: "dev", root: h.root, list: DeriveAuthorizedKeys(KeyFacts{TenantKeys: current}).StripList(removed)}
}

func (h *stripHost) run(strip KeyStrip, remove bool) (RevokedKeysReport, int, string) {
	h.t.Helper()
	command := strip.Command(remove)
	cmd := exec.Command(command[0], command[1:]...)
	cmd.Env = append(os.Environ(), "PATH="+h.stubs+":"+os.Getenv("PATH"), "SC_STUB="+h.stubs)
	cmd.Stdin = strings.NewReader(strip.Input())
	out, err := cmd.CombinedOutput()
	code := 0
	if err != nil {
		exit, ok := err.(*exec.ExitError)
		if !ok {
			h.t.Fatal(err)
		}
		code = exit.ExitCode()
	}
	report, _ := ParseRevokedKeysReport(string(out))
	return report, code, string(out)
}

func (h *stripHost) entries() string {
	entries, _ := os.ReadDir(h.ssh)
	var names []string
	for _, entry := range entries {
		names = append(names, entry.Name())
	}
	return strings.Join(names, " ")
}

func counts(report RevokedKeysReport) string {
	return fmt.Sprintf("present=%d removed=%d unmanaged=%d", report.Present, report.Removed, report.Unmanaged)
}

func TestKeyStripRemovesARevokedKeyWhereverItsLineStands(t *testing.T) {
	h := newStripHost(t)
	owner, alice, bob, hand := testKey("owner"), testKey("alice"), testKey("bob"), testKey("hand-added")
	aliceMaterial := SSHKeyMaterial(alice)
	h.write("authorized_keys", 0o640,
		"# baked by cloud-init",
		owner,
		alice,
		"",
		`command="echo `+SSHKeyMaterial(owner)+` \" x",no-pty `+aliceMaterial+` alice with options`,
		"no-agent-forwarding\t"+aliceMaterial,
		hand,
		"# sandcastle user ssh key begin",
		"  "+aliceMaterial+" alice@block",
		bob,
		"# sandcastle user ssh key end",
		"not a key line")
	h.write("authorized_keys2", 0o600, alice, bob)
	strip := h.strip([]string{owner, bob}, alice)

	report, code, out := h.run(strip, true)
	if code != 0 || counts(report) != "present=0 removed=5 unmanaged=1" {
		t.Fatalf("exit %d, %s:\n%s", code, counts(report), out)
	}
	want := strings.Join([]string{
		"# baked by cloud-init", owner, "", hand,
		"# sandcastle user ssh key begin", bob, "# sandcastle user ssh key end", "not a key line", "",
	}, "\n")
	if got := h.read("authorized_keys"); got != want {
		t.Fatalf("authorized_keys:\n%s\nwant:\n%s", got, want)
	}
	if got := h.read("authorized_keys2"); got != bob+"\n" {
		t.Fatalf("authorized_keys2:\n%s", got)
	}
	for name, mode := range map[string]os.FileMode{"authorized_keys": 0o640, "authorized_keys2": 0o600} {
		info, err := os.Stat(filepath.Join(h.ssh, name))
		if err != nil || info.Mode().Perm() != mode {
			t.Fatalf("%s has mode %v after the rewrite, want %v (%v)", name, info.Mode().Perm(), mode, err)
		}
	}
	if got := h.entries(); got != "authorized_keys authorized_keys2" {
		t.Fatalf("~/.ssh holds %q after the run", got)
	}
	// The report names keys by fingerprint and comment, never by their data.
	if strings.Contains(out, strings.Fields(alice)[1]) || strings.Contains(out, strings.Fields(hand)[1]) {
		t.Fatalf("the output prints a whole key:\n%s", out)
	}
	fingerprint := SSHKeyFingerprint(alice)
	for _, line := range []string{
		"- removed " + fingerprint + " (alice) from ~/.ssh/authorized_keys",
		"- removed " + fingerprint + " (alice with options) from ~/.ssh/authorized_keys",
		"- removed " + fingerprint + " (alice@block) from ~/.ssh/authorized_keys",
		"- removed " + fingerprint + " (alice) from ~/.ssh/authorized_keys2",
	} {
		if !strings.Contains(strings.Join(report.Lines, "\n"), line) {
			t.Fatalf("the report lacks %q:\n%s", line, out)
		}
	}

	// A second run finds nothing and does not rewrite the file.
	before, _ := os.Stat(filepath.Join(h.ssh, "authorized_keys"))
	report, code, out = h.run(strip, true)
	after, _ := os.Stat(filepath.Join(h.ssh, "authorized_keys"))
	if code != 0 || counts(report) != "present=0 removed=0 unmanaged=1" || !os.SameFile(before, after) {
		t.Fatalf("second run: exit %d, %s, same file %v:\n%s", code, counts(report), os.SameFile(before, after), out)
	}
}

func TestKeyStripCheckCountsAndChangesNothing(t *testing.T) {
	h := newStripHost(t)
	owner, alice, hand := testKey("owner"), testKey("alice"), testKey("hand-added")
	h.write("authorized_keys", 0o600, owner, alice, hand, `from="10.0.0.1" `+SSHKeyMaterial(testKey("old-revoke"))+` before tombstones`)
	h.write("authorized_keys2", 0o600, alice)
	before, _ := os.Stat(filepath.Join(h.ssh, "authorized_keys"))
	content := h.read("authorized_keys")

	report, code, out := h.run(h.strip([]string{owner}, alice), false)
	if code != 0 || counts(report) != "present=2 removed=0 unmanaged=2" {
		t.Fatalf("exit %d, %s:\n%s", code, counts(report), out)
	}
	after, _ := os.Stat(filepath.Join(h.ssh, "authorized_keys"))
	if h.read("authorized_keys") != content || !os.SameFile(before, after) || h.entries() != "authorized_keys authorized_keys2" {
		t.Fatalf("the check changed ~/.ssh: %q", h.entries())
	}
	lines := strings.Join(report.Lines, "\n")
	if !strings.Contains(lines, "! revoked "+SSHKeyFingerprint(alice)+" (alice) in ~/.ssh/authorized_keys2") {
		t.Fatalf("the report does not name the revoked key:\n%s", out)
	}
	if _, err := exec.LookPath("ssh-keygen"); err == nil {
		for _, key := range []string{hand, testKey("old-revoke")} {
			if !strings.Contains(lines, "? unmanaged "+SSHKeyFingerprint(key)) {
				t.Fatalf("the report does not name the unmanaged key %s by fingerprint:\n%s", key, out)
			}
		}
	}
	if strings.Contains(out, strings.Fields(hand)[1]) {
		t.Fatalf("the output prints a whole key:\n%s", out)
	}
}

func TestKeyStripNamesEveryUnmanagedKeyPastOneSSHKeygenCannotRead(t *testing.T) {
	if _, err := exec.LookPath("ssh-keygen"); err != nil {
		t.Skip(err)
	}
	h := newStripHost(t)
	hand := testKey("hand-added")
	h.write("authorized_keys", 0o600, "ssh-ed25519 AAAAnotakey broken", hand)
	report, code, out := h.run(h.strip(nil), false)
	want := "? unmanaged ssh-ed25519 (broken) in ~/.ssh/authorized_keys\n? unmanaged " + SSHKeyFingerprint(hand) + " hand-added (ED25519) in ~/.ssh/authorized_keys"
	if code != 0 || counts(report) != "present=0 removed=0 unmanaged=2" || strings.Join(report.Lines, "\n") != want {
		t.Fatalf("exit %d, %s:\n%s", code, counts(report), out)
	}
}

func TestKeyStripNamesAnUnmanagedKeyWithoutSSHKeygen(t *testing.T) {
	h := newStripHost(t)
	writeStub(t, h.stubs, "ssh-keygen", "exit 127")
	hand := testKey("hand-added")
	h.write("authorized_keys", 0o600, hand, SSHKeyMaterial(testKey("bare")))
	report, code, out := h.run(h.strip(nil), false)
	if code != 0 || counts(report) != "present=0 removed=0 unmanaged=2" {
		t.Fatalf("exit %d, %s:\n%s", code, counts(report), out)
	}
	if got := strings.Join(report.Lines, "\n"); got != "? unmanaged ssh-ed25519 (hand-added) in ~/.ssh/authorized_keys\n? unmanaged ssh-ed25519 () in ~/.ssh/authorized_keys" {
		t.Fatalf("lines:\n%s", got)
	}
}

// Whatever list reaches a Machine, a line whose key is on the keep side
// stays. A revoked key that the mounted key file still holds stays as well,
// and is counted as present: sshd accepts it from that file, so reporting the
// Machine clean would be wrong.
func TestKeyStripKeepsAKeyTheSetOrTheMountedFileAuthorizes(t *testing.T) {
	h := newStripHost(t)
	owner, alice, bob, carol := testKey("owner"), testKey("alice"), testKey("bob"), testKey("carol")
	h.write("authorized_keys", 0o600, owner, alice, bob, carol)
	h.publish("# origin member bob", SSHKeyMaterial(bob)+" bob@still-published", "# origin member carol", carol)
	both, _ := RemovedKeys(nil).Record(removedAt, RemovedKeyOriginTenant, owner, alice, bob)
	strip := KeyStrip{loginUser: "dev", root: h.root, list: KeyStripList{revoked: both, current: []string{SSHKeyMaterial(owner)}}}

	report, code, out := h.run(strip, true)
	if code != 0 || counts(report) != "present=1 removed=1 unmanaged=0" {
		t.Fatalf("exit %d, %s:\n%s", code, counts(report), out)
	}
	if got := h.read("authorized_keys"); got != owner+"\n"+bob+"\n"+carol+"\n" {
		t.Fatalf("authorized_keys:\n%s", got)
	}
	if !strings.Contains(out, SSHKeyFingerprint(bob)+" (bob) in ~/.ssh/authorized_keys is still in the published key file") {
		t.Fatalf("the report does not say why bob's key stayed:\n%s", out)
	}
}

// The script and the set must read the same key out of a line. A line that
// only one of them understands is a granted key the script strips, or a
// revoked key it misses.
func TestScriptAndSetAgreeOnTheKeyOfALine(t *testing.T) {
	key := testKey("alice")
	material := SSHKeyMaterial(key)
	other := SSHKeyMaterial(testKey("other"))
	for name, line := range map[string]string{
		"plain":                               key,
		"no comment":                          material,
		"leading blanks and a tab":            " \t" + strings.Replace(key, " ", "\t", 1),
		"carriage return":                     key + "\r",
		"options":                             `no-pty,from="10.0.0.0/8" ` + key,
		"quoted blanks":                       `command="echo forced login",no-pty ` + key,
		"escaped quote":                       `command="echo \"a b\" c" ` + key,
		"another key in an option":            `command="echo ` + other + `" ` + key,
		"AAAA in an option":                   `from="x AAAAC3NzaC1lZDI1NTE5" ` + key,
		"a backslash before an escaped quote": `command="a\\" ` + other + ` z" ` + key,
	} {
		if got := SSHKeyMaterial(line); got != material {
			t.Errorf("%s: the set reads %q out of %q", name, got, line)
			continue
		}
		granted := DeriveAuthorizedKeys(KeyFacts{TenantKeys: []string{line}})
		removed, _ := RemovedKeys(nil).Record(removedAt, RemovedKeyOriginTenant, key)
		if list := granted.StripList(removed); len(list.Revoked()) != 0 || !granted.Authorizes(key) {
			t.Errorf("%s: a set holding %q does not keep its key off the strip list", name, line)
		}

		h := newStripHost(t)
		h.write("authorized_keys", 0o600, line)
		if report, code, out := h.run(h.strip([]string{key}, key), true); code != 0 || counts(report) != "present=0 removed=0 unmanaged=0" {
			t.Errorf("%s: the script does not keep the granted line: exit %d, %s:\n%s", name, code, counts(report), out)
		}
		report, code, out := h.run(h.strip(nil, key), true)
		if code != 0 || counts(report) != "present=0 removed=1 unmanaged=0" || h.read("authorized_keys") != "" {
			t.Errorf("%s: the script does not remove the revoked line: exit %d, %s:\n%s", name, code, counts(report), out)
		}
	}
}

// A line sshd accepts although this parser finds no key in it, a signature
// name in place of the key type for example, still holds the revoked key.
func TestKeyStripFindsARevokedKeyByItsDataInALineItCannotParse(t *testing.T) {
	h := newStripHost(t)
	owner, alice := testKey("owner"), testKey("alice")
	data := strings.Fields(alice)[1]
	h.write("authorized_keys", 0o600, owner, "rsa-sha2-256 "+data+" planted", owner+" "+data)
	report, code, out := h.run(h.strip([]string{owner}, alice), true)
	if code != 0 || counts(report) != "present=0 removed=1 unmanaged=0" || h.read("authorized_keys") != owner+"\n"+owner+" "+data+"\n" {
		t.Fatalf("exit %d, %s, file %q:\n%s", code, counts(report), h.read("authorized_keys"), out)
	}
}

// A line whose key was read is judged by that key. The data of a revoked key
// in its comment or in an option does not make it revoked, and neither does a
// commented-out line.
func TestKeyStripLeavesALineThatOnlyMentionsARevokedKey(t *testing.T) {
	h := newStripHost(t)
	owner, alice, hand := testKey("owner"), testKey("alice"), testKey("hand")
	data := strings.Fields(alice)[1]
	lines := []string{owner, hand + " " + data, `environment="K=` + data + `" ` + hand, "# " + alice, "#" + alice}
	h.write("authorized_keys", 0o600, lines...)
	report, code, out := h.run(h.strip([]string{owner}, alice), true)
	if code != 0 || counts(report) != "present=0 removed=0 unmanaged=2" || h.read("authorized_keys") != strings.Join(lines, "\n")+"\n" {
		t.Fatalf("exit %d, %s, file %q:\n%s", code, counts(report), h.read("authorized_keys"), out)
	}
}

// sshd reads the files as the login user, as the strip does. A link that
// leads nowhere holds no key for either.
func TestKeyStripTakesADanglingSymlinkForNoFile(t *testing.T) {
	h := newStripHost(t)
	owner, alice := testKey("owner"), testKey("alice")
	h.write("authorized_keys", 0o600, owner, alice)
	if err := os.Symlink(filepath.Join(h.root, "nowhere"), filepath.Join(h.ssh, "authorized_keys2")); err != nil {
		t.Fatal(err)
	}
	report, code, out := h.run(h.strip([]string{owner}, alice), true)
	if code != 0 || counts(report) != "present=0 removed=1 unmanaged=0" {
		t.Fatalf("exit %d, %s:\n%s", code, counts(report), out)
	}
}

// Root must not do the file work: the login user owns ~/.ssh and could swap
// a file for a symlink while root follows it.
func TestKeyStripRunsAsTheLoginUser(t *testing.T) {
	h := newStripHost(t)
	owner, alice := testKey("owner"), testKey("alice")
	h.write("authorized_keys", 0o600, owner, alice)
	writeStub(t, h.stubs, "id", `[ -z "${2:-}" ] && { echo 0; exit; }; [ "$2" = dev ] && echo 4242`)
	writeStub(t, h.stubs, "runuser", `echo "$1 $2 $3" > "$SC_STUB/runuser.args"; shift 3; exec "$@"`)
	report, code, out := h.run(h.strip([]string{owner}, alice), true)
	if code != 0 || counts(report) != "present=0 removed=1 unmanaged=0" {
		t.Fatalf("exit %d, %s:\n%s", code, counts(report), out)
	}
	if args, _ := os.ReadFile(filepath.Join(h.stubs, "runuser.args")); string(args) != "-u dev --\n" {
		t.Fatalf("root did the work itself; runuser was called with %q", args)
	}
}

func TestKeyStripGivesTheNewFileTheOwnerOfTheOld(t *testing.T) {
	h := newStripHost(t)
	owner, alice := testKey("owner"), testKey("alice")
	h.write("authorized_keys", 0o600, owner, alice)
	realChown, err := exec.LookPath("chown")
	if err != nil {
		t.Skip(err)
	}
	writeStub(t, h.stubs, "chown", `echo "$1" > "$SC_STUB/chown.owner"; exec `+realChown+` "$@"`)
	if report, code, out := h.run(h.strip([]string{owner}, alice), true); code != 0 || report.Removed != 1 {
		t.Fatalf("exit %d, %s:\n%s", code, counts(report), out)
	}
	got, _ := os.ReadFile(filepath.Join(h.stubs, "chown.owner"))
	if want := fmt.Sprintf("%d:%d\n", os.Getuid(), os.Getgid()); string(got) != want {
		t.Fatalf("the new file was given to %q, want %q", got, want)
	}
}

// A file the script could not read is not a clean file.
func TestKeyStripFailsWhenAFileCannotBeRead(t *testing.T) {
	h := newStripHost(t)
	h.write("authorized_keys", 0o600, testKey("alice"))
	writeStub(t, h.stubs, "awk", "exit 2")
	if _, code, out := h.run(h.strip(nil, testKey("alice")), false); code == 0 || !strings.Contains(out, "could not be read") {
		t.Fatalf("exit %d:\n%s", code, out)
	}
}

func TestKeyStripWithAnEmptyListChangesNothing(t *testing.T) {
	h := newStripHost(t)
	h.write("authorized_keys", 0o600, testKey("owner"), testKey("hand-added"))
	before, _ := os.Stat(filepath.Join(h.ssh, "authorized_keys"))
	report, code, out := h.run(h.strip([]string{testKey("owner")}), true)
	after, _ := os.Stat(filepath.Join(h.ssh, "authorized_keys"))
	if code != 0 || counts(report) != "present=0 removed=0 unmanaged=1" || !os.SameFile(before, after) {
		t.Fatalf("exit %d, %s:\n%s", code, counts(report), out)
	}
}

func TestKeyStripLeavesTheOldFileWhenTheRewriteFails(t *testing.T) {
	h := newStripHost(t)
	owner, alice := testKey("owner"), testKey("alice")
	h.write("authorized_keys", 0o600, owner, alice)
	// A run killed between writing the temporary file and the rename.
	stale := filepath.Join(h.ssh, keyStripTempPrefix+"abc123")
	if err := os.WriteFile(stale, []byte("half"), 0o600); err != nil {
		t.Fatal(err)
	}
	strip := h.strip([]string{owner}, alice)
	writeStub(t, h.stubs, "mv", "exit 1")
	report, code, out := h.run(strip, true)
	if code == 0 || counts(report) != "present=1 removed=0 unmanaged=0" {
		t.Fatalf("exit %d, %s:\n%s", code, counts(report), out)
	}
	if got := h.read("authorized_keys"); got != owner+"\n"+alice+"\n" {
		t.Fatalf("a failed rewrite changed the file:\n%s", got)
	}
	if got := h.entries(); got != "authorized_keys" {
		t.Fatalf("~/.ssh holds %q after the failed run", got)
	}
	os.Remove(filepath.Join(h.stubs, "mv"))
	report, code, out = h.run(strip, true)
	if code != 0 || counts(report) != "present=0 removed=1 unmanaged=0" || h.read("authorized_keys") != owner+"\n" {
		t.Fatalf("the next run: exit %d, %s:\n%s", code, counts(report), out)
	}
}

func TestConcurrentKeyStripsLeaveOneWholeFile(t *testing.T) {
	h := newStripHost(t)
	owner, alice := testKey("owner"), testKey("alice")
	lines := []string{owner}
	for i := 0; i < 200; i++ {
		lines = append(lines, alice, testKey(fmt.Sprint("hand-", i)))
	}
	h.write("authorized_keys", 0o600, lines...)
	strip := h.strip([]string{owner}, alice)
	var wg sync.WaitGroup
	removed := make([]int, 8)
	for i := range removed {
		wg.Add(1)
		go func() {
			defer wg.Done()
			report, code, out := h.run(strip, true)
			if code != 0 {
				t.Errorf("exit %d:\n%s", code, out)
			}
			removed[i] = report.Removed
		}()
	}
	wg.Wait()
	total := 0
	for _, n := range removed {
		total += n
	}
	got := h.read("authorized_keys")
	if total != 200 || strings.Contains(got, SSHKeyMaterial(alice)) || strings.Count(got, "\n") != 201 {
		t.Fatalf("%d removed in total, %d lines left", total, strings.Count(got, "\n"))
	}
	if got := h.entries(); got != "authorized_keys" {
		t.Fatalf("~/.ssh holds %q", got)
	}
}

func TestKeyStripRewritesTheFileASymlinkPointsAt(t *testing.T) {
	h := newStripHost(t)
	owner, alice := testKey("owner"), testKey("alice")
	real := filepath.Join(h.root, "home/dev/keys")
	if err := os.WriteFile(real, []byte(owner+"\n"+alice+"\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(real, filepath.Join(h.ssh, "authorized_keys")); err != nil {
		t.Fatal(err)
	}
	report, code, out := h.run(h.strip([]string{owner}, alice), true)
	content, _ := os.ReadFile(real)
	info, _ := os.Lstat(filepath.Join(h.ssh, "authorized_keys"))
	if code != 0 || report.Removed != 1 || string(content) != owner+"\n" || info.Mode()&os.ModeSymlink == 0 {
		t.Fatalf("exit %d, %s, target %q, link mode %v:\n%s", code, counts(report), content, info.Mode(), out)
	}
}

func TestKeyStripReportsNothingItCouldNotLookAt(t *testing.T) {
	h := newStripHost(t)
	strip := h.strip(nil, testKey("alice"))
	os.RemoveAll(h.ssh)
	if report, code, out := h.run(strip, true); code != 0 || counts(report) != "present=0 removed=0 unmanaged=0" {
		t.Fatalf("no ~/.ssh: exit %d, %s:\n%s", code, counts(report), out)
	}
	strip.loginUser = "nobody-here"
	_, code, out := h.run(strip, true)
	if _, err := ParseRevokedKeysReport(out); err == nil || code == 0 {
		t.Fatalf("a missing login user gave a report (exit %d):\n%s", code, out)
	}
}

// The list is read from stdin: a full tombstone list and a large set of
// RSA-4096 keys are together longer than the 128 kB the kernel allows for one
// argument.
func TestKeyStripTakesAListLongerThanOneArgument(t *testing.T) {
	h := newStripHost(t)
	var revoked []string
	for i := 0; i < MaxRemovedKeys; i++ {
		revoked = append(revoked, fmt.Sprintf("ssh-rsa AAAA%0720d", i))
	}
	current := []string{testKey("owner")}
	for i := 0; i < 60; i++ {
		current = append(current, fmt.Sprintf("ssh-rsa AAAB%0720d", i))
	}
	h.write("authorized_keys", 0o600, testKey("owner"), revoked[0]+" first", revoked[MaxRemovedKeys-1]+" last")
	strip := h.strip(current, revoked...)
	if len(strip.Input()) < 128*1024 {
		t.Fatalf("the list is only %d bytes", len(strip.Input()))
	}
	report, code, out := h.run(strip, true)
	if code != 0 || counts(report) != "present=0 removed=2 unmanaged=0" || h.read("authorized_keys") != testKey("owner")+"\n" {
		t.Fatalf("exit %d, %s:\n%s", code, counts(report), out)
	}
}

func TestNewKeyStripRefusesANameAShellScriptCannotCarry(t *testing.T) {
	for _, name := range []string{"", "a b", "dev'; rm -rf /; '", "Dev"} {
		if _, err := NewKeyStrip(name, KeyStripList{}); err == nil {
			t.Fatalf("login user %q was accepted", name)
		}
	}
	strip, err := NewKeyStrip("dev", DeriveAuthorizedKeys(KeyFacts{}).StripList(RemovedKeys{{Key: SSHKeyMaterial(testKey("alice"))}}))
	if err != nil || strip.Revoked() != 1 {
		t.Fatalf("got %d revoked, %v", strip.Revoked(), err)
	}
}

func TestParseRevokedKeysReportReadsTheLastReportLine(t *testing.T) {
	report, err := ParseRevokedKeysReport("  - removed SHA256:x (alice) from ~/.ssh/authorized_keys\nnoise\n  ? unmanaged SHA256:y bob (ED25519) in ~/.ssh/authorized_keys\nrevoked-keys: present=1 removed=2 unmanaged=3\n")
	if err != nil || counts(report) != "present=1 removed=2 unmanaged=3" || len(report.Lines) != 2 {
		t.Fatalf("got %+v, %v", report, err)
	}
	for _, output := range []string{"", "revoked-keys: present=1\n", "revoked-keys: present=x removed=0 unmanaged=0\n", "login user dev does not exist on this Machine\n"} {
		if report, err := ParseRevokedKeysReport(output); err == nil {
			t.Fatalf("%q parsed as %+v", output, report)
		}
	}
}

func TestAMachineWithARevokedKeyLeftIsNotSettled(t *testing.T) {
	for _, tc := range []struct {
		status  MachineKeyStatus
		settled bool
		text    string
	}{
		{MachineKeyStatus{State: MachineKeysEffective}, true, "p/m (container): effective"},
		{MachineKeyStatus{State: MachineKeysStopped}, true, "p/m (container): stopped"},
		{MachineKeyStatus{State: MachineKeysEffective, RevokedKeys: &RevokedKeysReport{Removed: 2, Unmanaged: 1, Lines: []string{"- removed SHA256:x (a) from ~/.ssh/authorized_keys"}}}, true,
			"p/m (container): effective; revoked keys: 2 removed, none present, 1 unmanaged line(s)\n    - removed SHA256:x (a) from ~/.ssh/authorized_keys"},
		{MachineKeyStatus{State: MachineKeysEffective, RevokedKeys: &RevokedKeysReport{Present: 1}}, false, "p/m (container): effective; revoked keys: 0 removed, 1 STILL PRESENT"},
		{MachineKeyStatus{State: MachineKeysEffective, RevokedKeysError: "agent not running"}, false, "p/m (container): effective; REVOKED KEYS NOT CHECKED: agent not running"},
		{MachineKeyStatus{State: MachineKeysNotInstalled, RevokedKeys: &RevokedKeysReport{}}, false, "p/m (container): NOT-INSTALLED; revoked keys: 0 removed, none present"},
	} {
		tc.status.IncusProject, tc.status.Machine, tc.status.Type = "p", "m", "container"
		if tc.status.Settled() != tc.settled || tc.status.Text() != tc.text {
			t.Fatalf("Settled() = %v, Text() = %q; want %v, %q", tc.status.Settled(), tc.status.Text(), tc.settled, tc.text)
		}
	}
}

func TestCloudInitLeavesOutAnEmptyKeyList(t *testing.T) {
	for name, doc := range map[string]string{
		"profile":   V2ProfileUserData("dev", "", "zp", "acme.test", "zp.example.com", "http://10.0.0.2:9443"),
		"dev image": V2DevUserData("dev", " \n", "web.zp.example.com", true),
	} {
		if strings.Contains(doc, "ssh_authorized_keys") {
			t.Fatalf("%s: an empty key set still renders the list:\n%s", name, doc)
		}
		if !strings.Contains(doc, "    sudo: ALL=(ALL) NOPASSWD:ALL\npackages:\n") {
			t.Fatalf("%s: the document lost its shape around the user:\n%s", name, doc)
		}
	}
	doc := V2ProfileUserData("dev", "ssh-ed25519 AAAA a\nssh-ed25519 BBBB b", "zp", "acme.test", "", "http://10.0.0.2:9443")
	if !strings.Contains(doc, "    sudo: ALL=(ALL) NOPASSWD:ALL\n    ssh_authorized_keys:\n      - ssh-ed25519 AAAA a\n      - ssh-ed25519 BBBB b\npackages:\n") {
		t.Fatalf("a key set renders as:\n%s", doc)
	}
}
