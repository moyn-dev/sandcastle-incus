package kitchenbase

import (
	"bufio"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"

	"github.com/moyn-dev/sandcastle-incus/internal/machineimage"
)

// UpstreamFile is the file of images/kitchen-base that pins the upstream ubuntu image per platform, by the
// platform's own manifest digest: lines of "<platform> <reference>", # for comments.
const UpstreamFile = "upstream"

// Upstream reads the pinned upstream reference for a platform from dir/upstream.
func Upstream(dir string, p Platform) (string, error) {
	f, err := os.Open(filepath.Join(dir, UpstreamFile))
	if err != nil {
		return "", err
	}
	defer f.Close()
	sc := bufio.NewScanner(f)
	for sc.Scan() {
		line := strings.TrimSpace(sc.Text())
		if line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		fields := strings.Fields(line)
		if len(fields) != 2 {
			return "", fmt.Errorf("%s: %q is not \"<platform> <reference>\"", f.Name(), line)
		}
		lp, err := ParsePlatform(fields[0])
		if err != nil {
			return "", err
		}
		if lp == p {
			if !upstreamPattern.MatchString(fields[1]) {
				return "", fmt.Errorf("%s: %s is not pinned by digest", f.Name(), fields[1])
			}
			return fields[1], nil
		}
	}
	if err := sc.Err(); err != nil {
		return "", err
	}
	return "", fmt.Errorf("%s pins no upstream for %s", f.Name(), p)
}

// InputKey identifies what a base release is built from: every file of dir (images/kitchen-base) but the
// upstream pins, by name, mode and content, the one pinned upstream of the platform, the platform and the
// packaging contract. Nothing outside dir counts, so a change to the tool pins in images/box or to any checkout
// leaves the key, and the release, as they are.
func InputKey(dir string, p Platform) (string, error) {
	upstream, err := Upstream(dir, p)
	if err != nil {
		return "", err
	}
	entries, err := os.ReadDir(dir)
	if err != nil {
		return "", err
	}
	var lines []string
	for _, e := range entries {
		if e.Name() == UpstreamFile {
			continue
		}
		if !e.Type().IsRegular() {
			return "", fmt.Errorf("%s/%s: the base's inputs are regular files only", dir, e.Name())
		}
		body, err := os.ReadFile(filepath.Join(dir, e.Name()))
		if err != nil {
			return "", err
		}
		info, err := e.Info()
		if err != nil {
			return "", err
		}
		sum := sha256.Sum256(body)
		lines = append(lines, fmt.Sprintf("file %q %o %s", e.Name(), info.Mode().Perm()&0o111, hex.EncodeToString(sum[:])))
	}
	sort.Strings(lines)
	h := sha256.New()
	fmt.Fprintf(h, "sandcastle.kitchen-base-inputs/v1\ncontract %d\nplatform %s\nupstream %s\n", machineimage.ContractVersion, p, upstream)
	for _, l := range lines {
		fmt.Fprintln(h, l)
	}
	return "sha256:" + hex.EncodeToString(h.Sum(nil)), nil
}
