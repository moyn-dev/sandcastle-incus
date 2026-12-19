package cli

import (
	"archive/tar"
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/klauspost/compress/zstd"
	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

type tarFile struct{ name, body string }

func exportTar(t *testing.T, files ...tarFile) []byte {
	t.Helper()
	var buf bytes.Buffer
	tw := tar.NewWriter(&buf)
	for _, f := range files {
		if err := tw.WriteHeader(&tar.Header{Name: f.name, Typeflag: tar.TypeReg, Mode: 0o644, Size: int64(len(f.body))}); err != nil {
			t.Fatal(err)
		}
		_, _ = tw.Write([]byte(f.body))
	}
	if err := tw.Close(); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

func bootableExport(t *testing.T, extra ...tarFile) []byte {
	files := []tarFile{
		{".dockerenv", ""},
		{"etc/os-release", "ID=ubuntu\nVERSION_CODENAME=resolute\n"},
		{"etc/resolv.conf", "nameserver 172.17.0.1\n"},
		{"etc/machine-id", "0123456789abcdef0123456789abcdef\n"},
		{"etc/ssh/ssh_host_ed25519_key", "key"},
		{"usr/sbin/init", "x"}, {"usr/lib/systemd/systemd", "x"}, {"usr/bin/cloud-init", "x"},
		{"usr/sbin/sshd", "x"}, {"usr/bin/sudo", "x"}, {"usr/bin/hello", "x"},
	}
	return exportTar(t, append(files, extra...)...)
}

func runImageCommand(t *testing.T, server incusx.TenantCreateServer, stdin io.Reader, args ...string) (string, error) {
	t.Helper()
	useLoginHomeForTest(t)
	var stdout, stderr bytes.Buffer
	root := NewRootCommand(commandConfig{
		stdout:        &stdout,
		stderr:        &stderr,
		adminConfig:   scconfig.Admin{Remote: "obelix", Tenant: "acme", Project: "default"},
		tenantStore:   tenant.MemoryStore{Projects: v2TenantProjects("acme", "10.61.0.0/24", "default", "kitchen")},
		tenantCreator: incusx.TenantCreator{Server: server},
	})
	root.SetIn(stdin)
	root.SetArgs(args)
	err := root.ExecuteContext(context.Background())
	return stdout.String(), err
}

func readTar(t *testing.T, r io.Reader) map[string]string {
	t.Helper()
	out := map[string]string{}
	tr := tar.NewReader(r)
	for {
		hdr, err := tr.Next()
		if err == io.EOF {
			return out
		}
		if err != nil {
			t.Fatal(err)
		}
		body, _ := io.ReadAll(tr)
		out[strings.TrimPrefix(hdr.Name, "./")] = string(body)
		if hdr.Typeflag == tar.TypeSymlink {
			out[hdr.Name] = "-> " + hdr.Linkname
		}
	}
}

func TestImageBuildPackageWritesASplitImageWithTheTemplatesAndANormalizedRootfs(t *testing.T) {
	dir := t.TempDir()
	out, err := runImageCommand(t, nil, bytes.NewReader(bootableExport(t)), "image", "build", "package", "--out", dir, "--arch", "arm64", "--json")
	if err != nil {
		t.Fatal(err)
	}
	var got PackagedImage
	if err := json.Unmarshal([]byte(out), &got); err != nil {
		t.Fatalf("not JSON: %v\n%s", err, out)
	}
	if got.Metadata != filepath.Join(dir, "metadata.tar") || got.Rootfs != filepath.Join(dir, "rootfs.tar.zst") || got.ContractVersion != 1 || len(got.SHA256) != 64 {
		t.Fatalf("printed %+v", got)
	}
	if fp, _ := incusx.SplitImageFingerprint(got.Metadata, got.Rootfs); fp != got.Fingerprint {
		t.Fatalf("fingerprint %s, the files hash to %s", got.Fingerprint, fp)
	}

	meta, _ := os.Open(got.Metadata)
	defer meta.Close()
	metadata := readTar(t, meta)
	for _, tpl := range []string{"hostname.tpl", "hosts.tpl", "cloud-init-meta-data.tpl", "cloud-init-network-config.tpl", "cloud-init-user-data.tpl", "cloud-init-vendor-data.tpl"} {
		if _, ok := metadata["templates/"+tpl]; !ok {
			t.Fatalf("metadata.tar lacks templates/%s: %v", tpl, metadata)
		}
	}
	for _, want := range []string{"architecture: aarch64", "os: ubuntu", "release: resolute", "/var/lib/cloud/seed/nocloud-net/user-data:"} {
		if !strings.Contains(metadata["metadata.yaml"], want) {
			t.Fatalf("metadata.yaml lacks %q:\n%s", want, metadata["metadata.yaml"])
		}
	}

	f, _ := os.Open(got.Rootfs)
	defer f.Close()
	dec, err := zstd.NewReader(f)
	if err != nil {
		t.Fatal(err)
	}
	defer dec.Close()
	rootfs := readTar(t, dec)
	if _, ok := rootfs[".dockerenv"]; ok {
		t.Fatal("the rootfs keeps .dockerenv")
	}
	if _, ok := rootfs["etc/ssh/ssh_host_ed25519_key"]; ok {
		t.Fatal("the rootfs keeps an SSH host key")
	}
	if rootfs["etc/machine-id"] != "uninitialized\n" || rootfs["etc/resolv.conf"] != "-> ../run/systemd/resolve/stub-resolv.conf" {
		t.Fatalf("rootfs: machine-id %q, resolv.conf %q", rootfs["etc/machine-id"], rootfs["etc/resolv.conf"])
	}
}

func TestImageBuildPackageRefusesForbiddenContentAndLeavesNoImage(t *testing.T) {
	for name, export := range map[string][]byte{
		"git":        bootableExport(t, tarFile{"srv/app/.git/config", "[core]"}),
		"credential": bootableExport(t, tarFile{"root/.git-credentials", "https://x:y@github.com"}),
		"agent":      bootableExport(t, tarFile{"root/.claude/settings.json", "{}"}),
		"no systemd": exportTar(t, tarFile{"usr/bin/hello", "x"}),
	} {
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			_, err := runImageCommand(t, nil, bytes.NewReader(export), "image", "build", "package", "--out", dir)
			if err == nil || !strings.Contains(err.Error(), "refusing the image") {
				t.Fatalf("err = %v, want a refusal", err)
			}
			if entries, _ := os.ReadDir(dir); len(entries) != 0 {
				t.Fatalf("a refused image left %v", entries)
			}
		})
	}
}

// importStore is the image store of one project that takes uploads.
type importStore struct {
	*imageAliasStore
	uploads int
}

func (s *importStore) CreateImage(post api.ImagesPost, args *incus.ImageCreateArgs) (incus.Operation, error) {
	if post.Public {
		return nil, api.StatusErrorf(http.StatusBadRequest, "an import must be private")
	}
	meta, _ := io.ReadAll(args.MetaFile)
	rootfs, _ := io.ReadAll(args.RootfsFile)
	s.uploads++
	s.images[sha256Hex(append(meta, rootfs...))] = true
	return doneOperation{}, nil
}

type importServer struct {
	incusx.TenantCreateServer
	store *importStore
}

func (s importServer) UseProject(name string) incusx.TenantResourceServer {
	s.store.project = name
	return s.store
}

func TestImageImportUploadsOnceThenReusesAndMovesTheAlias(t *testing.T) {
	dir := t.TempDir()
	if _, err := runImageCommand(t, nil, bytes.NewReader(bootableExport(t)), "image", "build", "package", "--out", dir); err != nil {
		t.Fatal(err)
	}
	fp, _ := incusx.SplitImageFingerprint(filepath.Join(dir, "metadata.tar"), filepath.Join(dir, "rootfs.tar.zst"))
	store := &importStore{imageAliasStore: newImageAliasStore()}
	server := importServer{store: store}

	// The alias exists at another image: the import moves it.
	importAs := func(alias string) incusx.ImportedImage {
		out, err := runImageCommand(t, server, nil, "image", "import", dir, "--alias", alias, "--project", "kitchen", "--json")
		if err != nil {
			t.Fatal(err)
		}
		var got incusx.ImportedImage
		if err := json.Unmarshal([]byte(out), &got); err != nil {
			t.Fatalf("not JSON: %v\n%s", err, out)
		}
		return got
	}
	first := importAs("kitchen-repo-acme-foo")
	if first != (incusx.ImportedImage{Fingerprint: fp, Alias: "kitchen-repo-acme-foo", Reused: false}) || store.uploads != 1 {
		t.Fatalf("first import %+v, %d uploads", first, store.uploads)
	}
	if store.project != "sc2-acme-kitchen" {
		t.Fatalf("imported into %q", store.project)
	}
	if got := store.aliases["kitchen-repo-acme-foo"]; got.Target != fp || store.deletedAlias {
		t.Fatalf("alias %+v, deleted %v: want moved in place to %s", got, store.deletedAlias, fp)
	}

	again := importAs("kitchen-repo-acme-bar")
	if !again.Reused || again.Fingerprint != fp || store.uploads != 1 {
		t.Fatalf("second import %+v, %d uploads: want reused, no upload", again, store.uploads)
	}
	if store.aliases["kitchen-repo-acme-bar"].Target != fp {
		t.Fatal("the second import made no alias")
	}
}

func sha256Hex(b []byte) string {
	sum := sha256.Sum256(b)
	return hex.EncodeToString(sum[:])
}
