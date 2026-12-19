package cli

import (
	"fmt"
	"io"
	"os"
	"strings"

	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/kitchenbase"
)

// sc-adm image kitchen-base: the released Kitchen base in an install's registry (#472).
func newAdminImageKitchenBaseCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "kitchen-base",
		Short: "Load the released Kitchen base into an install's OCI registry",
	}
	command.AddCommand(newAdminImageKitchenBaseLoadCommand(config, opts))
	return command
}

func newAdminImageKitchenBaseLoadCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var o kitchenbase.LoadOptions
	var passwordFile string
	command := &cobra.Command{
		Use:   "load",
		Short: "Verify an approved Kitchen base release and push it by digest to a registry",
		Long: `Load a Kitchen base release, as scripts/kitchen-base.sh approve stores it, into
an OCI registry: the install's own, private registry. The approval list must be
signed (FILE.sig, ssh-keygen -Y, namespace sandcastle-kitchen-base) by a key of
--allowed-signers; each artifact must have the digest the list approves and hold
the image it names. The images are pushed by digest, then the version's
multi-platform index under ` + kitchenbase.Repository + `:<version>, a name
every install shares, so a Dockerfile's FROM ` + kitchenbase.Repository + `:<version>
resolves to the approved digest through a registry mirror without an edit. The
tag ` + kitchenbase.MovingTag + ` follows the newest version loaded. A version's tag that
names other bytes is refused and never moved; a second run uploads nothing.

The push credential is read from --password-file (- for stdin), never from argv.
--plain-http is accepted for a registry on the loopback interface only.`,
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			if passwordFile != "" {
				password, err := readSecretFile(passwordFile, cmd.InOrStdin())
				if err != nil {
					return err
				}
				o.Registry.Password = password
			}
			if o.Registry.Username == "" && o.Registry.Password != "" {
				return fmt.Errorf("--password-file needs --username")
			}
			result, err := kitchenbase.Load(cmd.Context(), o)
			if err != nil {
				return err
			}
			return writeOutput(config.stdout, opts.output, formatKitchenBaseLoad(result), result)
		},
	}
	f := command.Flags()
	f.StringVar(&o.Approvals, "approvals", "", "the signed approval list, kitchen-base-approvals-<serial>.json (its signature beside it as .sig)")
	f.StringVar(&o.AllowedSigners, "allowed-signers", "", "ssh-keygen allowed signers file of the release key")
	f.StringVar(&o.Artifacts, "artifacts", "", "directory holding the version's kitchen-base-<version>-linux-<arch>.oci.tar files")
	f.StringVar(&o.Version, "version", "", "the version to load (default: the newest the list approves)")
	f.StringVar(&o.Registry.Address, "registry", "", "the registry, host or host:port")
	f.StringVar(&o.Registry.Username, "username", "", "the registry user that may push")
	f.StringVar(&passwordFile, "password-file", "", "file holding the push password or token (- for stdin)")
	f.StringVar(&o.Registry.CAFile, "ca-file", "", "PEM CA that signs the registry's certificate (default: the system's)")
	f.BoolVar(&o.Registry.PlainHTTP, "plain-http", false, "plain HTTP, for a registry on the loopback interface only")
	for _, name := range []string{"approvals", "allowed-signers", "artifacts", "registry"} {
		_ = command.MarkFlagRequired(name)
	}
	return command
}

func readSecretFile(path string, stdin io.Reader) (string, error) {
	var body []byte
	var err error
	if path == "-" {
		body, err = io.ReadAll(io.LimitReader(stdin, 1<<16))
	} else {
		body, err = os.ReadFile(path)
	}
	if err != nil {
		return "", err
	}
	secret := strings.TrimRight(string(body), "\r\n")
	if secret == "" {
		return "", fmt.Errorf("%s is empty", path)
	}
	return secret, nil
}

func formatKitchenBaseLoad(r kitchenbase.LoadResult) string {
	var b strings.Builder
	fmt.Fprintf(&b, "Loaded %s/%s:%s from approval list %d (contract %d)\n", r.Registry, r.Repository, r.Version, r.ApprovalsSerial, r.ContractVersion)
	fmt.Fprintf(&b, "Index: %s (tag %s)\n", r.IndexDigest, map[bool]string{true: "created", false: "already there"}[r.TagCreated])
	for _, p := range r.Platforms {
		fmt.Fprintf(&b, "  %s %s: %d blobs uploaded, %d present\n", p.Platform, p.ManifestDigest, p.BlobsUploaded, p.BlobsPresent)
	}
	if r.MovingTagMoved {
		fmt.Fprintf(&b, "%s now names version %s", r.MovingTag, r.Version)
	} else {
		fmt.Fprintf(&b, "%s unchanged", r.MovingTag)
	}
	return b.String()
}
