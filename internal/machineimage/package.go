package machineimage

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/klauspost/compress/zstd"
)

// Packaged is a split Incus image on disk: the two files, the SHA-256 of the rootfs, the fingerprint Incus will
// give the pair, and the packaging contract they follow.
type Packaged struct {
	Metadata        string `json:"metadata"`
	Rootfs          string `json:"rootfs"`
	SHA256          string `json:"sha256"`
	Fingerprint     string `json:"fingerprint"`
	Architecture    string `json:"architecture"`
	ContractVersion int    `json:"contract_version"`
}

// The file names of a packaged image inside its directory.
const (
	MetadataName = "metadata.tar"
	RootfsName   = "rootfs.tar.zst"
)

// Package streams a `docker export` tar through the normalization into DIR/rootfs.tar.zst and then writes
// DIR/metadata.tar. Both are written under temporary names and renamed into place only when the rootfs passed
// its checks, so DIR never holds a refused or half-written image.
func Package(export io.Reader, dir string, arch Arch, description string, now time.Time) (Packaged, error) {
	dir, err := filepath.Abs(dir)
	if err != nil {
		return Packaged{}, err
	}
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return Packaged{}, err
	}
	rootfsPath := filepath.Join(dir, RootfsName)
	metadataPath := filepath.Join(dir, MetadataName)
	rootfsTmp, metadataTmp := rootfsPath+".partial", metadataPath+".partial"
	defer os.Remove(rootfsTmp)
	defer os.Remove(metadataTmp)

	rootfsSum := sha256.New()
	inv, err := writeFileVia(rootfsTmp, rootfsSum, func(w io.Writer) (Inventory, error) {
		enc, err := zstd.NewWriter(w, zstd.WithEncoderConcurrency(2))
		if err != nil {
			return Inventory{}, err
		}
		inv, err := NormalizeMachine(export, enc)
		if cerr := enc.Close(); err == nil {
			err = cerr
		}
		return inv, err
	})
	if err != nil {
		return Packaged{}, err
	}
	if findings := append(inv.Forbidden(), inv.Missing(MachineRequired)...); len(findings) > 0 {
		lines := make([]string, len(findings))
		for i, f := range findings {
			lines[i] = "  " + f.String()
		}
		return Packaged{}, fmt.Errorf("refusing the image, the rootfs is not a Machine image:\n%s", strings.Join(lines, "\n"))
	}

	osID, release := inv.OSRelease()
	meta := Metadata{
		Architecture: arch, Created: now, Description: description, OS: osID, Release: release,
		Serial: now.Format("20060102_150405"), Templates: Templates(),
	}
	if _, err := writeFileVia(metadataTmp, io.Discard, func(w io.Writer) (struct{}, error) {
		return struct{}{}, WriteMetadataTar(w, meta)
	}); err != nil {
		return Packaged{}, err
	}
	if err := os.Rename(metadataTmp, metadataPath); err != nil {
		return Packaged{}, err
	}
	if err := os.Rename(rootfsTmp, rootfsPath); err != nil {
		return Packaged{}, err
	}
	fingerprint, err := SplitFingerprint(metadataPath, rootfsPath)
	if err != nil {
		return Packaged{}, err
	}
	return Packaged{
		Metadata: metadataPath, Rootfs: rootfsPath,
		SHA256:          hex.EncodeToString(rootfsSum.Sum(nil)),
		Fingerprint:     fingerprint,
		Architecture:    string(arch),
		ContractVersion: ContractVersion,
	}, nil
}

// SplitFingerprint is the fingerprint Incus gives a split image: the SHA-256 of the metadata tarball followed by
// the rootfs.
func SplitFingerprint(metadataPath, rootfsPath string) (string, error) {
	h := sha256.New()
	for _, p := range []string{metadataPath, rootfsPath} {
		f, err := os.Open(p)
		if err != nil {
			return "", err
		}
		_, err = io.Copy(h, f)
		f.Close()
		if err != nil {
			return "", fmt.Errorf("read %s: %w", p, err)
		}
	}
	return hex.EncodeToString(h.Sum(nil)), nil
}

// writeFileVia creates path and runs write on it, with every byte also fed to sum.
func writeFileVia[T any](path string, sum io.Writer, write func(io.Writer) (T, error)) (T, error) {
	var zero T
	f, err := os.Create(path)
	if err != nil {
		return zero, err
	}
	v, err := write(io.MultiWriter(f, sum))
	if cerr := f.Close(); err == nil {
		err = cerr
	}
	if err != nil {
		return zero, err
	}
	return v, nil
}
