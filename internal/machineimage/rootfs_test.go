package machineimage

import (
	"archive/tar"
	"bytes"
	"strings"
	"testing"
)

type file struct {
	name, body, link string
	typ              byte
}

func tarOf(t *testing.T, files ...file) []byte {
	t.Helper()
	var buf bytes.Buffer
	tw := tar.NewWriter(&buf)
	for _, f := range files {
		typ := f.typ
		if typ == 0 {
			typ = tar.TypeReg
		}
		hdr := &tar.Header{Name: f.name, Typeflag: typ, Linkname: f.link, Mode: 0o644}
		if typ == tar.TypeReg {
			hdr.Size = int64(len(f.body))
		}
		if err := tw.WriteHeader(hdr); err != nil {
			t.Fatal(err)
		}
		if typ == tar.TypeReg {
			_, _ = tw.Write([]byte(f.body))
		}
	}
	if err := tw.Close(); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

func paths(fs []Finding) string {
	var out []string
	for _, f := range fs {
		out = append(out, f.Path)
	}
	return strings.Join(out, " ")
}

func TestNormalizeDropsDockerMarkerAndLinksResolvConfToTheStub(t *testing.T) {
	export := tarOf(t,
		file{name: ".dockerenv"},
		file{name: "etc/", typ: tar.TypeDir},
		file{name: "etc/resolv.conf", body: "nameserver 10.0.0.1\n"},
		file{name: "etc/hostname", body: "build\n"},
		file{name: "usr/bin/hello", body: "\x7fELF"},
	)
	var out bytes.Buffer
	if _, err := Normalize(bytes.NewReader(export), &out); err != nil {
		t.Fatal(err)
	}
	inv, err := Read(&out)
	if err != nil {
		t.Fatal(err)
	}
	if _, ok := inv.Entries[".dockerenv"]; ok {
		t.Error("/.dockerenv survived")
	}
	if e := inv.Entries["etc/resolv.conf"]; e.Type != tar.TypeSymlink || e.Linkname != StubResolvConf {
		t.Errorf("resolv.conf: %+v", e)
	}
	if e := inv.Entries["usr/bin/hello"]; e.Type != tar.TypeReg || e.Size != 4 {
		t.Errorf("an ordinary file changed: %+v", e)
	}
}

func TestForbiddenFindsEveryIdentityAndLaunchArtifact(t *testing.T) {
	inv, err := Read(bytes.NewReader(tarOf(t,
		file{name: ".dockerenv"},
		file{name: "etc/machine-id", body: "0123456789abcdef0123456789abcdef\n"},
		file{name: "var/lib/dbus/machine-id", body: "0123456789abcdef0123456789abcdef\n"},
		file{name: "etc/ssh/ssh_host_ed25519_key", body: "k"},
		file{name: "var/lib/cloud/instance", typ: tar.TypeSymlink, link: "instances/x"},
		file{name: "var/lib/cloud/seed/nocloud-net/user-data", body: "#cloud-config"},
		file{name: "home/ubuntu/.bashrc", body: ""},
		file{name: "etc/passwd", body: "root:x:0:0::/root:/bin/bash\nubuntu:x:1000:1000::/home/ubuntu:/bin/bash\nnobody:x:65534:65534::/nonexistent:/usr/sbin/nologin\n"},
		file{name: "srv/app/.git/HEAD", body: "ref"},
		file{name: "root/.claude/settings.json", body: "{}"},
		file{name: "root/.local/share/mise/installs/node", typ: tar.TypeDir},
		file{name: "root/.git-credentials", body: "https://x:y@github.com"},
		file{name: "root/.docker/config.json", body: "{}"},
		file{name: "root/.ssh/authorized_keys", body: "ssh-ed25519 A"},
		file{name: "usr/local/bin/t3", body: "#!"},
	)))
	if err != nil {
		t.Fatal(err)
	}
	got := paths(inv.Forbidden())
	for _, want := range []string{".dockerenv", "etc/machine-id", "var/lib/dbus/machine-id", "etc/ssh/ssh_host_ed25519_key",
		"var/lib/cloud/instance", "var/lib/cloud/seed/nocloud-net/user-data", "home/ubuntu/.bashrc", "etc/passwd",
		"srv/app/.git/HEAD", "root/.claude/settings.json", "root/.local/share/mise/installs/node", "root/.git-credentials",
		"root/.docker/config.json", "root/.ssh/authorized_keys", "usr/local/bin/t3"} {
		if !strings.Contains(" "+got+" ", " "+want+" ") {
			t.Errorf("not forbidden: %s (found: %s)", want, got)
		}
	}
}

func TestACleanRootfsHasNothingForbidden(t *testing.T) {
	inv, err := Read(bytes.NewReader(tarOf(t,
		file{name: "etc/machine-id", body: "uninitialized\n"},
		file{name: "etc/passwd", body: "root:x:0:0::/root:/bin/bash\nnobody:x:65534:65534::/nonexistent:/usr/sbin/nologin\n"},
		file{name: "etc/ssh/sshd_config", body: ""},
		file{name: "var/lib/cloud/", typ: tar.TypeDir},
		file{name: "home/", typ: tar.TypeDir},
		file{name: "usr/share/git-core/templates/hooks/pre-commit.sample", body: ""},
		file{name: "etc/.wh.ssh_host_rsa_key", body: ""},
	)))
	if err != nil {
		t.Fatal(err)
	}
	if f := inv.Forbidden(); len(f) != 0 {
		t.Fatalf("want nothing forbidden, got %v", f)
	}
}

func TestMissingNamesWhatTheBaseLacks(t *testing.T) {
	inv, err := Read(bytes.NewReader(tarOf(t,
		file{name: "usr/sbin/init", typ: tar.TypeSymlink, link: "../lib/systemd/systemd"},
		file{name: "etc/resolv.conf", body: "nameserver 1.1.1.1"},
	)))
	if err != nil {
		t.Fatal(err)
	}
	got := " " + paths(inv.Missing([]string{"usr/sbin/init", "usr/bin/cloud-init"})) + " "
	if strings.Contains(got, " usr/sbin/init ") || !strings.Contains(got, " usr/bin/cloud-init ") || !strings.Contains(got, " etc/resolv.conf ") {
		t.Fatalf("missing: %s", got)
	}
}

func TestNormalizeMachineResetsTheIdentityABuildLeaves(t *testing.T) {
	export := tarOf(t,
		file{name: "etc/machine-id", body: "0123456789abcdef0123456789abcdef\n"},
		file{name: "var/lib/dbus/machine-id", body: "0123456789abcdef0123456789abcdef\n"},
		file{name: "etc/ssh/ssh_host_ed25519_key", body: "key"},
		file{name: "var/lib/cloud/", typ: tar.TypeDir},
		file{name: "var/lib/cloud/instance", typ: tar.TypeSymlink, link: "instances/x"},
		file{name: "usr/bin/hello", body: "\x7fELF"},
	)
	var out bytes.Buffer
	inv, err := NormalizeMachine(bytes.NewReader(export), &out)
	if err != nil {
		t.Fatal(err)
	}
	if f := inv.Forbidden(); len(f) != 0 {
		t.Fatalf("forbidden after the reset: %v", f)
	}
	written, err := Read(bytes.NewReader(out.Bytes()))
	if err != nil {
		t.Fatal(err)
	}
	if got := string(written.Bodies["etc/machine-id"]); got != "uninitialized\n" {
		t.Fatalf("machine-id = %q", got)
	}
	for _, gone := range []string{"var/lib/dbus/machine-id", "etc/ssh/ssh_host_ed25519_key", "var/lib/cloud/instance"} {
		if _, ok := written.Entries[gone]; ok {
			t.Fatalf("%s survived", gone)
		}
	}
	if _, ok := written.Entries["usr/bin/hello"]; !ok {
		t.Fatal("an ordinary file was dropped")
	}
	// Normalize, the Kitchen base's proof, keeps them so its check still sees them.
	inv, err = Normalize(bytes.NewReader(export), &bytes.Buffer{})
	if err != nil {
		t.Fatal(err)
	}
	if got := paths(inv.Forbidden()); !strings.Contains(got, "etc/machine-id") {
		t.Fatalf("Normalize forbidden = %q", got)
	}
}
