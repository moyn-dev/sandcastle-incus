package cli

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"time"

	"github.com/klauspost/compress/zstd"
	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/machineimage"
)

// PackagedImage is what `sc image build package` wrote: the two files of a split Incus image, the SHA-256 of the
// rootfs, the fingerprint Incus will give the pair, and the packaging contract they follow.
type PackagedImage struct {
	Metadata        string `json:"metadata"`
	Rootfs          string `json:"rootfs"`
	SHA256          string `json:"sha256"`
	Fingerprint     string `json:"fingerprint"`
	Architecture    string `json:"architecture"`
	ContractVersion int    `json:"contract_version"`
}

const (
	packagedMetadataName = "metadata.tar"
	packagedRootfsName   = "rootfs.tar.zst"
)

func newImageBuildPackageCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var out, arch, description string
	command := &cobra.Command{
		Use:   "package --out DIR",
		Short: "Package a docker export stream on stdin as a split Machine image",
		Long: `Read a ` + "`docker export`" + ` tar stream on stdin and write a split Incus image to
DIR: metadata.tar, with the six canonical cloud-init templates of the stock
cloud image, and rootfs.tar.zst. The stream is normalized as it passes: Docker's
container marker is dropped, /etc/resolv.conf links to systemd-resolved's stub,
and SSH host keys, cloud-init state and the machine ID are reset so every
Machine makes its own. The image is refused, and DIR left without it, when the
rootfs carries what no Machine image may (Git metadata, credentials, agent or
Launch state, a precreated login) or lacks systemd, cloud-init, sshd or sudo.
Import the result with: sc image import DIR --alias NAME`,
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			if out == "" {
				return fmt.Errorf("--out DIR is required")
			}
			if arch == "" {
				arch = runtime.GOARCH
			}
			incusArch, err := machineimage.ArchFromDocker(arch)
			if err != nil {
				return err
			}
			packaged, err := packageMachineImage(cmd.InOrStdin(), out, incusArch, description, time.Now().UTC())
			if err != nil {
				return err
			}
			text := fmt.Sprintf("Packaged %s and %s\nFingerprint: %s\nImport it with: sc image import %s --alias NAME",
				packaged.Metadata, packaged.Rootfs, packaged.Fingerprint, out)
			return writeOutput(config.stdout, opts.output, text, packaged)
		},
	}
	command.Flags().StringVar(&out, "out", "", "directory for metadata.tar and rootfs.tar.zst")
	command.Flags().StringVar(&arch, "arch", "", "architecture of the exported image, amd64 or arm64 (default: this host's)")
	command.Flags().StringVar(&description, "description", "Sandcastle Machine image", "the image's description property")
	return command
}

// packageMachineImage streams export through the normalization into DIR/rootfs.tar.zst and then writes
// DIR/metadata.tar. Both are written under temporary names and renamed into place only when the rootfs passed
// its checks, so DIR never holds a refused or half-written image.
func packageMachineImage(export io.Reader, dir string, arch machineimage.Arch, description string, now time.Time) (PackagedImage, error) {
	dir, err := filepath.Abs(dir)
	if err != nil {
		return PackagedImage{}, err
	}
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return PackagedImage{}, err
	}
	rootfsPath := filepath.Join(dir, packagedRootfsName)
	metadataPath := filepath.Join(dir, packagedMetadataName)
	rootfsTmp, metadataTmp := rootfsPath+".partial", metadataPath+".partial"
	defer os.Remove(rootfsTmp)
	defer os.Remove(metadataTmp)

	rootfsSum := sha256.New()
	inv, err := writeFileVia(rootfsTmp, rootfsSum, func(w io.Writer) (machineimage.Inventory, error) {
		enc, err := zstd.NewWriter(w, zstd.WithEncoderConcurrency(2))
		if err != nil {
			return machineimage.Inventory{}, err
		}
		inv, err := machineimage.NormalizeMachine(export, enc)
		if cerr := enc.Close(); err == nil {
			err = cerr
		}
		return inv, err
	})
	if err != nil {
		return PackagedImage{}, err
	}
	if findings := append(inv.Forbidden(), inv.Missing(machineimage.MachineRequired)...); len(findings) > 0 {
		lines := make([]string, len(findings))
		for i, f := range findings {
			lines[i] = "  " + f.String()
		}
		return PackagedImage{}, fmt.Errorf("refusing the image, the rootfs is not a Machine image:\n%s", strings.Join(lines, "\n"))
	}

	osID, release := inv.OSRelease()
	meta := machineimage.Metadata{
		Architecture: arch, Created: now, Description: description, OS: osID, Release: release,
		Serial: now.Format("20060102_150405"), Templates: machineimage.Templates(),
	}
	if _, err := writeFileVia(metadataTmp, io.Discard, func(w io.Writer) (struct{}, error) {
		return struct{}{}, machineimage.WriteMetadataTar(w, meta)
	}); err != nil {
		return PackagedImage{}, err
	}
	if err := os.Rename(metadataTmp, metadataPath); err != nil {
		return PackagedImage{}, err
	}
	if err := os.Rename(rootfsTmp, rootfsPath); err != nil {
		return PackagedImage{}, err
	}
	fingerprint, err := incusx.SplitImageFingerprint(metadataPath, rootfsPath)
	if err != nil {
		return PackagedImage{}, err
	}
	return PackagedImage{
		Metadata: metadataPath, Rootfs: rootfsPath,
		SHA256:          hex.EncodeToString(rootfsSum.Sum(nil)),
		Fingerprint:     fingerprint,
		Architecture:    string(arch),
		ContractVersion: machineimage.ContractVersion,
	}, nil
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
