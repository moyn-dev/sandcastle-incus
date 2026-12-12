package incusx

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"net/netip"
	"os"
	"sort"
	"strings"
	"sync"
	"time"

	incus "github.com/lxc/incus/v6/client"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	"github.com/moyn-dev/sandcastle-incus/internal/cidr"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
	"github.com/moyn-dev/sandcastle-incus/internal/sidecarroute"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
	"github.com/moyn-dev/sandcastle-incus/internal/update"
)

var _ authapp.SidecarRouteServer = ZoneMachineServer{}

const (
	sidecarRouteUnitPath = "/etc/systemd/system/" + sidecarroute.ServiceName
	// sidecarLegacyPublishDir holds one Caddy fragment per legacy sidecar
	// tailnet publication (tailnet_publications.go). While a fragment exists
	// that Caddy binds :443 on every address of the sidecar.
	sidecarLegacyPublishDir = "/etc/caddy/tailnet-publish"
	// sidecarRouteNftTable is the table sidecarroute.NftRuleset declares.
	sidecarRouteNftTable = sidecarroute.NftTable

	// The proxy polls the Route Table about every two seconds.
	sidecarRouteServedAttempts = 6
	sidecarRouteServedInterval = time.Second

	// A failed apply step does not retry the nftables install, and with it
	// apt-get update, before this long has passed.
	sidecarNftInstallRetry = 15 * time.Minute
)

// TenantSidecars lists the sidecar of every tenant of the install with its
// fixed bridge address, the tenant's DNS address.
func (s ZoneMachineServer) TenantSidecars(ctx context.Context) (map[string]authapp.TenantSidecar, error) {
	summaries, err := tenant.ListForPrefix(ctx, s.Store, s.Prefix)
	if err != nil {
		return nil, fmt.Errorf("list tenants: %w", err)
	}
	sidecars := make(map[string]authapp.TenantSidecar, len(summaries))
	for _, summary := range summaries {
		prefix, err := netip.ParsePrefix(summary.PrivateCIDR)
		if err != nil {
			continue
		}
		address, err := cidr.RoleAddress(prefix, cidr.DNSHostOctet)
		if err != nil {
			continue
		}
		sidecars[summary.Tenant] = authapp.TenantSidecar{Tenant: summary.Tenant, InfraProject: summary.InfraProject, IPv4: address.String()}
	}
	return sidecars, nil
}

// PushSidecarRoutes converges the proxy on one tenant's sidecar (ADR-0037
// step 3). One exec reads what the sidecar holds and one instance read its
// version stamp; only what differs is written, so a settled sidecar costs
// those two per pass. A withdrawing push on a sidecar without the proxy
// unit installs nothing.
func (s ZoneMachineServer) PushSidecarRoutes(ctx context.Context, sidecar authapp.TenantSidecar, routes authapp.SidecarRoutes) (string, error) {
	pusher := sidecarRoutePusher{
		host:        s.Server.UseProject(sidecar.InfraProject),
		instance:    naming.V2SidecarInstanceName,
		binary:      runningBinary,
		version:     runningBinaryVersion,
		wait:        time.Sleep,
		now:         time.Now,
		key:         sidecar.InfraProject,
		nftInstalls: sidecarNftInstalls,
		unstamped:   sidecarUnstampedBinaries,
	}
	if err := pusher.push(ctx, sidecar, routes); err != nil {
		return "", err
	}
	// push fails unless the proxy came to serve this version, or the push
	// was withdrawing and the sidecar has no proxy to serve anything.
	return routes.Table.Version, nil
}

// LegacyTailnetPublications lists the hostnames the deprecated sidecar
// tailnet publication still serves on the sidecar.
func (s ZoneMachineServer) LegacyTailnetPublications(_ context.Context, sidecar authapp.TenantSidecar) ([]string, error) {
	out, err := execSidecarCapture(s.Server.UseProject(sidecar.InfraProject), naming.V2SidecarInstanceName, sidecarLegacyPublicationsScript(""))
	if err != nil {
		return nil, err
	}
	return parseSidecarRouteStatus(out).legacy, nil
}

// RemoveMachineCertificates deletes the pushed certificate directories of
// hostnames from a Machine and refreshes its Caddy (ADR-0037 step 5).
func (s ZoneMachineServer) RemoveMachineCertificates(_ context.Context, incusProject, name string, hostnames []string) error {
	return removeMachineCertificates(s.Server.UseProject(incusProject), name, hostnames)
}

// MachineForwarder reports whether the forwarder is active on a Machine, and
// with setup runs forwarder-setup first on one where it is not.
func (s ZoneMachineServer) MachineForwarder(_ context.Context, incusProject, name string, setup bool) (bool, error) {
	out, err := execSidecarCapture(s.Server.UseProject(incusProject), name, machineForwarderScript("", setup))
	if err != nil {
		return false, fmt.Errorf("%s/%s: read forwarder state: %w", incusProject, name, err)
	}
	return strings.TrimSpace(out) == "active", nil
}

// machineForwarderScript prints "active" or "inactive" for the forwarder
// unit. With setup, a Machine without an active forwarder runs the platform
// payload's forwarder-setup, the way caddy-setup --refresh does, before the
// unit is asked again. root is "" on a Machine; a test points it at a
// directory.
func machineForwarderScript(root string, setup bool) string {
	active := "systemctl is-active --quiet " + tenant.ForwarderUnitName
	lines := []string{"if " + active + "; then echo active; exit 0; fi"}
	if setup {
		path := certificateShellPath(root + tenant.SCPlatformPath + "/" + tenant.SCPayloadForwarderSetupPath)
		lines = append(lines, "if [ -r "+path+" ]; then sh "+path+" >&2 || echo 'forwarder-setup failed' >&2; fi")
	}
	lines = append(lines, "if "+active+"; then echo active; else echo inactive; fi")
	return strings.Join(lines, "\n")
}

func removeMachineCertificates(server machineCertificatePushServer, name string, hostnames []string) error {
	script, err := machineCertificateRemoveScript(hostnames)
	if err != nil || script == "" {
		return err
	}
	return execInstanceScript(server, name, script, "remove certificates")
}

// machineCertificateRemoveScript deletes each hostname's directory under
// /etc/sandcastle/tls and refreshes Caddy. A name that is not a plain
// hostname is refused: an empty one would resolve to the directory itself,
// which holds the Machine's private leaf.
func machineCertificateRemoveScript(hostnames []string) (string, error) {
	var dirs []string
	for _, hostname := range hostnames {
		normalized := tenant.NormalizePublicHostname(hostname)
		if !plainCertificateName(normalized) {
			return "", fmt.Errorf("remove certificate: invalid hostname %q", hostname)
		}
		dirs = append(dirs, certificateShellPath(tenant.MachineTLSHostDir(normalized)))
	}
	if len(dirs) == 0 {
		return "", nil
	}
	return fmt.Sprintf("rm -rf %s && if [ -x %[2]s ]; then %[2]s %[3]s; fi",
		strings.Join(dirs, " "), tenant.CaddySetupCommand, tenant.CaddySetupRefreshFlag), nil
}

// plainCertificateName accepts a normalized hostname, with an optional
// wildcard label, that is safe as one path element.
func plainCertificateName(name string) bool {
	rest := strings.TrimPrefix(name, "*.")
	if rest == "" || strings.HasPrefix(rest, ".") || strings.Contains(rest, "..") {
		return false
	}
	for _, c := range rest {
		if !(c >= 'a' && c <= 'z') && !(c >= '0' && c <= '9') && c != '.' && c != '-' {
			return false
		}
	}
	return true
}

// sidecarCertDirName is a certificate's directory under CertDir. The proxy
// reads names from the certificates, so the directory name only has to be
// stable and free of glob characters.
func sidecarCertDirName(name string) (string, error) {
	normalized := tenant.NormalizePublicHostname(name)
	if !plainCertificateName(normalized) {
		return "", fmt.Errorf("sidecar certificate: invalid name %q", name)
	}
	return strings.ReplaceAll(normalized, "*", "_"), nil
}

func runningBinary() ([]byte, error) {
	exe, err := os.Executable()
	if err != nil {
		return nil, fmt.Errorf("locate running binary: %w", err)
	}
	data, err := os.ReadFile(exe)
	if err != nil {
		return nil, fmt.Errorf("read running binary: %w", err)
	}
	return data, nil
}

// sidecarRouteHost is what the push needs from the sidecar's project.
type sidecarRouteHost interface {
	applianceFileServer
	instanceConfigServer
}

type sidecarRoutePusher struct {
	host     sidecarRouteHost
	instance string
	binary   func() ([]byte, error)
	version  string
	wait     func(time.Duration)
	now      func() time.Time
	// key names the sidecar in nftInstalls and unstamped.
	key string
	// nftInstalls holds back the nftables install.
	nftInstalls *nftInstallBackoff
	unstamped   *unstampedBinaries
}

// unstampedBinaries remembers, per sidecar, the version of a binary that an
// apply step restarted every unit into and whose stamp could not be written.
// The next pass writes that stamp alone. It lives in memory: a restarted
// Auth App pushes the binary once more.
type unstampedBinaries struct {
	mu      sync.Mutex
	version map[string]string
}

var sidecarUnstampedBinaries = &unstampedBinaries{version: map[string]string{}}

func (u *unstampedBinaries) holds(key, version string) bool {
	u.mu.Lock()
	defer u.mu.Unlock()
	applied, ok := u.version[key]
	return ok && applied == version
}

func (u *unstampedBinaries) set(key, version string) {
	u.mu.Lock()
	defer u.mu.Unlock()
	u.version[key] = version
}

func (u *unstampedBinaries) clear(key string) {
	u.mu.Lock()
	defer u.mu.Unlock()
	delete(u.version, key)
}

// nftInstallBackoff remembers, per sidecar, until when the nftables install
// is not retried after a failed apply step. It lives in memory: a restarted
// Auth App tries once more.
type nftInstallBackoff struct {
	mu    sync.Mutex
	until map[string]time.Time
}

var sidecarNftInstalls = &nftInstallBackoff{until: map[string]time.Time{}}

func (b *nftInstallBackoff) held(key string, now time.Time) (time.Time, bool) {
	b.mu.Lock()
	defer b.mu.Unlock()
	until, ok := b.until[key]
	return until, ok && now.Before(until)
}

// failed starts a backoff unless one is running, so repeated failures
// inside it do not push the retry further out.
func (b *nftInstallBackoff) failed(key string, now time.Time) {
	b.mu.Lock()
	defer b.mu.Unlock()
	if until, ok := b.until[key]; ok && now.Before(until) {
		return
	}
	b.until[key] = now.Add(sidecarNftInstallRetry)
}

func (b *nftInstallBackoff) succeeded(key string) {
	b.mu.Lock()
	defer b.mu.Unlock()
	delete(b.until, key)
}

type sidecarRouteFile struct {
	path    string
	content string
	mode    int
}

func (p sidecarRoutePusher) push(ctx context.Context, sidecar authapp.TenantSidecar, routes authapp.SidecarRoutes) error {
	if _, err := netip.ParseAddr(sidecar.IPv4); err != nil {
		return fmt.Errorf("sidecar address %q: %w", sidecar.IPv4, err)
	}
	table := routes.Table
	tableBytes, err := table.Marshal()
	if err != nil {
		return err
	}
	out, err := execSidecarCapture(p.host, p.instance, sidecarRouteStatusScript(""))
	if err != nil {
		return fmt.Errorf("read sidecar route status: %w", err)
	}
	status := parseSidecarRouteStatus(out)
	_, installed := status.files[sidecarRouteUnitPath]
	if routes.Withdraw && !installed {
		// Only a first install that failed half-way leaves anything here.
		if len(status.certDirs) == 0 {
			return nil
		}
		if err := execSidecar(p.host, p.instance, "rm -rf "+certificateShellPath(sidecarroute.CertDir)); err != nil {
			return fmt.Errorf("remove sidecar certificates: %w", err)
		}
		return nil
	}
	if !installed && len(status.legacy) > 0 {
		return &authapp.LegacyTailnetPublicationError{Tenant: sidecar.Tenant, Hostnames: status.legacy}
	}

	var certFiles []sidecarRouteFile
	certDirs := map[string]bool{}
	for _, certificate := range routes.Certificates {
		dirName, err := sidecarCertDirName(certificate.Name)
		if err != nil {
			return err
		}
		certDirs[dirName] = true
		dir := sidecarroute.CertDir + "/" + dirName
		certFiles = append(certFiles,
			sidecarRouteFile{dir + "/cert.pem", certificate.CertPEM, 0o644},
			sidecarRouteFile{dir + "/key.pem", certificate.KeyPEM, 0o600})
	}
	// Certificates first and the table last: the proxy never reads a table
	// that names a certificate it cannot load yet.
	wanted := append(certFiles,
		sidecarRouteFile{sidecarroute.NftRulesetPath, sidecarroute.NftRuleset(sidecar.IPv4), 0o644},
		sidecarRouteFile{sidecarRouteUnitPath, sidecarroute.ServiceUnit(sidecar.IPv4), 0o644},
		sidecarRouteFile{sidecarroute.ServiceDropInPath, sidecarroute.ServiceDropIn(), 0o644},
		sidecarRouteFile{sidecarroute.TablePath, string(tableBytes), 0o644})
	changed := map[string]bool{}
	var writes []sidecarRouteFile
	for _, file := range wanted {
		if status.files[file.path] != sha256Hex(file.content) {
			changed[file.path] = true
			writes = append(writes, file)
		}
	}
	retained := map[string]bool{}
	for _, name := range routes.Retain {
		dirName, err := sidecarCertDirName(name)
		if err != nil {
			return err
		}
		retained[dirName] = true
	}
	var stale []string
	for dirName := range status.certDirs {
		if !certDirs[dirName] && !retained[dirName] {
			stale = append(stale, certificateShellPath(sidecarroute.CertDir+"/"+dirName))
		}
	}
	sort.Strings(stale)

	// The stamp is written only after an apply step restarted every unit
	// into the pushed binary. A stamp that differs from the Auth App's
	// version therefore means an older binary, or a pushed one whose apply
	// step failed: both get the binary and the restarts again. Two cases are
	// left alone: a sidecar stamped with a newer version, which is not
	// downgraded, and a binary that only lacks its stamp.
	version := update.NormalizeTag(p.version)
	stamped, err := stampedBinaryVersion(p.host, p.instance)
	if err != nil {
		return err
	}
	outdated := version != "" && stamped != version && !update.IsNewer(stamped, version)
	stampOnly := outdated && status.binary && p.unstamped.holds(p.key, version)
	binaryPushed := false
	if !status.binary || (outdated && !stampOnly) {
		data, err := p.binary()
		if err != nil {
			return err
		}
		if err := writeApplianceFile(p.host, p.instance, applianceFile{sidecarroute.ProxyBinaryPath, data, 0o755}); err != nil {
			return fmt.Errorf("push binary into sidecar: %w", err)
		}
		binaryPushed = true
	}

	if len(writes) > 0 {
		dirs := []string{certificateShellPath(sidecarroute.CertDir), certificateShellPath(sidecarRouteUnitPath + ".d")}
		for dirName := range certDirs {
			dirs = append(dirs, certificateShellPath(sidecarroute.CertDir+"/"+dirName))
		}
		sort.Strings(dirs)
		if err := execSidecar(p.host, p.instance, "mkdir -p "+strings.Join(dirs, " ")); err != nil {
			return fmt.Errorf("create sidecar route directories: %w", err)
		}
		for _, file := range writes {
			if err := p.host.CreateInstanceFile(p.instance, file.path+".new", incus.InstanceFileArgs{
				Content:   strings.NewReader(file.content),
				Type:      "file",
				Mode:      file.mode,
				UID:       0,
				GID:       0,
				WriteMode: "overwrite",
			}); err != nil {
				return fmt.Errorf("write %s to sidecar: %w", file.path, err)
			}
		}
	}

	var steps []string
	for _, file := range writes {
		steps = append(steps, fmt.Sprintf("mv -f %s %s", certificateShellPath(file.path+".new"), certificateShellPath(file.path)))
	}
	if len(stale) > 0 {
		steps = append(steps, "rm -rf "+strings.Join(stale, " "))
	}
	unitChanged := changed[sidecarRouteUnitPath] || changed[sidecarroute.ServiceDropInPath]
	starts := unitChanged || binaryPushed || !status.unitEnabled || !status.unitActive
	if len(steps) > 0 || starts {
		// The proxy writes the served version again once it has read what
		// this step left. Removed after the files moved and before a
		// restart, the file cannot speak for what the proxy held before.
		steps = append(steps, "rm -f "+certificateShellPath(sidecarroute.ServedVersionPath))
	}
	if unitChanged {
		steps = append(steps, "systemctl daemon-reload")
	}
	if binaryPushed {
		// The leaf signer runs from the same file and would keep the old
		// binary in memory under the new version stamp.
		steps = append(steps, fmt.Sprintf("if systemctl cat %[1]s >/dev/null 2>&1; then systemctl restart %[1]s; fi", TLSSignUnit))
	}
	switch {
	case unitChanged || binaryPushed:
		steps = append(steps, "systemctl enable "+sidecarroute.ServiceName, "systemctl restart "+sidecarroute.ServiceName)
	case !status.unitEnabled || !status.unitActive:
		steps = append(steps, "systemctl enable --now "+sidecarroute.ServiceName)
	}
	// The URL port redirect comes last: a sidecar that cannot install
	// nftables still serves :443 for the names it already has. The failure
	// is reported every pass, and the Auth App moves no further name to it.
	loadNft := changed[sidecarroute.NftRulesetPath] || !status.nftLoaded
	if loadNft {
		install := "command -v nft >/dev/null 2>&1 || { apt-get update -qq && apt-get install -y -qq nftables; }"
		if until, held := p.nftInstalls.held(p.key, p.now()); held {
			install = fmt.Sprintf("command -v nft >/dev/null 2>&1 || { echo 'nftables is not installed; the install is retried after %s' >&2; exit 1; }", until.UTC().Format(time.RFC3339))
		}
		steps = append(steps,
			"export DEBIAN_FRONTEND=noninteractive",
			install,
			"nft -f "+sidecarroute.NftRulesetPath)
	}
	if len(steps) > 0 {
		if err := execSidecar(p.host, p.instance, "set -eu\n"+strings.Join(steps, "\n")); err != nil {
			if loadNft {
				p.nftInstalls.failed(p.key, p.now())
			}
			return fmt.Errorf("apply sidecar routes: %w", err)
		}
		if loadNft {
			p.nftInstalls.succeeded(p.key)
		}
	}
	if binaryPushed || stampOnly {
		// Stamped only after the apply step restarted every unit into it. A
		// stamp that fails is retried alone, without the binary.
		p.unstamped.set(p.key, version)
		if err := stampBinaryVersion(p.host, p.instance, p.version); err != nil {
			return err
		}
		p.unstamped.clear(p.key)
	}

	served := status.served
	if len(steps) > 0 || binaryPushed {
		for attempt := 0; attempt < sidecarRouteServedAttempts; attempt++ {
			if err := ctx.Err(); err != nil {
				return err
			}
			if attempt > 0 {
				p.wait(sidecarRouteServedInterval)
			}
			out, err := execSidecarCapture(p.host, p.instance, "cat "+sidecarroute.ServedVersionPath+" 2>/dev/null || true")
			if err != nil {
				return fmt.Errorf("read served Route Table version: %w", err)
			}
			if served = strings.TrimSpace(out); served == table.Version {
				return nil
			}
		}
	}
	if served == "" {
		return fmt.Errorf("the proxy reports no served Route Table version, want %q: it is not listening, has no Route Table, or a certificate directory did not load (journalctl -u %s on the sidecar)", table.Version, sidecarroute.ServiceName)
	}
	if served != table.Version {
		return fmt.Errorf("the proxy serves Route Table version %q, not %q", served, table.Version)
	}
	return nil
}

// stampedBinaryVersion reads the version stampBinaryVersion left on the
// instance, "" when it carries none.
func stampedBinaryVersion(server instanceConfigServer, instance string) (string, error) {
	inst, _, err := server.GetInstance(instance)
	if err != nil {
		return "", fmt.Errorf("read instance %s for version stamp: %w", instance, err)
	}
	return inst.Config[meta.KeyBinaryVersion], nil
}

func sha256Hex(content string) string {
	sum := sha256.Sum256([]byte(content))
	return hex.EncodeToString(sum[:])
}

// sidecarRouteStatus is what the sidecar holds, as the status script
// printed it.
type sidecarRouteStatus struct {
	// files maps a path to the SHA-256 of its content.
	files    map[string]string
	certDirs map[string]bool
	// binary reports a Sandcastle binary that has the `sidecar route` command.
	binary      bool
	unitEnabled bool
	unitActive  bool
	nftLoaded   bool
	served      string
	legacy      []string
}

// sidecarRouteStatusScript prints one line per fact about the proxy's
// install, read back by parseSidecarRouteStatus. root is "" on a sidecar; a
// test points it at a directory.
func sidecarRouteStatusScript(root string) string {
	q := func(path string) string { return certificateShellPath(root + path) }
	certs := q(sidecarroute.CertDir)
	binary := q(sidecarroute.ProxyBinaryPath)
	return strings.Join([]string{
		"for f in " + q(sidecarRouteUnitPath) + " " + q(sidecarroute.ServiceDropInPath) + " " + q(sidecarroute.NftRulesetPath) + " " + q(sidecarroute.TablePath) + " " + certs + "/*/cert.pem " + certs + "/*/key.pem; do",
		`  if [ -f "$f" ]; then echo "file $(sha256sum "$f" | cut -d' ' -f1) $f"; fi`,
		"done",
		"for d in " + certs + "/*/; do",
		`  if [ -d "$d" ]; then echo "certdir $(basename "$d")"; fi`,
		"done",
		"if [ -x " + binary + " ] && " + binary + " sidecar --help 2>/dev/null | grep -qw route; then echo binary; fi",
		"if systemctl is-enabled --quiet " + sidecarroute.ServiceName + " 2>/dev/null; then echo unit-enabled; fi",
		"if systemctl is-active --quiet " + sidecarroute.ServiceName + " 2>/dev/null; then echo unit-active; fi",
		"if nft list table ip " + sidecarRouteNftTable + " >/dev/null 2>&1; then echo nft-loaded; fi",
		"if [ -f " + q(sidecarroute.ServedVersionPath) + " ]; then echo \"served $(cat " + q(sidecarroute.ServedVersionPath) + ")\"; fi",
		sidecarLegacyPublicationsScript(root),
	}, "\n")
}

func sidecarLegacyPublicationsScript(root string) string {
	return "for f in " + certificateShellPath(root+sidecarLegacyPublishDir) + "/*.caddy; do\n" +
		`  if [ -f "$f" ]; then echo "legacy $(basename "$f" .caddy)"; fi` + "\ndone"
}

// parseSidecarRouteStatus reads the status script's output. root-relative
// paths are reported as the script printed them.
func parseSidecarRouteStatus(out string) sidecarRouteStatus {
	status := sidecarRouteStatus{files: map[string]string{}, certDirs: map[string]bool{}}
	for _, line := range strings.Split(out, "\n") {
		fields := strings.Fields(line)
		if len(fields) == 0 {
			continue
		}
		switch fields[0] {
		case "file":
			if len(fields) == 3 {
				status.files[fields[2]] = fields[1]
			}
		case "certdir":
			if len(fields) == 2 {
				status.certDirs[fields[1]] = true
			}
		case "binary":
			status.binary = true
		case "unit-enabled":
			status.unitEnabled = true
		case "unit-active":
			status.unitActive = true
		case "nft-loaded":
			status.nftLoaded = true
		case "served":
			if len(fields) == 2 {
				status.served = fields[1]
			}
		case "legacy":
			if len(fields) == 2 {
				status.legacy = append(status.legacy, fields[1])
			}
		}
	}
	sort.Strings(status.legacy)
	return status
}
