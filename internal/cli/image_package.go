package cli

import (
	"fmt"
	"io"
	"runtime"
	"time"

	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/machineimage"
)

// PackagedImage is what `sc image build package` wrote.
type PackagedImage = machineimage.Packaged

const (
	packagedMetadataName = machineimage.MetadataName
	packagedRootfsName   = machineimage.RootfsName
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

func packageMachineImage(export io.Reader, dir string, arch machineimage.Arch, description string, now time.Time) (PackagedImage, error) {
	return machineimage.Package(export, dir, arch, description, now)
}
