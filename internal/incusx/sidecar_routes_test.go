package incusx

import (
	"context"
	"errors"
	"io"
	"maps"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"testing"
	"time"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/sidecarroute"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// fakeSidecar is a tenant sidecar as the push sees it: a file tree, the
// proxy unit and the proxy itself, which serves the table it finds once it
// runs. It understands the commands the push sends, nothing else.
type fakeSidecar struct {
	files map[string]string
	modes map[string]int
	// events lists every write and exec in order.
	events []string

	binaryHasRoute bool
	unitEnabled    bool
	unitActive     bool
	nftLoaded      bool
	legacy         []string
	restarts       int
	// proxyStuck keeps the served version where it is, as a proxy that
	// crashes on start would.
	proxyStuck bool
	// applyErr fails the apply step.
	applyErr error
	// stampErr fails every write of the instance config.
	stampErr error
	served   string
	config   map[string]string
}

// newFakeSidecar is a sidecar that runs the binary of the pushing Auth App
// (newPushHarness) and has no proxy yet.
func newFakeSidecar() *fakeSidecar {
	return &fakeSidecar{files: map[string]string{}, modes: map[string]int{}, binaryHasRoute: true, config: map[string]string{meta.KeyBinaryVersion: "v9.9.9"}}
}

func (f *fakeSidecar) GetInstance(string) (*api.Instance, string, error) {
	return &api.Instance{InstancePut: api.InstancePut{Config: maps.Clone(f.config)}}, "etag", nil
}

func (f *fakeSidecar) UpdateInstance(_ string, put api.InstancePut, _ string) (incus.Operation, error) {
	if f.stampErr != nil {
		return nil, f.stampErr
	}
	f.config = put.Config
	return fakeOperation{}, nil
}

func (f *fakeSidecar) CreateInstanceFile(_ string, path string, args incus.InstanceFileArgs) error {
	content, err := io.ReadAll(args.Content)
	if err != nil {
		return err
	}
	f.files[path] = string(content)
	f.modes[path] = args.Mode
	f.events = append(f.events, "write "+path)
	return nil
}

var (
	fakeMvRe = regexp.MustCompile(`^mv -f '([^']+)' '([^']+)'$`)
	fakeRmRe = regexp.MustCompile(`'([^']+)'`)
)

func (f *fakeSidecar) ExecInstance(_ string, post api.InstanceExecPost, args *incus.InstanceExecArgs) (incus.Operation, error) {
	script := post.Command[len(post.Command)-1]
	stdout := ""
	switch {
	case strings.Contains(script, "sha256sum"):
		f.events = append(f.events, "exec status")
		stdout = f.status()
	case strings.HasPrefix(script, "cat "+sidecarroute.ServedVersionPath):
		f.events = append(f.events, "exec served")
		stdout = f.served + "\n"
	default:
		f.events = append(f.events, "exec "+script)
		if f.applyErr != nil && strings.HasPrefix(script, "set -eu") {
			return nil, f.applyErr
		}
		f.run(script)
	}
	if args != nil {
		if args.Stdout != nil {
			_, _ = io.WriteString(args.Stdout, stdout)
		}
		if args.DataDone != nil {
			close(args.DataDone)
		}
	}
	return fakeOperation{}, nil
}

func (f *fakeSidecar) run(script string) {
	for _, line := range strings.Split(script, "\n") {
		switch {
		case fakeMvRe.MatchString(line):
			m := fakeMvRe.FindStringSubmatch(line)
			f.files[m[2]], f.modes[m[2]] = f.files[m[1]], f.modes[m[1]]
			delete(f.files, m[1])
			delete(f.modes, m[1])
			if m[2] == sidecarroute.ProxyBinaryPath {
				f.binaryHasRoute = true
			}
		case line == "rm -f '"+sidecarroute.ServedVersionPath+"'":
			f.served = ""
		case strings.HasPrefix(line, "rm -rf "):
			for _, m := range fakeRmRe.FindAllStringSubmatch(line, -1) {
				for path := range f.files {
					if strings.HasPrefix(path, m[1]+"/") {
						delete(f.files, path)
					}
				}
			}
		case line == "systemctl enable "+sidecarroute.ServiceName:
			f.unitEnabled = true
		case line == "systemctl restart "+sidecarroute.ServiceName:
			f.unitActive = true
			f.restarts++
		case line == "systemctl enable --now "+sidecarroute.ServiceName:
			f.unitEnabled, f.unitActive = true, true
		case line == "nft -f "+sidecarroute.NftRulesetPath:
			f.nftLoaded = true
		}
	}
	if !f.unitActive || f.proxyStuck {
		return
	}
	if table, err := sidecarroute.Parse([]byte(f.files[sidecarroute.TablePath])); err == nil {
		f.served = table.Version
	}
}

func (f *fakeSidecar) status() string {
	var lines []string
	for path, content := range f.files {
		if strings.HasSuffix(path, ".new") {
			continue
		}
		lines = append(lines, "file "+sha256Hex(content)+" "+path)
		if rest, ok := strings.CutPrefix(path, sidecarroute.CertDir+"/"); ok {
			lines = append(lines, "certdir "+strings.SplitN(rest, "/", 2)[0])
		}
	}
	for flag, set := range map[string]bool{"binary": f.binaryHasRoute, "unit-enabled": f.unitEnabled, "unit-active": f.unitActive, "nft-loaded": f.nftLoaded} {
		if set {
			lines = append(lines, flag)
		}
	}
	if f.served != "" {
		lines = append(lines, "served "+f.served)
	}
	for _, hostname := range f.legacy {
		lines = append(lines, "legacy "+hostname)
	}
	return strings.Join(lines, "\n") + "\n"
}

// applyOrder fails unless the apply script holds the steps in this order.
func applyOrder(t *testing.T, f *fakeSidecar, steps ...string) {
	t.Helper()
	var apply string
	for _, event := range f.events {
		if strings.HasPrefix(event, "exec set -eu") {
			apply = event
		}
	}
	last := -1
	for _, step := range steps {
		idx := strings.Index(apply, step)
		if idx <= last {
			t.Fatalf("step %q is missing or out of order in:\n%s", step, apply)
		}
		last = idx
	}
}

var testSidecar = authapp.TenantSidecar{Tenant: "acme", InfraProject: "sc2-acme", IPv4: "10.249.7.3"}

func testRoutes(t *testing.T, certificates ...authapp.SidecarCertificate) authapp.SidecarRoutes {
	t.Helper()
	table := sidecarroute.Table{Routes: []sidecarroute.Route{{Name: "web.baum.hase.de", Machine: "web", Address: "10.249.7.9", Port: 3000, Derived: true}}}
	if err := table.Seal(); err != nil {
		t.Fatal(err)
	}
	return authapp.SidecarRoutes{Table: table, Certificates: certificates}
}

type pushHarness struct {
	sidecar *fakeSidecar
	pusher  sidecarRoutePusher
	waits   int
	pushed  int
}

func newPushHarness() *pushHarness {
	h := &pushHarness{sidecar: newFakeSidecar()}
	h.pusher = sidecarRoutePusher{
		host:     h.sidecar,
		instance: "sidecar",
		binary:   func() ([]byte, error) { h.pushed++; return []byte("BINARY"), nil },
		version:  "v9.9.9",
		wait:     func(time.Duration) { h.waits++ },
		now:      time.Now,

		key:         "sc2-acme",
		nftInstalls: &nftInstallBackoff{until: map[string]time.Time{}},
		unstamped:   &unstampedBinaries{version: map[string]string{}},
	}
	return h
}

func (h *pushHarness) push(routes authapp.SidecarRoutes) error {
	return h.pusher.push(context.Background(), testSidecar, routes)
}

var (
	projectCert = authapp.SidecarCertificate{Name: "baum.hase.de", CertPEM: "PROJECT CERT\n", KeyPEM: "PROJECT KEY\n"}
	shopCert    = authapp.SidecarCertificate{Name: "shop.hase.de", CertPEM: "SHOP CERT\n", KeyPEM: "SHOP KEY\n"}
)

// A first install leaves the proxy's files in place with the contract's
// content, moves certificates in before the table, enables the unit, and
// loads the URL port redirect last.
func TestPushSidecarRoutes_FirstInstall(t *testing.T) {
	h := newPushHarness()
	routes := testRoutes(t, projectCert, shopCert)
	if err := h.push(routes); err != nil {
		t.Fatal(err)
	}
	s := h.sidecar
	wantTable, _ := routes.Table.Marshal()
	for path, want := range map[string]string{
		sidecarRouteUnitPath:                            sidecarroute.ServiceUnit("10.249.7.3"),
		sidecarroute.ServiceDropInPath:                  sidecarroute.ServiceDropIn(),
		sidecarroute.NftRulesetPath:                     sidecarroute.NftRuleset("10.249.7.3"),
		sidecarroute.TablePath:                          string(wantTable),
		sidecarroute.CertDir + "/baum.hase.de/cert.pem": "PROJECT CERT\n",
		sidecarroute.CertDir + "/baum.hase.de/key.pem":  "PROJECT KEY\n",
		sidecarroute.CertDir + "/shop.hase.de/cert.pem": "SHOP CERT\n",
		sidecarroute.CertDir + "/shop.hase.de/key.pem":  "SHOP KEY\n",
	} {
		if s.files[path] != want {
			t.Fatalf("%s = %q, want %q", path, s.files[path], want)
		}
	}
	if mode := s.modes[sidecarroute.CertDir+"/baum.hase.de/key.pem"]; mode != 0o600 {
		t.Fatalf("key mode = %o", mode)
	}
	for path := range s.files {
		if strings.HasSuffix(path, ".new") {
			t.Fatalf("%s was left behind", path)
		}
	}
	applyOrder(t, s,
		"mv -f '"+sidecarroute.CertDir+"/shop.hase.de/key.pem.new'",
		"mv -f '"+sidecarroute.TablePath+".new' '"+sidecarroute.TablePath+"'",
		"systemctl daemon-reload",
		"systemctl enable "+sidecarroute.ServiceName,
		"systemctl restart "+sidecarroute.ServiceName,
		"apt-get install -y -qq nftables",
		"nft -f "+sidecarroute.NftRulesetPath,
	)
	if !s.unitEnabled || !s.unitActive || !s.nftLoaded {
		t.Fatalf("enabled %v active %v nft %v", s.unitEnabled, s.unitActive, s.nftLoaded)
	}
	if h.pushed != 0 {
		t.Fatal("pushed a binary over one that has the route command")
	}
}

// A sidecar installed before the drop-in existed gets it, and the proxy is
// restarted under it.
func TestPushSidecarRoutes_AnInstalledProxyGetsTheDropIn(t *testing.T) {
	h := newPushHarness()
	routes := testRoutes(t, projectCert, shopCert)
	if err := h.push(routes); err != nil {
		t.Fatal(err)
	}
	delete(h.sidecar.files, sidecarroute.ServiceDropInPath)
	h.sidecar.events = nil
	restarts := h.sidecar.restarts
	if err := h.push(routes); err != nil {
		t.Fatal(err)
	}
	if got, want := h.sidecar.files[sidecarroute.ServiceDropInPath], "[Service]\nNoNewPrivileges=yes\n"; !strings.HasSuffix(got, want) {
		t.Fatalf("drop-in = %q, want it to end in %q", got, want)
	}
	applyOrder(t, h.sidecar,
		"mv -f '"+sidecarroute.ServiceDropInPath+".new' '"+sidecarroute.ServiceDropInPath+"'",
		"systemctl daemon-reload",
		"systemctl restart "+sidecarroute.ServiceName,
	)
	if h.sidecar.restarts != restarts+1 {
		t.Fatalf("restarts = %d, want %d", h.sidecar.restarts, restarts+1)
	}
}

// A settled sidecar costs the one status exec and no write.
func TestPushSidecarRoutes_SecondPassWritesNothing(t *testing.T) {
	h := newPushHarness()
	routes := testRoutes(t, projectCert, shopCert)
	if err := h.push(routes); err != nil {
		t.Fatal(err)
	}
	h.sidecar.events = nil
	restarts := h.sidecar.restarts
	if err := h.push(routes); err != nil {
		t.Fatal(err)
	}
	if got := strings.Join(h.sidecar.events, "; "); got != "exec status" {
		t.Fatalf("second pass did: %s", got)
	}
	if h.sidecar.restarts != restarts {
		t.Fatal("second pass restarted the proxy")
	}
}

// A changed certificate is the only file rewritten, a certificate no longer
// needed loses its directory, and neither restarts the proxy.
func TestPushSidecarRoutes_CertificateChangeAndRemoval(t *testing.T) {
	h := newPushHarness()
	if err := h.push(testRoutes(t, projectCert, shopCert)); err != nil {
		t.Fatal(err)
	}
	h.sidecar.events = nil
	restarts := h.sidecar.restarts
	renewed := projectCert
	renewed.CertPEM, renewed.KeyPEM = "RENEWED CERT\n", "RENEWED KEY\n"
	if err := h.push(testRoutes(t, renewed)); err != nil {
		t.Fatal(err)
	}
	var writes []string
	for _, event := range h.sidecar.events {
		if path, ok := strings.CutPrefix(event, "write "); ok {
			writes = append(writes, path)
		}
	}
	want := sidecarroute.CertDir + "/baum.hase.de/cert.pem.new," + sidecarroute.CertDir + "/baum.hase.de/key.pem.new"
	if got := strings.Join(writes, ","); got != want {
		t.Fatalf("writes = %s, want %s", got, want)
	}
	if h.sidecar.files[sidecarroute.CertDir+"/baum.hase.de/key.pem"] != "RENEWED KEY\n" {
		t.Fatal("the renewed key is not in place")
	}
	for path := range h.sidecar.files {
		if strings.Contains(path, "shop.hase.de") {
			t.Fatalf("%s survived its certificate", path)
		}
	}
	if h.sidecar.restarts != restarts {
		t.Fatal("a certificate change restarted the proxy")
	}
}

// A retained certificate keeps its directory, with the files the sidecar
// holds, while a certificate the push neither carries nor retains loses it.
func TestPushSidecarRoutes_RetainedCertificateKeepsItsDirectory(t *testing.T) {
	h := newPushHarness()
	wildcard := authapp.SidecarCertificate{Name: "*.wild.hase.de", CertPEM: "WILD CERT\n", KeyPEM: "WILD KEY\n"}
	if err := h.push(testRoutes(t, projectCert, shopCert, wildcard)); err != nil {
		t.Fatal(err)
	}
	h.sidecar.events = nil
	routes := testRoutes(t, projectCert)
	routes.Retain = []string{"*.wild.hase.de"}
	if err := h.push(routes); err != nil {
		t.Fatal(err)
	}
	if got := h.sidecar.files[sidecarroute.CertDir+"/_.wild.hase.de/key.pem"]; got != "WILD KEY\n" {
		t.Fatalf("the retained key = %q, want it untouched", got)
	}
	for path := range h.sidecar.files {
		if strings.Contains(path, "shop.hase.de") {
			t.Fatalf("%s survived its certificate", path)
		}
	}
	for _, event := range h.sidecar.events {
		if strings.HasPrefix(event, "write ") {
			t.Fatalf("retaining a certificate wrote %s", event)
		}
	}

	// Once the name is no longer retained, its directory goes.
	if err := h.push(testRoutes(t, projectCert)); err != nil {
		t.Fatal(err)
	}
	for path := range h.sidecar.files {
		if strings.Contains(path, "wild.hase.de") {
			t.Fatalf("%s survived the end of its retention", path)
		}
	}
}

// A proxy that does not come to serve the pushed table is an error; the
// next pass reports it again without rewriting anything, and starts a unit
// that is not running.
func TestPushSidecarRoutes_ServedVersionMismatchIsRetried(t *testing.T) {
	h := newPushHarness()
	h.sidecar.proxyStuck = true
	routes := testRoutes(t, projectCert)
	err := h.push(routes)
	if err == nil || !strings.Contains(err.Error(), `reports no served Route Table version, want "`+routes.Table.Version+`"`) {
		t.Fatalf("first push: %v", err)
	}
	if h.waits != sidecarRouteServedAttempts-1 {
		t.Fatalf("waited %d times, want %d", h.waits, sidecarRouteServedAttempts-1)
	}
	h.sidecar.events, h.waits = nil, 0
	if err := h.push(routes); err == nil {
		t.Fatal("a proxy still serving nothing passed")
	}
	if got := strings.Join(h.sidecar.events, "; "); got != "exec status" || h.waits != 0 {
		t.Fatalf("retry with nothing to write did: %s (waits %d)", got, h.waits)
	}
	// The unit died: the next pass starts it and the proxy catches up.
	h.sidecar.unitActive, h.sidecar.proxyStuck = false, false
	h.sidecar.events = nil
	if err := h.push(routes); err != nil {
		t.Fatalf("push after the proxy recovered: %v", err)
	}
	if got := strings.Join(h.sidecar.events, "; "); !strings.Contains(got, "systemctl enable --now "+sidecarroute.ServiceName) || strings.Contains(got, "write ") {
		t.Fatalf("recovery did: %s", got)
	}
}

// A served version left by an earlier run proves nothing about a proxy the
// push is about to start: the apply step removes it first, so only the
// started proxy can report the version.
func TestPushSidecarRoutes_StaleServedVersionDoesNotVerifyAStartedProxy(t *testing.T) {
	h := newPushHarness()
	routes := testRoutes(t, projectCert)
	if err := h.push(routes); err != nil {
		t.Fatal(err)
	}
	// The unit crash-loops; the file of its last good run still matches.
	h.sidecar.unitActive, h.sidecar.proxyStuck = false, true
	err := h.push(routes)
	if err == nil || !strings.Contains(err.Error(), "reports no served Route Table version") {
		t.Fatalf("push onto a crash-looping proxy: %v", err)
	}
	applyOrder(t, h.sidecar, "rm -f '"+sidecarroute.ServedVersionPath+"'", "systemctl enable --now "+sidecarroute.ServiceName)
}

// A certificate that changes under an unchanged Route Table is verified by
// a served version the proxy wrote after the change.
func TestPushSidecarRoutes_CertificateChangeRemovesTheServedVersion(t *testing.T) {
	h := newPushHarness()
	routes := testRoutes(t, projectCert)
	if err := h.push(routes); err != nil {
		t.Fatal(err)
	}
	renewed := projectCert
	renewed.CertPEM = "RENEWED CERT\n"
	// The proxy cannot load the renewed pair, so it reports no version.
	h.sidecar.proxyStuck = true
	if err := h.push(testRoutes(t, renewed)); err == nil {
		t.Fatal("a certificate the proxy did not load was verified by the earlier served version")
	}
	applyOrder(t, h.sidecar, "mv -f '"+sidecarroute.CertDir+"/baum.hase.de/cert.pem.new'", "rm -f '"+sidecarroute.ServedVersionPath+"'")
}

// The legacy tailnet publication Caddy holds :443 on the sidecar: the
// first install is refused before anything is written.
func TestPushSidecarRoutes_RefusesLegacyTailnetPublication(t *testing.T) {
	h := newPushHarness()
	h.sidecar.legacy = []string{"app.hase.de"}
	err := h.push(testRoutes(t, projectCert))
	var legacy *authapp.LegacyTailnetPublicationError
	if !errors.As(err, &legacy) || legacy.Tenant != "acme" || strings.Join(legacy.Hostnames, ",") != "app.hase.de" {
		t.Fatalf("push error = %v", err)
	}
	if got := strings.Join(h.sidecar.events, "; "); got != "exec status" {
		t.Fatalf("a refused install did: %s", got)
	}
	// An installed proxy is not torn down by a publication that appears later.
	h.sidecar.legacy = nil
	if err := h.push(testRoutes(t, projectCert)); err != nil {
		t.Fatal(err)
	}
	h.sidecar.legacy = []string{"app.hase.de"}
	if err := h.push(testRoutes(t, projectCert)); err != nil {
		t.Fatalf("push to an installed proxy: %v", err)
	}
}

// A sidecar whose binary predates `sidecar route` gets the Auth App's own
// binary, a version stamp and a restart.
func TestPushSidecarRoutes_ReplacesBinaryWithoutRouteCommand(t *testing.T) {
	h := newPushHarness()
	routes := testRoutes(t, projectCert)
	if err := h.push(routes); err != nil {
		t.Fatal(err)
	}
	h.sidecar.binaryHasRoute = false
	restarts := h.sidecar.restarts
	if err := h.push(routes); err != nil {
		t.Fatal(err)
	}
	if h.sidecar.files[sidecarroute.ProxyBinaryPath] != "BINARY" || h.sidecar.modes[sidecarroute.ProxyBinaryPath] != 0o755 {
		t.Fatalf("binary = %q mode %o", h.sidecar.files[sidecarroute.ProxyBinaryPath], h.sidecar.modes[sidecarroute.ProxyBinaryPath])
	}
	if h.sidecar.config[meta.KeyBinaryVersion] != "v9.9.9" {
		t.Fatalf("version stamp = %q", h.sidecar.config[meta.KeyBinaryVersion])
	}
	if h.sidecar.restarts != restarts+1 {
		t.Fatalf("restarts = %d, want %d", h.sidecar.restarts, restarts+1)
	}
}

// The status script and its parser agree: run the script with sh over a
// directory laid out like a sidecar, with systemctl and nft stubbed.
func TestSidecarRouteStatusScriptAgainstFiles(t *testing.T) {
	if _, err := exec.LookPath("sha256sum"); err != nil {
		t.Skip("sha256sum not available")
	}
	root := t.TempDir()
	write := func(path, content string, mode os.FileMode) {
		t.Helper()
		full := root + path
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(content), mode); err != nil {
			t.Fatal(err)
		}
	}
	run := func(path string) sidecarRouteStatus {
		t.Helper()
		cmd := exec.Command("sh", "-c", sidecarRouteStatusScript(root))
		cmd.Env = []string{"PATH=" + path}
		out, err := cmd.Output()
		if err != nil {
			t.Fatalf("status script: %v\n%s", err, out)
		}
		return parseSidecarRouteStatus(string(out))
	}
	bin := t.TempDir()
	for name, body := range map[string]string{"systemctl": "exit 1", "nft": "exit 1"} {
		if err := os.WriteFile(filepath.Join(bin, name), []byte("#!/bin/sh\n"+body+"\n"), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	path := bin + ":" + os.Getenv("PATH")

	empty := run(path)
	if len(empty.files) != 0 || len(empty.certDirs) != 0 || empty.binary || empty.unitEnabled || empty.unitActive || empty.nftLoaded || empty.served != "" || len(empty.legacy) != 0 {
		t.Fatalf("status of an empty sidecar = %+v", empty)
	}

	write(sidecarRouteUnitPath, "UNIT", 0o644)
	write(sidecarroute.ServiceDropInPath, "DROPIN", 0o644)
	write(sidecarroute.NftRulesetPath, "NFT", 0o644)
	write(sidecarroute.TablePath, "TABLE", 0o644)
	write(sidecarroute.CertDir+"/baum.hase.de/cert.pem", "CERT", 0o644)
	write(sidecarroute.CertDir+"/baum.hase.de/key.pem", "KEY", 0o600)
	write(sidecarroute.CertDir+"/_.wild.hase.de/cert.pem", "WILD", 0o644)
	write(sidecarroute.CertDir+"/baum.hase.de/cert.pem.new", "HALF", 0o644)
	write(sidecarroute.ServedVersionPath, "abc123\n", 0o644)
	write(sidecarLegacyPublishDir+"/app.hase.de.caddy", "site", 0o644)
	write(sidecarroute.ProxyBinaryPath, "#!/bin/sh\necho '  route       Run the tenant HTTPS proxy'\n", 0o755)
	for name := range map[string]bool{"systemctl": true, "nft": true} {
		if err := os.WriteFile(filepath.Join(bin, name), []byte("#!/bin/sh\nexit 0\n"), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	full := run(path)
	wantFiles := map[string]string{
		root + sidecarRouteUnitPath:                              sha256Hex("UNIT"),
		root + sidecarroute.ServiceDropInPath:                    sha256Hex("DROPIN"),
		root + sidecarroute.NftRulesetPath:                       sha256Hex("NFT"),
		root + sidecarroute.TablePath:                            sha256Hex("TABLE"),
		root + sidecarroute.CertDir + "/baum.hase.de/cert.pem":   sha256Hex("CERT"),
		root + sidecarroute.CertDir + "/baum.hase.de/key.pem":    sha256Hex("KEY"),
		root + sidecarroute.CertDir + "/_.wild.hase.de/cert.pem": sha256Hex("WILD"),
	}
	if len(full.files) != len(wantFiles) {
		t.Fatalf("files = %v", full.files)
	}
	for file, sum := range wantFiles {
		if full.files[file] != sum {
			t.Fatalf("%s = %q, want %q", file, full.files[file], sum)
		}
	}
	if !full.certDirs["baum.hase.de"] || !full.certDirs["_.wild.hase.de"] || len(full.certDirs) != 2 {
		t.Fatalf("certdirs = %v", full.certDirs)
	}
	if !full.binary || !full.unitEnabled || !full.unitActive || !full.nftLoaded || full.served != "abc123" || strings.Join(full.legacy, ",") != "app.hase.de" {
		t.Fatalf("status = %+v", full)
	}

	// A binary without the route command reads as missing.
	write(sidecarroute.ProxyBinaryPath, "#!/bin/sh\necho '  tls-sign    Sign leaf certificates'\n", 0o755)
	if run(path).binary {
		t.Fatal("a binary without `sidecar route` passed")
	}
}

func TestMachineCertificateRemoveScript(t *testing.T) {
	server := &fakeCertPushServer{}
	if err := removeMachineCertificates(server, "web", []string{"Baum.Hase.de.", "*.wild.hase.de"}); err != nil {
		t.Fatal(err)
	}
	want := "/bin/sh -c rm -rf '/etc/sandcastle/tls/baum.hase.de' '/etc/sandcastle/tls/*.wild.hase.de' && if [ -x /usr/local/sbin/sandcastle-caddy-setup ]; then /usr/local/sbin/sandcastle-caddy-setup --refresh; fi"
	if len(server.execs) != 1 || server.execs[0] != want {
		t.Fatalf("execs = %q\nwant    %q", server.execs, want)
	}
	// An empty name would name /etc/sandcastle/tls itself, the private leaf.
	for _, bad := range []string{"", " ", ".", "..", "a/../..", "a b"} {
		server.execs = nil
		if err := removeMachineCertificates(server, "web", []string{bad}); err == nil || len(server.execs) != 0 {
			t.Fatalf("%q: err %v, execs %q", bad, err, server.execs)
		}
	}
	if err := removeMachineCertificates(server, "web", nil); err != nil || len(server.execs) != 0 {
		t.Fatalf("nothing to remove: %v %q", err, server.execs)
	}
}

func TestTenantSidecarsUsesTheDNSAddress(t *testing.T) {
	store := tenant.MemoryStore{Projects: []tenant.IncusProject{
		{Name: "sc2-acme", Config: map[string]string{meta.KeyKind: meta.KindInfra, meta.KeyTenant: "acme", meta.KeyVersion: "2", meta.KeyV2CIDR: "10.249.7.0/24"}},
		{Name: "sc2-acme-default", Config: map[string]string{meta.KeyKind: meta.KindV2Project, meta.KeyTenant: "acme", meta.KeyVersion: "2"}},
		{Name: "other-beta", Config: map[string]string{meta.KeyKind: meta.KindInfra, meta.KeyTenant: "beta", meta.KeyVersion: "2", meta.KeyV2CIDR: "10.249.8.0/24"}},
	}}
	sidecars, err := ZoneMachineServer{Server: nilInstanceServer{}, Store: store, Prefix: "sc2"}.TenantSidecars(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	want := authapp.TenantSidecar{Tenant: "acme", InfraProject: "sc2-acme", IPv4: "10.249.7.3"}
	if len(sidecars) != 1 || sidecars["acme"] != want {
		t.Fatalf("sidecars = %+v", sidecars)
	}
}

// The push after a tenant's last sidecar-routed Project clears an installed
// proxy of its certificates, keys and routes, and installs no proxy on a
// sidecar that has none, whatever else holds its port 443.
func TestPushSidecarRoutes_WithdrawClearsAnInstalledProxyAndInstallsNone(t *testing.T) {
	empty := sidecarroute.Table{}
	if err := empty.Seal(); err != nil {
		t.Fatal(err)
	}
	withdraw := authapp.SidecarRoutes{Table: empty, Withdraw: true}

	bare := newPushHarness()
	bare.sidecar.binaryHasRoute = false
	bare.sidecar.legacy = []string{"app.hase.de"}
	if err := bare.push(withdraw); err != nil {
		t.Fatalf("withdraw on a sidecar without a proxy: %v", err)
	}
	if got := strings.Join(bare.sidecar.events, "|"); got != "exec status" || bare.pushed != 0 {
		t.Fatalf("withdraw touched a sidecar without a proxy: %s (binary pushes %d)", got, bare.pushed)
	}

	h := newPushHarness()
	if err := h.push(testRoutes(t, projectCert, shopCert)); err != nil {
		t.Fatal(err)
	}
	restarts := h.sidecar.restarts
	if err := h.push(withdraw); err != nil {
		t.Fatal(err)
	}
	for path := range h.sidecar.files {
		if strings.HasPrefix(path, sidecarroute.CertDir+"/") {
			t.Fatalf("%s is still on the sidecar", path)
		}
	}
	if h.sidecar.served != empty.Version {
		t.Fatalf("the proxy serves %q, want the empty table %q", h.sidecar.served, empty.Version)
	}
	if h.sidecar.restarts != restarts {
		t.Fatal("clearing restarted the proxy")
	}
}

// The sidecar's leaf signer runs from the binary the push replaces. The
// apply step restarts it, so the version stamped afterwards is the version
// every unit on the sidecar runs. A push that replaces no binary leaves the
// signer alone.
func TestPushSidecarRoutes_BinaryReplacementRestartsTheLeafSigner(t *testing.T) {
	h := newPushHarness()
	routes := testRoutes(t, projectCert)
	if err := h.push(routes); err != nil {
		t.Fatal(err)
	}
	for _, event := range h.sidecar.events {
		if strings.Contains(event, TLSSignUnit) {
			t.Fatalf("a push that replaced no binary touched the signer:\n%s", event)
		}
	}
	h.sidecar.binaryHasRoute = false
	h.sidecar.events = nil
	if err := h.push(routes); err != nil {
		t.Fatal(err)
	}
	applyOrder(t, h.sidecar,
		"if systemctl cat "+TLSSignUnit+" >/dev/null 2>&1; then systemctl restart "+TLSSignUnit+"; fi",
		"systemctl restart "+sidecarroute.ServiceName)
	if h.sidecar.config[meta.KeyBinaryVersion] != "v9.9.9" {
		t.Fatalf("version stamp = %q", h.sidecar.config[meta.KeyBinaryVersion])
	}
}

// A binary whose apply step failed is not stamped: the stamp would name a
// version the sidecar's units were never restarted into.
func TestPushSidecarRoutes_FailedApplyLeavesTheVersionStampAlone(t *testing.T) {
	h := newPushHarness()
	h.sidecar.binaryHasRoute = false
	h.sidecar.config[meta.KeyBinaryVersion] = "v1.0.0"
	h.sidecar.applyErr = errors.New("exit status 1")
	if err := h.push(testRoutes(t, projectCert)); err == nil {
		t.Fatal("a failed apply did not fail the push")
	}
	if got := h.sidecar.config[meta.KeyBinaryVersion]; got != "v1.0.0" {
		t.Fatalf("version stamp after a failed apply = %q, want the old v1.0.0", got)
	}
}

// The pass after a failed apply finds the new binary on disk under the old
// stamp, which says the sidecar's units were never restarted into it. It
// pushes the binary again, restarts the leaf signer and the proxy, and
// stamps the version once that worked.
func TestPushSidecarRoutes_PassAfterAFailedApplyRestartsAndStamps(t *testing.T) {
	h := newPushHarness()
	h.sidecar.binaryHasRoute = false
	h.sidecar.config[meta.KeyBinaryVersion] = "v1.0.0"
	h.sidecar.applyErr = errors.New("exit status 1")
	routes := testRoutes(t, projectCert)
	if err := h.push(routes); err == nil {
		t.Fatal("a failed apply did not fail the push")
	}
	if !h.sidecar.binaryHasRoute {
		t.Fatal("the failed pass did not leave the new binary on the sidecar")
	}

	h.sidecar.applyErr = nil
	h.sidecar.events = nil
	if err := h.push(routes); err != nil {
		t.Fatal(err)
	}
	applyOrder(t, h.sidecar,
		"if systemctl cat "+TLSSignUnit+" >/dev/null 2>&1; then systemctl restart "+TLSSignUnit+"; fi",
		"systemctl restart "+sidecarroute.ServiceName)
	if got := h.sidecar.config[meta.KeyBinaryVersion]; got != "v9.9.9" {
		t.Fatalf("version stamp after the retry = %q, want v9.9.9", got)
	}

	h.sidecar.events = nil
	pushed := h.pushed
	if err := h.push(routes); err != nil {
		t.Fatal(err)
	}
	if h.pushed != pushed || len(h.sidecar.events) != 1 {
		t.Fatalf("a stamped sidecar was written again: %d binary pushes, events %v", h.pushed-pushed, h.sidecar.events)
	}
}

// A sidecar whose nftables install keeps failing must not run apt-get
// update on every pass: after a failed apply the install waits out a
// backoff, during which the step fails without touching apt.
func TestPushSidecarRoutes_FailedNftablesInstallBacksOff(t *testing.T) {
	h := newPushHarness()
	now := time.Date(2026, 12, 11, 10, 0, 0, 0, time.UTC)
	h.pusher.now = func() time.Time { return now }
	h.sidecar.applyErr = errors.New("exit status 100")
	routes := testRoutes(t, projectCert)
	lastApply := func() string {
		t.Helper()
		h.sidecar.events = nil
		if err := h.push(routes); err == nil {
			t.Fatal("a failed apply did not fail the push")
		}
		for _, event := range h.sidecar.events {
			if strings.HasPrefix(event, "exec set -eu") {
				return event
			}
		}
		t.Fatal("no apply step ran")
		return ""
	}
	if apply := lastApply(); !strings.Contains(apply, "apt-get update") {
		t.Fatalf("the first attempt does not install nftables:\n%s", apply)
	}
	now = now.Add(sidecarNftInstallRetry - time.Second)
	if apply := lastApply(); strings.Contains(apply, "apt-get") || !strings.Contains(apply, "nft -f "+sidecarroute.NftRulesetPath) {
		t.Fatalf("inside the backoff the apply step is:\n%s", apply)
	}
	now = now.Add(2 * time.Second)
	if apply := lastApply(); !strings.Contains(apply, "apt-get update") {
		t.Fatalf("after the backoff the install is not retried:\n%s", apply)
	}
}

// A sidecar stamped with a newer version than the Auth App's is left on its
// binary: the push must not downgrade it.
func TestPushSidecarRoutes_NewerSidecarKeepsItsBinary(t *testing.T) {
	h := newPushHarness()
	h.sidecar.config[meta.KeyBinaryVersion] = "v10.0.0"
	if err := h.push(testRoutes(t, projectCert)); err != nil {
		t.Fatal(err)
	}
	if h.pushed != 0 || h.sidecar.config[meta.KeyBinaryVersion] != "v10.0.0" {
		t.Fatalf("a v10.0.0 sidecar was handed the v9.9.9 binary: %d binary pushes, stamp %q", h.pushed, h.sidecar.config[meta.KeyBinaryVersion])
	}
}

// A stamp that cannot be written after the apply step restarted every unit
// fails the push, and the next pass writes the stamp alone: it pushes no
// binary and restarts nothing.
func TestPushSidecarRoutes_FailedStampIsRetriedWithoutTheBinary(t *testing.T) {
	h := newPushHarness()
	h.sidecar.config[meta.KeyBinaryVersion] = "v1.0.0"
	h.sidecar.stampErr = errors.New("incus is busy")
	routes := testRoutes(t, projectCert)
	for i := 0; i < 2; i++ {
		if err := h.push(routes); err == nil || !strings.Contains(err.Error(), "stamp binary version") {
			t.Fatalf("push %d error = %v", i, err)
		}
		if h.pushed != 1 || h.sidecar.restarts != 1 {
			t.Fatalf("push %d: %d binary pushes and %d proxy restarts, want one of each", i, h.pushed, h.sidecar.restarts)
		}
	}

	h.sidecar.stampErr = nil
	if err := h.push(routes); err != nil {
		t.Fatal(err)
	}
	if h.pushed != 1 || h.sidecar.restarts != 1 || h.sidecar.config[meta.KeyBinaryVersion] != "v9.9.9" {
		t.Fatalf("after the stamp went through: %d binary pushes, %d proxy restarts, stamp %q", h.pushed, h.sidecar.restarts, h.sidecar.config[meta.KeyBinaryVersion])
	}
}

// The forwarder script, run by a real shell against a stand-in systemctl:
// an active unit is reported without touching the Machine, a missing one
// runs forwarder-setup once when asked to, and never without.
func TestMachineForwarderScript(t *testing.T) {
	if _, err := exec.LookPath("sh"); err != nil {
		t.Skip("sh is not installed")
	}
	cases := []struct {
		name string
		// unit is the forwarder's state before the script runs.
		unit        string
		payload     bool
		setup       bool
		setupFails  bool
		want        string
		wantSetupOn bool
	}{
		{name: "active", unit: "active", payload: true, setup: true, want: "active"},
		{name: "missing, setup starts it", payload: true, setup: true, want: "active", wantSetupOn: true},
		{name: "missing, setup fails", payload: true, setup: true, setupFails: true, want: "inactive", wantSetupOn: true},
		{name: "missing, no payload", setup: true, want: "inactive"},
		{name: "missing, asked without setup", payload: true, want: "inactive"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			root := t.TempDir()
			bin := filepath.Join(root, "bin")
			state := filepath.Join(root, "unit-state")
			ran := filepath.Join(root, "setup-ran")
			if err := os.MkdirAll(bin, 0o755); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(state, []byte(tc.unit), 0o644); err != nil {
				t.Fatal(err)
			}
			systemctl := "#!/bin/sh\n[ \"$1 $2 $3\" = \"is-active --quiet " + tenant.ForwarderUnitName + "\" ] && [ \"$(cat " + state + ")\" = active ]\n"
			if err := os.WriteFile(filepath.Join(bin, "systemctl"), []byte(systemctl), 0o755); err != nil {
				t.Fatal(err)
			}
			if tc.payload {
				setup := filepath.Join(root, tenant.SCPlatformPath, tenant.SCPayloadForwarderSetupPath)
				if err := os.MkdirAll(filepath.Dir(setup), 0o755); err != nil {
					t.Fatal(err)
				}
				body := "echo ran >> " + ran + "\nprintf active > " + state + "\n"
				if tc.setupFails {
					body = "echo ran >> " + ran + "\nexit 1\n"
				}
				if err := os.WriteFile(setup, []byte(body), 0o644); err != nil {
					t.Fatal(err)
				}
			}
			cmd := exec.Command("sh", "-c", machineForwarderScript(root, tc.setup))
			cmd.Env = append(os.Environ(), "PATH="+bin+string(os.PathListSeparator)+os.Getenv("PATH"))
			out, err := cmd.Output()
			if err != nil {
				t.Fatalf("script failed: %v", err)
			}
			if got := strings.TrimSpace(string(out)); got != tc.want {
				t.Fatalf("script printed %q, want %q", got, tc.want)
			}
			if _, err := os.Stat(ran); (err == nil) != tc.wantSetupOn {
				t.Fatalf("forwarder-setup ran: %v, want %v", err == nil, tc.wantSetupOn)
			}
		})
	}
}
