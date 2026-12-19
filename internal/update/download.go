package update

import (
	"archive/tar"
	"archive/zip"
	"bufio"
	"bytes"
	"compress/gzip"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io"
	"net/http"
	"strings"
	"time"
)

// binaryName is the single file inside every release tarball.
const binaryName = "sandcastle"

// checksumsAsset is GoReleaser's unified SHA-256 manifest asset.
const checksumsAsset = "checksums.txt"

// maxBinarySize caps download/extract sizes as a sanity bound (the real
// tarballs are ~10MB).
const maxBinarySize = 512 << 20

// AssetName returns the release tarball name for a platform, matching the
// GoReleaser name_template sandcastle-{{ .Os }}-{{ .Arch }}.
func AssetName(goos, goarch string) string {
	return fmt.Sprintf("sandcastle-%s-%s.tar.gz", goos, goarch)
}

// ParseChecksums parses sha256sum-format output (checksums.txt) into a
// map of file name → lowercase hex digest. Malformed lines are skipped.
func ParseChecksums(data []byte) map[string]string {
	sums := make(map[string]string)
	scanner := bufio.NewScanner(bytes.NewReader(data))
	for scanner.Scan() {
		fields := strings.Fields(scanner.Text())
		if len(fields) != 2 {
			continue
		}
		sums[strings.TrimPrefix(fields[1], "*")] = strings.ToLower(fields[0])
	}
	return sums
}

// kitchenBinaryName is the single file inside a Kitchen release tarball.
const kitchenBinaryName = "kitchen"

// KitchenAssetName returns the Kitchen's release tarball name. The Kitchen is
// built for Linux only (the release workflow's `kitchen` job).
func KitchenAssetName(goarch string) string {
	return fmt.Sprintf("kitchen-linux-%s.tar.gz", goarch)
}

// FetchBinary downloads the platform tarball for the release, verifies its
// SHA-256 against the release's checksums.txt, and returns the extracted
// sandcastle binary.
func (c *Checker) FetchBinary(ctx context.Context, rel Release, goos, goarch string) ([]byte, error) {
	return c.fetchAsset(ctx, rel, AssetName(goos, goarch), binaryName)
}

// FetchKitchenBinary is FetchBinary for the Kitchen: the same checksums.txt
// lists its tarballs.
func (c *Checker) FetchKitchenBinary(ctx context.Context, rel Release, goarch string) ([]byte, error) {
	return c.fetchAsset(ctx, rel, KitchenAssetName(goarch), kitchenBinaryName)
}

func (c *Checker) fetchAsset(ctx context.Context, rel Release, asset, member string) ([]byte, error) {
	assetURL, ok := rel.AssetURL(asset)
	if !ok {
		return nil, fmt.Errorf("release %s has no asset %s", rel.TagName, asset)
	}
	sumsURL, ok := rel.AssetURL(checksumsAsset)
	if !ok {
		return nil, fmt.Errorf("release %s has no %s", rel.TagName, checksumsAsset)
	}

	sumsData, err := c.download(ctx, sumsURL)
	if err != nil {
		return nil, fmt.Errorf("download %s: %w", checksumsAsset, err)
	}
	want, ok := ParseChecksums(sumsData)[asset]
	if !ok {
		return nil, fmt.Errorf("%s has no entry for %s", checksumsAsset, asset)
	}

	archive, err := c.download(ctx, assetURL)
	if err != nil {
		return nil, fmt.Errorf("download %s: %w", asset, err)
	}
	got := sha256.Sum256(archive)
	if hex.EncodeToString(got[:]) != want {
		return nil, fmt.Errorf("checksum mismatch for %s: got %x, want %s", asset, got, want)
	}
	return extractBinary(archive, member)
}

// downloadTimeout bounds one asset download. The API client's 30 s is far too
// short for a ~40 MB tarball on a slow link (seen live: "context deadline
// exceeded while reading body"); ctx still cancels earlier if the caller does.
const downloadTimeout = 15 * time.Minute

// downloadRetries / downloadRetryDelay cover GitHub's release CDN answering
// 5xx (seen: 504 for minutes) for assets a release just published, while
// the same asset is already listed as uploaded. Retry a few times before
// giving up; a 4xx is final.
const (
	downloadRetries    = 6
	downloadRetryDelay = 10 * time.Second
)

func (c *Checker) download(ctx context.Context, url string) ([]byte, error) {
	ctx, cancel := context.WithTimeout(ctx, downloadTimeout)
	defer cancel()
	client := *c.client()
	client.Timeout = 0 // the context above is the deadline
	var lastErr error
	for attempt := 0; attempt <= downloadRetries; attempt++ {
		if attempt > 0 {
			select {
			case <-ctx.Done():
				return nil, lastErr
			case <-time.After(c.retryDelay()):
			}
		}
		req, err := http.NewRequestWithContext(ctx, http.MethodGet, url, nil)
		if err != nil {
			return nil, err
		}
		resp, err := client.Do(req)
		if err != nil {
			lastErr = err
			continue
		}
		if resp.StatusCode >= 500 {
			resp.Body.Close()
			lastErr = fmt.Errorf("unexpected status %s (a release's assets can lag on GitHub's download CDN for a few minutes)", resp.Status)
			continue
		}
		if resp.StatusCode != http.StatusOK {
			resp.Body.Close()
			return nil, fmt.Errorf("unexpected status %s", resp.Status)
		}
		data, err := io.ReadAll(io.LimitReader(resp.Body, maxBinarySize))
		resp.Body.Close()
		if err != nil {
			lastErr = err
			continue
		}
		return data, nil
	}
	return nil, lastErr
}

// retryDelay is downloadRetryDelay unless a test shortens it.
func (c *Checker) retryDelay() time.Duration {
	if c.RetryDelay > 0 {
		return c.RetryDelay
	}
	return downloadRetryDelay
}

// OnePasswordCLIVersion is the 1Password CLI a Kitchen that reads 1Password
// runs (kitchen ADR-0002 decision 8).
const OnePasswordCLIVersion = "2.43.0"

// onePasswordCLISums are the SHA-256 sums of 1Password's zips of `op`, by
// architecture. Both zips were checked against 1Password's signature
// (code signing key 3FEF 9748 469A DBE1 5DA7 CA80 AC2D 6274 2012 EA22) on
// 2026-12-14. A new version needs new sums.
var onePasswordCLISums = map[string]string{
	"amd64": "bf8618bc435d44f024459f31c7e6c55f7497dcc4f05caf0168c59edd1facc751",
	"arm64": "1c346b87679da8e9457a0a2895501c5a3b9289f00f3bfdfdfdffd485eddf9857",
}

const defaultOnePasswordBaseURL = "https://cache.agilebits.com"

// FetchOnePasswordCLI downloads 1Password's zip of `op` for linux/goarch,
// checks it against the pinned SHA-256 and returns the `op` binary in it.
func (c *Checker) FetchOnePasswordCLI(ctx context.Context, goarch string) ([]byte, error) {
	want, ok := onePasswordCLISums[goarch]
	if !ok {
		return nil, fmt.Errorf("there is no pinned 1Password CLI for linux/%s", goarch)
	}
	base := c.OnePasswordBaseURL
	if base == "" {
		base = defaultOnePasswordBaseURL
	}
	url := fmt.Sprintf("%s/dist/1P/op2/pkg/v%s/op_linux_%s_v%s.zip", base, OnePasswordCLIVersion, goarch, OnePasswordCLIVersion)
	return c.fetchPinnedZip(ctx, url, want, "op")
}

// ZotVersion is the zot release the install's OCI registry runs (ADR-0041).
const ZotVersion = "v2.1.24"

// zotSums are the SHA-256 sums of zot's minimal Linux binaries, by
// architecture, as published in the release's checksums.sha256.txt and
// checked against a download on 2026-12-19. A new version needs new sums.
var zotSums = map[string]string{
	"amd64": "915187d7bb0d122985e5225e06d652d2b6f995b45a18082e3da6f8f6a53fcc3b",
	"arm64": "6cc1c498f04738ce36477a766cc10c6ceb91f643a94b8ad72e5723706d2962da",
}

const defaultZotBaseURL = "https://github.com/project-zot/zot/releases/download"

// FetchZot downloads zot's minimal binary for linux/goarch and checks it
// against the pinned SHA-256.
func (c *Checker) FetchZot(ctx context.Context, goarch string) ([]byte, error) {
	want, ok := zotSums[goarch]
	if !ok {
		return nil, fmt.Errorf("there is no pinned zot for linux/%s", goarch)
	}
	base := c.ZotBaseURL
	if base == "" {
		base = defaultZotBaseURL
	}
	url := fmt.Sprintf("%s/%s/zot-linux-%s-minimal", base, ZotVersion, goarch)
	binary, err := c.download(ctx, url)
	if err != nil {
		return nil, fmt.Errorf("download %s: %w", url, err)
	}
	got := sha256.Sum256(binary)
	if hex.EncodeToString(got[:]) != want {
		return nil, fmt.Errorf("checksum mismatch for %s: got %x, want %s", url, got, want)
	}
	return binary, nil
}

func (c *Checker) fetchPinnedZip(ctx context.Context, url, want, member string) ([]byte, error) {
	archive, err := c.download(ctx, url)
	if err != nil {
		return nil, fmt.Errorf("download %s: %w", url, err)
	}
	got := sha256.Sum256(archive)
	if hex.EncodeToString(got[:]) != want {
		return nil, fmt.Errorf("checksum mismatch for %s: got %x, want %s", url, got, want)
	}
	files, err := zip.NewReader(bytes.NewReader(archive), int64(len(archive)))
	if err != nil {
		return nil, fmt.Errorf("open %s: %w", url, err)
	}
	for _, f := range files.File {
		if f.Name != member || !f.Mode().IsRegular() {
			continue
		}
		content, err := f.Open()
		if err != nil {
			return nil, fmt.Errorf("read %s in %s: %w", member, url, err)
		}
		defer content.Close()
		return io.ReadAll(io.LimitReader(content, maxBinarySize))
	}
	return nil, fmt.Errorf("%s has no %s", url, member)
}

func extractBinary(archive []byte, member string) ([]byte, error) {
	gz, err := gzip.NewReader(bytes.NewReader(archive))
	if err != nil {
		return nil, fmt.Errorf("open tarball: %w", err)
	}
	defer gz.Close()
	tr := tar.NewReader(gz)
	for {
		hdr, err := tr.Next()
		if err == io.EOF {
			return nil, fmt.Errorf("tarball has no %s binary", member)
		}
		if err != nil {
			return nil, fmt.Errorf("read tarball: %w", err)
		}
		if hdr.Typeflag == tar.TypeReg && strings.TrimPrefix(hdr.Name, "./") == member {
			return io.ReadAll(io.LimitReader(tr, maxBinarySize))
		}
	}
}
