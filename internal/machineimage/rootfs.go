package machineimage

import (
	"archive/tar"
	"bufio"
	"bytes"
	"errors"
	"fmt"
	"io"
	"path"
	"sort"
	"strconv"
	"strings"
)

// StubResolvConf is where /etc/resolv.conf points on the stock cloud image: systemd-resolved's stub.
const StubResolvConf = "../run/systemd/resolve/stub-resolv.conf"

// Entry is one path of a root filesystem tarball.
type Entry struct {
	Type     byte
	Linkname string
	Mode     int64
	Size     int64
}

// Inventory is what a root filesystem tarball holds, keyed by the path without a leading "/" or "./", and the
// bodies of the few small files the checks read.
type Inventory struct {
	Entries map[string]Entry
	Bodies  map[string][]byte
}

// The files whose bodies the checks read.
var readBodies = map[string]bool{
	"etc/passwd":                                true,
	"etc/machine-id":                            true,
	"var/lib/dbus/machine-id":                   true,
	"etc/docker/daemon.json":                    true,
	"etc/os-release":                            true,
	"usr/lib/os-release":                        true,
	"etc/ssh/sshd_config.d/10-kitchen-box.conf": true,
}

const maxBody = 1 << 20

// Normalize copies a `docker export` stream to an Incus root filesystem tarball and returns its inventory. Two
// paths differ from the export, both because Docker owns them inside a container: /.dockerenv is dropped, since
// systemd and cloud-init take its presence for a Docker container, and /etc/resolv.conf points at
// systemd-resolved's stub as on the stock image, since Docker bind-mounts it during a build and no RUN can
// replace it. Every other entry is copied unchanged.
func Normalize(r io.Reader, w io.Writer) (Inventory, error) { return normalize(r, w, false) }

// NormalizeMachine is Normalize plus the reset of what a build leaves of a Machine's identity, for a repository's
// own image (`sc image build package`): SSH host keys, a D-Bus machine ID file and cloud-init state are dropped,
// and a machine ID becomes "uninitialized", so the first boot of each Machine makes its own. A package install in
// a child's RUN can create any of them; the Kitchen base removes them itself, and Normalize keeps them so its
// proof still sees them.
func NormalizeMachine(r io.Reader, w io.Writer) (Inventory, error) { return normalize(r, w, true) }

const uninitializedMachineID = "uninitialized\n"

func normalize(r io.Reader, w io.Writer, resetIdentity bool) (Inventory, error) {
	tr := tar.NewReader(r)
	tw := tar.NewWriter(w)
	inv := Inventory{Entries: map[string]Entry{}, Bodies: map[string][]byte{}}
	for {
		hdr, err := tr.Next()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return inv, fmt.Errorf("rootfs: read export: %w", err)
		}
		name := cleanName(hdr.Name)
		switch name {
		case ".dockerenv":
			continue
		case "etc/resolv.conf":
			hdr = &tar.Header{Name: hdr.Name, Typeflag: tar.TypeSymlink, Linkname: StubResolvConf, Mode: 0o777, ModTime: hdr.ModTime, Format: tar.FormatPAX}
		}
		var body io.Reader = tr
		if resetIdentity && hdr.Typeflag != tar.TypeDir {
			switch {
			case strings.HasPrefix(name, "etc/ssh/ssh_host_"),
				strings.HasPrefix(name, "var/lib/cloud/"),
				name == "var/lib/dbus/machine-id" && hdr.Typeflag == tar.TypeReg:
				continue
			case name == "etc/machine-id" && hdr.Typeflag == tar.TypeReg:
				hdr = &tar.Header{Name: hdr.Name, Typeflag: tar.TypeReg, Mode: 0o444, Size: int64(len(uninitializedMachineID)), ModTime: hdr.ModTime, Format: tar.FormatPAX}
				body = strings.NewReader(uninitializedMachineID)
			}
		}
		if err := tw.WriteHeader(hdr); err != nil {
			return inv, err
		}
		var keep *bytes.Buffer
		if readBodies[name] && hdr.Typeflag == tar.TypeReg && hdr.Size <= maxBody {
			keep = &bytes.Buffer{}
			body = io.TeeReader(body, keep)
		}
		if hdr.Typeflag == tar.TypeReg {
			if _, err := io.Copy(tw, body); err != nil {
				return inv, fmt.Errorf("rootfs: copy %s: %w", name, err)
			}
		}
		inv.add(name, hdr, keep)
	}
	return inv, tw.Close()
}

// Read takes the inventory of a tarball without writing anything: a Machine image's rootfs or one layer of a
// Docker image.
func Read(r io.Reader) (Inventory, error) {
	tr := tar.NewReader(r)
	inv := Inventory{Entries: map[string]Entry{}, Bodies: map[string][]byte{}}
	for {
		hdr, err := tr.Next()
		if errors.Is(err, io.EOF) {
			return inv, nil
		}
		if err != nil {
			return inv, fmt.Errorf("rootfs: read: %w", err)
		}
		name := cleanName(hdr.Name)
		var keep *bytes.Buffer
		if readBodies[name] && hdr.Typeflag == tar.TypeReg && hdr.Size <= maxBody {
			keep = &bytes.Buffer{}
			if _, err := io.Copy(keep, tr); err != nil {
				return inv, err
			}
		}
		inv.add(name, hdr, keep)
	}
}

func (inv Inventory) add(name string, hdr *tar.Header, body *bytes.Buffer) {
	if name == "" {
		return
	}
	inv.Entries[name] = Entry{Type: hdr.Typeflag, Linkname: hdr.Linkname, Mode: hdr.Mode, Size: hdr.Size}
	if body != nil {
		inv.Bodies[name] = body.Bytes()
	}
}

func cleanName(name string) string {
	name = strings.TrimPrefix(name, "./")
	name = strings.Trim(name, "/")
	if name == "" || name == "." {
		return ""
	}
	return path.Clean(name)
}

// Finding is one thing wrong with a root filesystem.
type Finding struct {
	Path    string
	Problem string
}

func (f Finding) String() string { return f.Path + ": " + f.Problem }

// Forbidden lists what a published base or a Machine image must not carry: anything that would make two
// Machines share an identity (machine ID, SSH host keys, a cloud-init instance or seed), a login that would
// conflict with the Launch Project's login user, and anything of a Launch (agents, T3, mise tools, credentials,
// sessions, a checkout). It applies to a whole rootfs and to each layer of a Docker image alike.
func (inv Inventory) Forbidden() []Finding {
	var out []Finding
	bad := func(p, problem string) { out = append(out, Finding{Path: p, Problem: problem}) }
	for _, p := range inv.sortedPaths() {
		e := inv.Entries[p]
		base := path.Base(p)
		dir := e.Type == tar.TypeDir
		whiteout := strings.HasPrefix(base, ".wh.")
		if whiteout {
			continue
		}
		switch {
		case p == ".dockerenv":
			bad(p, "Docker's container marker: systemd and cloud-init would take the Machine for a Docker container")
		case strings.HasPrefix(p, "etc/ssh/ssh_host_"):
			bad(p, "an SSH host key: every Machine from the image would share it")
		case strings.HasPrefix(p, "var/lib/cloud/") && !dir:
			bad(p, "cloud-init state: a Machine would take it for an instance that already ran")
		case strings.HasPrefix(p, "home/"):
			bad(p, "a home directory: cloud-init makes the login user and its home")
		case hasComponent(p, ".git"):
			bad(p, "Git metadata: a checkout belongs to a Launch, after boot")
		case hasComponent(p, ".claude", ".codex", ".gemini", ".t3", ".kitchen-setup", ".antigravity"):
			bad(p, "agent, T3 or Launch state: installed per Launch, after boot")
		case strings.Contains(p, ".local/share/mise") || strings.Contains(p, ".config/mise"):
			bad(p, "mise tools: the tool bundle is installed after boot")
		case base == ".git-credentials" || base == ".netrc" || base == ".bash_history" ||
			strings.HasSuffix(p, ".config/gh/hosts.yml") || strings.HasSuffix(p, ".docker/config.json") ||
			strings.HasPrefix(p, "root/.ssh/") && !dir:
			bad(p, "a credential or session")
		}
		if !dir {
			switch p {
			case "usr/local/bin/claude", "usr/local/bin/codex", "usr/local/bin/agy", "usr/local/bin/t3", "usr/local/bin/mise", "usr/local/bin/sc":
				bad(p, "a Launch tool: installed per Launch, after boot")
			}
		}
	}
	if body, ok := inv.Bodies["etc/machine-id"]; ok {
		if id := strings.TrimSpace(string(body)); id != "" && id != "uninitialized" {
			bad("etc/machine-id", "a machine ID: every Machine from the image would share it")
		}
	}
	if e, ok := inv.Entries["var/lib/dbus/machine-id"]; ok && e.Type == tar.TypeReg && strings.TrimSpace(string(inv.Bodies["var/lib/dbus/machine-id"])) != "" {
		bad("var/lib/dbus/machine-id", "a D-Bus machine ID: every Machine from the image would share it")
	}
	for _, login := range inv.Logins() {
		bad("etc/passwd", "a precreated login "+login+": the Launch Project's login user may conflict with it")
	}
	return out
}

// Logins lists the users of etc/passwd with a uid of 1000 or more, apart from nobody: the logins a person would
// use. The stock cloud image has none.
func (inv Inventory) Logins() []string {
	var out []string
	sc := bufio.NewScanner(bytes.NewReader(inv.Bodies["etc/passwd"]))
	for sc.Scan() {
		fields := strings.Split(sc.Text(), ":")
		if len(fields) < 3 {
			continue
		}
		uid, err := strconv.Atoi(fields[2])
		if err == nil && uid >= 1000 && uid != 65534 {
			out = append(out, fields[0])
		}
	}
	return out
}

// BaseRequired is what the Kitchen base must hold for a Machine to boot, be provisioned and run box.sh: systemd
// as init with udev and networkd, cloud-init with netplan, sshd and sudo, Docker Engine with Compose, and the
// slow packages of box.sh's tools step. Paths are those of Ubuntu's merged /usr.
var BaseRequired = []string{
	"usr/sbin/init",
	"usr/lib/systemd/systemd",
	"usr/bin/udevadm",
	"usr/bin/cloud-init",
	"usr/sbin/netplan",
	"usr/sbin/sshd",
	"usr/bin/sudo",
	"usr/bin/docker",
	"usr/bin/dockerd",
	"usr/libexec/docker/cli-plugins/docker-compose",
	"usr/bin/git",
	"usr/bin/curl",
	"usr/bin/gpg",
	"usr/bin/python3",
	"usr/bin/make",
	"usr/bin/gcc",
	"usr/bin/jq",
	"usr/bin/file",
	"usr/bin/tmux",
	"usr/bin/unzip",
	"usr/bin/xz",
	"usr/bin/zstd",
	"usr/bin/rg",
	"usr/bin/sqlite3",
	"usr/bin/setfacl",
	"usr/bin/less",
	"usr/bin/incus",
	"etc/systemd/system/multi-user.target.wants/systemd-networkd.service",
	"etc/systemd/system/multi-user.target.wants/docker.service",
	"etc/docker/daemon.json",
	"etc/ssh/sshd_config.d/10-kitchen-box.conf",
}

// Missing lists the required paths the rootfs lacks, and /etc/resolv.conf when it is not the stub link.
func (inv Inventory) Missing(required []string) []Finding {
	var out []Finding
	for _, p := range required {
		if _, ok := inv.Entries[p]; !ok {
			out = append(out, Finding{Path: p, Problem: "missing"})
		}
	}
	if e := inv.Entries["etc/resolv.conf"]; e.Type != tar.TypeSymlink || e.Linkname != StubResolvConf {
		out = append(out, Finding{Path: "etc/resolv.conf", Problem: "not a link to " + StubResolvConf})
	}
	return out
}

func (inv Inventory) sortedPaths() []string {
	out := make([]string, 0, len(inv.Entries))
	for p := range inv.Entries {
		out = append(out, p)
	}
	sort.Strings(out)
	return out
}

func hasComponent(p string, names ...string) bool {
	for _, c := range strings.Split(p, "/") {
		for _, n := range names {
			if c == n {
				return true
			}
		}
	}
	return false
}

// MachineRequired is what any Machine image must hold to boot and be provisioned: systemd as init, cloud-init to
// make the login user, sshd and sudo. A repository's image derives from the Kitchen base, so a missing one means
// the Dockerfile removed it or did not start FROM the base.
var MachineRequired = []string{
	"usr/sbin/init",
	"usr/lib/systemd/systemd",
	"usr/bin/cloud-init",
	"usr/sbin/sshd",
	"usr/bin/sudo",
}

// OSRelease reads ID and VERSION_CODENAME of the rootfs's os-release, for the image's os and release properties.
func (inv Inventory) OSRelease() (id, codename string) {
	body := inv.Bodies["etc/os-release"]
	if len(body) == 0 {
		body = inv.Bodies["usr/lib/os-release"]
	}
	sc := bufio.NewScanner(bytes.NewReader(body))
	for sc.Scan() {
		key, value, ok := strings.Cut(sc.Text(), "=")
		if !ok {
			continue
		}
		value = strings.Trim(value, `"'`)
		switch key {
		case "ID":
			id = value
		case "VERSION_CODENAME":
			codename = value
		}
	}
	return id, codename
}
