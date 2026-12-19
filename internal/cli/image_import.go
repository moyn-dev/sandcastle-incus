package cli

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/naming"
)

func newImageImportCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var project, alias, description string
	command := &cobra.Command{
		Use:   "import (DIR | METADATA ROOTFS) --alias NAME",
		Short: "Import a split Machine image privately into a project",
		Long: `Upload a split image, DIR/metadata.tar and DIR/rootfs.tar.zst as
sc image build package writes them or a metadata and a rootfs file, into the
project's image store with your own project credential: the image is private,
and no incus binary is needed. An image the project already holds under the
same fingerprint is reused, not uploaded again. --alias is created, or moved
to the image in one update. Launch from it with:
  sc create <machine> --image <fingerprint or alias>`,
		Args: cobra.RangeArgs(1, 2),
		RunE: func(cmd *cobra.Command, args []string) error {
			metadataPath, rootfsPath := splitImagePaths(args)
			for _, p := range []string{metadataPath, rootfsPath} {
				if info, err := os.Stat(p); err != nil {
					return err
				} else if !info.Mode().IsRegular() {
					return fmt.Errorf("%s is not a file", p)
				}
			}
			alias = strings.TrimSpace(alias)
			if err := validateImageName(alias); err != nil {
				return fmt.Errorf("--alias: %w", err)
			}
			summary, err := requireV2Tenant(cmd.Context(), config)
			if err != nil {
				return err
			}
			incusProject, err := resolveV2ProjectFlag(summary, config, project)
			if err != nil {
				return err
			}
			var newDescription *string
			if cmd.Flags().Changed("description") {
				newDescription = &description
			}
			imported, err := config.tenantCreator.ImportSplitImageV2(incusProject, metadataPath, rootfsPath, alias, newDescription)
			if err != nil {
				return err
			}
			verb := "Imported"
			if imported.Reused {
				verb = "Reused"
			}
			text := fmt.Sprintf("%s image %s\nAlias %s -> %s\nLaunch a machine from it with: sc create <machine> --image %s",
				verb, imported.Fingerprint, imported.Alias, imported.Fingerprint, imported.Fingerprint)
			return writeOutput(config.stdout, opts.output, text, imported)
		},
	}
	command.Flags().StringVar(&alias, "alias", "", "alias to create or move to the image (required)")
	command.Flags().StringVar(&description, "description", "", "the image's and the alias's description")
	command.Flags().StringVar(&project, "project", "", "project to import into (default: the current project, else "+naming.DefaultProjectName+")")
	_ = command.MarkFlagRequired("alias")
	return command
}

func splitImagePaths(args []string) (metadata, rootfs string) {
	if len(args) == 2 {
		return args[0], args[1]
	}
	return filepath.Join(args[0], packagedMetadataName), filepath.Join(args[0], packagedRootfsName)
}
