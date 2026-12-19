package cli

import (
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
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
	var passwordFile, tenantName, prefix string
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

Without --registry, or with --tenant or --prefix, the registry is the install's
own (` + "`sc-adm registry deploy`" + `): its address, push user and the password of its
credential file. --registry, --username and --password-file still win. A load
into the install's registry is then recorded in ` + kitchenBaseRecordName + `
beside the credential file, and ` + "`sc-adm registry status --output json`" + ` shows it.

The push credential is read from --password-file (- for stdin) or the install's
credential file, never from argv. --plain-http is accepted for a registry on the
loopback interface only.`,
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			var recordPath string
			if o.Registry.Address == "" || tenantName != "" || prefix != "" {
				install, err := installRegistryFor(config, prefix, tenantName)
				if err != nil {
					return err
				}
				// The install's password goes to the install's registry only.
				if o.Registry.Address != "" && o.Registry.Address != install.Registry {
					return fmt.Errorf("--registry %s is not the install's registry %s; drop --tenant and --prefix to load into another one", o.Registry.Address, install.Registry)
				}
				o.Registry.Address, recordPath = install.Registry, install.RecordPath
				if o.Registry.Username == "" {
					o.Registry.Username = install.Username
				}
				if passwordFile == "" {
					o.Registry.Password = install.Password
				}
			}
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
			load := kitchenbase.Load
			if config.kitchenBaseLoad != nil {
				load = config.kitchenBaseLoad
			}
			result, err := load(cmd.Context(), o)
			if err != nil {
				return err
			}
			if recordPath != "" {
				if err := recordKitchenBaseLoad(recordPath, result); err != nil {
					return fmt.Errorf("the base is loaded, but its record %s is not written: %w", recordPath, err)
				}
			}
			return writeOutput(config.stdout, opts.output, formatKitchenBaseLoad(result), result)
		},
	}
	f := command.Flags()
	f.StringVar(&o.Approvals, "approvals", "", "the signed approval list, kitchen-base-approvals-<serial>.json (its signature beside it as .sig)")
	f.StringVar(&o.AllowedSigners, "allowed-signers", "", "ssh-keygen allowed signers file of the release key")
	f.StringVar(&o.Artifacts, "artifacts", "", "directory holding the version's kitchen-base-<version>-linux-<arch>.oci.tar files")
	f.StringVar(&o.Version, "version", "", "the version to load (default: the newest the list approves)")
	f.StringVar(&o.Registry.Address, "registry", "", "the registry, host or host:port (default: the install's, from `sc-adm registry deploy`)")
	f.StringVar(&tenantName, "tenant", "", "Shared Tenant whose registry to load into")
	f.StringVar(&prefix, "prefix", "", "install to load into when several share this Incus remote")
	f.StringVar(&o.Registry.Username, "username", "", "the registry user that may push (default: the install's push user)")
	f.StringVar(&passwordFile, "password-file", "", "file holding the push password or token, - for stdin (default: the install's credential file)")
	f.StringVar(&o.Registry.CAFile, "ca-file", "", "PEM CA that signs the registry's certificate (default: the system's)")
	f.BoolVar(&o.Registry.PlainHTTP, "plain-http", false, "plain HTTP, for a registry on the loopback interface only")
	for _, name := range []string{"approvals", "allowed-signers", "artifacts"} {
		_ = command.MarkFlagRequired(name)
	}
	return command
}

// installRegistry is the install's registry as a load reaches it: from its record on Incus and the operator's
// credential file.
type installRegistry struct {
	Registry, Username, Password string
	RecordPath                   string
}

func installRegistryFor(config commandConfig, prefix, tenantName string) (installRegistry, error) {
	ref, err := oneRegistry(config, registryManagerFor(config), prefix, tenantName)
	if err != nil {
		return installRegistry{}, err
	}
	path := registryCredentialPath(ref.Prefix, ref.Tenant)
	data, err := os.ReadFile(path)
	if err != nil {
		return installRegistry{}, fmt.Errorf("the push credential is not on this computer (%w); pass --username and --password-file, or `sc-adm registry deploy --rotate-credential` makes a new one", err)
	}
	var cred RegistryCredential
	if err := json.Unmarshal(data, &cred); err != nil || cred.Password == "" {
		return installRegistry{}, fmt.Errorf("the push credential %s is not readable", path)
	}
	return installRegistry{Registry: ref.Record.Hostname, Username: cred.Username, Password: cred.Password, RecordPath: kitchenBaseRecordPath(ref.Prefix, ref.Tenant)}, nil
}

const kitchenBaseRecordName = "~/.config/sandcastle/registry/<prefix>-<tenant>.kitchen-base.json"

// kitchenBaseRecordPath is the record of what the install's registry holds of the Kitchen base, beside the push
// credential that every load into it needs.
func kitchenBaseRecordPath(prefix, tenant string) string {
	return strings.TrimSuffix(registryCredentialPath(prefix, tenant), ".json") + ".kitchen-base.json"
}

// readKitchenBaseRecord reads the record; a missing file is an empty record.
func readKitchenBaseRecord(path string) (kitchenbase.LoadRecord, bool, error) {
	data, err := os.ReadFile(path)
	if errors.Is(err, fs.ErrNotExist) {
		return kitchenbase.LoadRecord{}, false, nil
	}
	if err != nil {
		return kitchenbase.LoadRecord{}, false, err
	}
	var record kitchenbase.LoadRecord
	if err := json.Unmarshal(data, &record); err != nil {
		return kitchenbase.LoadRecord{}, false, fmt.Errorf("the Kitchen base record %s is not readable: %w", path, err)
	}
	return record, true, nil
}

func recordKitchenBaseLoad(path string, result kitchenbase.LoadResult) error {
	record, _, err := readKitchenBaseRecord(path)
	if err != nil {
		return err
	}
	data, _ := json.MarshalIndent(record.With(result), "", "  ")
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return err
	}
	tmp := path + ".tmp"
	if err := os.WriteFile(tmp, append(data, '\n'), 0o644); err != nil {
		return err
	}
	return os.Rename(tmp, path)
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
