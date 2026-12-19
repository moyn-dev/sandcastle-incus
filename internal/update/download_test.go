package update

import (
	"archive/tar"
	"archive/zip"
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"fmt"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"
)

func TestAssetName(t *testing.T) {
	if got := AssetName("linux", "amd64"); got != "sandcastle-linux-amd64.tar.gz" {
		t.Fatalf("AssetName = %q", got)
	}
	if got := AssetName("darwin", "arm64"); got != "sandcastle-darwin-arm64.tar.gz" {
		t.Fatalf("AssetName = %q", got)
	}
}

func TestParseChecksums(t *testing.T) {
	data := []byte(`8b634263cd39e4582f997ff5309576b64bb50f3afff58c1abe07ad93396a6606  sandcastle-darwin-amd64.tar.gz
0c47c95fe30ce68f8edc5790bf6a54d7a0ac2b2255620aacc601c9d993797830  sandcastle-linux-amd64.tar.gz
`)
	sums := ParseChecksums(data)
	if got := sums["sandcastle-linux-amd64.tar.gz"]; got != "0c47c95fe30ce68f8edc5790bf6a54d7a0ac2b2255620aacc601c9d993797830" {
		t.Fatalf("linux sum = %q", got)
	}
	if len(sums) != 2 {
		t.Fatalf("expected 2 entries, got %d", len(sums))
	}
}

func tarGzWithBinary(t *testing.T, name string, content []byte) []byte {
	t.Helper()
	var buf bytes.Buffer
	gz := gzip.NewWriter(&buf)
	tw := tar.NewWriter(gz)
	if err := tw.WriteHeader(&tar.Header{Name: name, Mode: 0o755, Size: int64(len(content))}); err != nil {
		t.Fatal(err)
	}
	if _, err := tw.Write(content); err != nil {
		t.Fatal(err)
	}
	if err := tw.Close(); err != nil {
		t.Fatal(err)
	}
	if err := gz.Close(); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

func TestFetchBinaryVerifiesChecksumAndExtracts(t *testing.T) {
	binary := []byte("#!fake-sandcastle-binary")
	archive := tarGzWithBinary(t, "sandcastle", binary)
	sum := sha256.Sum256(archive)

	mux := http.NewServeMux()
	mux.HandleFunc("/dl/sandcastle-linux-amd64.tar.gz", func(w http.ResponseWriter, r *http.Request) {
		w.Write(archive)
	})
	mux.HandleFunc("/dl/checksums.txt", func(w http.ResponseWriter, r *http.Request) {
		fmt.Fprintf(w, "%x  sandcastle-linux-amd64.tar.gz\n", sum)
	})
	server := httptest.NewServer(mux)
	defer server.Close()

	rel := Release{
		TagName: "v0.2.0",
		Assets: []Asset{
			{Name: "sandcastle-linux-amd64.tar.gz", BrowserDownloadURL: server.URL + "/dl/sandcastle-linux-amd64.tar.gz"},
			{Name: "checksums.txt", BrowserDownloadURL: server.URL + "/dl/checksums.txt"},
		},
	}
	checker := &Checker{}
	got, err := checker.FetchBinary(t.Context(), rel, "linux", "amd64")
	if err != nil {
		t.Fatalf("FetchBinary: %v", err)
	}
	if !bytes.Equal(got, binary) {
		t.Fatalf("extracted binary mismatch")
	}
}

func TestFetchBinaryRejectsChecksumMismatch(t *testing.T) {
	archive := tarGzWithBinary(t, "sandcastle", []byte("real"))
	mux := http.NewServeMux()
	mux.HandleFunc("/dl/sandcastle-linux-amd64.tar.gz", func(w http.ResponseWriter, r *http.Request) {
		w.Write(archive)
	})
	mux.HandleFunc("/dl/checksums.txt", func(w http.ResponseWriter, r *http.Request) {
		fmt.Fprintln(w, "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef  sandcastle-linux-amd64.tar.gz")
	})
	server := httptest.NewServer(mux)
	defer server.Close()

	rel := Release{
		TagName: "v0.2.0",
		Assets: []Asset{
			{Name: "sandcastle-linux-amd64.tar.gz", BrowserDownloadURL: server.URL + "/dl/sandcastle-linux-amd64.tar.gz"},
			{Name: "checksums.txt", BrowserDownloadURL: server.URL + "/dl/checksums.txt"},
		},
	}
	checker := &Checker{}
	if _, err := checker.FetchBinary(t.Context(), rel, "linux", "amd64"); err == nil {
		t.Fatal("expected checksum mismatch error")
	}
}

func TestFetchBinaryMissingAsset(t *testing.T) {
	checker := &Checker{}
	rel := Release{TagName: "v0.2.0"}
	if _, err := checker.FetchBinary(t.Context(), rel, "plan9", "386"); err == nil {
		t.Fatal("expected missing-asset error")
	}
}

func TestFetchKitchenBinaryVerifiesChecksumAndExtracts(t *testing.T) {
	binary := []byte("#!fake-kitchen-binary")
	archive := tarGzWithBinary(t, "kitchen", binary)
	sum := sha256.Sum256(archive)
	served := archive

	mux := http.NewServeMux()
	mux.HandleFunc("/dl/kitchen-linux-arm64.tar.gz", func(w http.ResponseWriter, r *http.Request) {
		w.Write(served)
	})
	mux.HandleFunc("/dl/checksums.txt", func(w http.ResponseWriter, r *http.Request) {
		fmt.Fprintf(w, "%x  kitchen-linux-arm64.tar.gz\n", sum)
	})
	server := httptest.NewServer(mux)
	defer server.Close()

	rel := Release{
		TagName: "v0.30.0",
		Assets: []Asset{
			{Name: "kitchen-linux-arm64.tar.gz", BrowserDownloadURL: server.URL + "/dl/kitchen-linux-arm64.tar.gz"},
			{Name: "checksums.txt", BrowserDownloadURL: server.URL + "/dl/checksums.txt"},
		},
	}
	checker := &Checker{}
	got, err := checker.FetchKitchenBinary(t.Context(), rel, "arm64")
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got, binary) {
		t.Fatalf("FetchKitchenBinary = %q, want the kitchen binary", got)
	}

	if _, err := checker.FetchKitchenBinary(t.Context(), rel, "amd64"); err == nil {
		t.Fatal("a release without the amd64 Kitchen asset must be an error")
	}

	served = tarGzWithBinary(t, "kitchen", []byte("tampered"))
	if _, err := checker.FetchKitchenBinary(t.Context(), rel, "arm64"); err == nil {
		t.Fatal("an archive that does not match checksums.txt must be refused")
	}
}

func zipWith(t *testing.T, files map[string][]byte) []byte {
	t.Helper()
	var buf bytes.Buffer
	w := zip.NewWriter(&buf)
	for name, content := range files {
		f, err := w.Create(name)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := f.Write(content); err != nil {
			t.Fatal(err)
		}
	}
	if err := w.Close(); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

func TestFetchPinnedZipChecksTheSumAndTakesTheMember(t *testing.T) {
	archive := zipWith(t, map[string][]byte{"op": []byte("#!fake-op"), "op.sig": []byte("signature")})
	sum := sha256.Sum256(archive)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { w.Write(archive) }))
	defer server.Close()
	checker := &Checker{}

	got, err := checker.fetchPinnedZip(t.Context(), server.URL+"/op.zip", fmt.Sprintf("%x", sum), "op")
	if err != nil || string(got) != "#!fake-op" {
		t.Fatalf("got %q, %v; want the op binary", got, err)
	}
	if _, err := checker.fetchPinnedZip(t.Context(), server.URL+"/op.zip", strings.Repeat("0", 64), "op"); err == nil || !strings.Contains(err.Error(), "checksum mismatch") {
		t.Fatalf("a zip that is not the pinned one must be refused, got %v", err)
	}
	if _, err := checker.fetchPinnedZip(t.Context(), server.URL+"/op.zip", fmt.Sprintf("%x", sum), "kitchen"); err == nil {
		t.Fatal("a zip without the member must be refused")
	}
}

// The operator's machine asks 1Password's cache for the pinned version's zip
// of the Machine's architecture, and takes it only with the pinned sum.
func TestFetchOnePasswordCLIAsksForThePinnedZip(t *testing.T) {
	var asked []string
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		asked = append(asked, r.URL.Path)
		w.Write(zipWith(t, map[string][]byte{"op": []byte("not 1Password's")}))
	}))
	defer server.Close()
	checker := &Checker{OnePasswordBaseURL: server.URL}

	_, err := checker.FetchOnePasswordCLI(t.Context(), "arm64")

	if err == nil || !strings.Contains(err.Error(), "checksum mismatch") {
		t.Fatalf("a zip without the pinned sum must be refused, got %v", err)
	}
	if want := []string{"/dist/1P/op2/pkg/v2.43.0/op_linux_arm64_v2.43.0.zip"}; !slices.Equal(asked, want) {
		t.Fatalf("asked %v, want %v", asked, want)
	}
	if _, err := checker.FetchOnePasswordCLI(t.Context(), "riscv64"); err == nil || len(asked) != 1 {
		t.Fatalf("an architecture without a pin must be refused before a download: %v, asked %v", err, asked)
	}
}

// The registry deploy asks zot's release for the pinned version's minimal
// binary of the Machine's architecture, and takes it only with the pinned sum.
func TestFetchZotAsksForThePinnedMinimalBinary(t *testing.T) {
	var asked []string
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		asked = append(asked, r.URL.Path)
		w.Write([]byte("not zot"))
	}))
	defer server.Close()
	checker := &Checker{ZotBaseURL: server.URL}

	_, err := checker.FetchZot(t.Context(), "amd64")

	if err == nil || !strings.Contains(err.Error(), "checksum mismatch") {
		t.Fatalf("a binary without the pinned sum must be refused, got %v", err)
	}
	if want := []string{"/v2.1.24/zot-linux-amd64-minimal"}; !slices.Equal(asked, want) {
		t.Fatalf("asked %v, want %v", asked, want)
	}
	if _, err := checker.FetchZot(t.Context(), "riscv64"); err == nil || len(asked) != 1 {
		t.Fatalf("an architecture without a pin must be refused before a download: %v, asked %v", err, asked)
	}
}
