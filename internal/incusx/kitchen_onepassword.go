package incusx

import (
	"encoding/json"
	"fmt"
	"slices"
	"strings"
)

// kitchenOnePasswordCheckSeconds bounds the vault check, so a 1Password that
// does not answer fails the deploy instead of holding it.
const kitchenOnePasswordCheckSeconds = 60

// installKitchenOP puts op on the Kitchen's Machine, unless the Machine has
// that op already. It returns the path when it wrote it. The units need no
// restart for it: the Kitchen starts op for each read.
func (c TenantCreator) installKitchenOP(server applianceFileServer, instance, arch string, source func(string) ([]byte, error)) ([]string, error) {
	if source == nil {
		return nil, fmt.Errorf("the Kitchen reads 1Password, and the deploy has no op to install")
	}
	op, err := source(arch)
	if err != nil {
		return nil, err
	}
	if len(op) == 0 {
		return nil, fmt.Errorf("the 1Password CLI for %s is empty", arch)
	}
	c.log("install op, the 1Password CLI")
	written, _, err := syncKitchenFiles(server, instance, []kitchenFile{{applianceFile{KitchenOPPath, op, 0o755}, false}}, nil)
	return written, err
}

// kitchenOnePasswordVaultsScript prints the vaults that the token on stdin
// sees. On stdin the token is in no command line. op keeps its configuration
// in a directory that goes with the run, and caches nothing, so nothing of
// the token stays behind on the Machine.
func kitchenOnePasswordVaultsScript() string {
	return strings.Join([]string{
		"set -eu",
		"OP_SERVICE_ACCOUNT_TOKEN=$(cat)",
		"export OP_SERVICE_ACCOUNT_TOKEN",
		"OP_CONFIG_DIR=$(mktemp -d)",
		"export OP_CONFIG_DIR",
		`trap 'rm -rf "$OP_CONFIG_DIR"' EXIT`,
		fmt.Sprintf("timeout %d %s vault list --format json --cache=false", kitchenOnePasswordCheckSeconds, KitchenOPPath),
	}, "\n")
}

// checkKitchenOnePasswordVault refuses a token that sees another vault than
// the named one, or does not see it (kitchen ADR-0002 decision 3). Every
// Tenant Member of the Shared Tenant can read the token on the Kitchen's
// Machine. What the token may do in the vault, op cannot say for a token, so
// that stays the operator's to set.
func checkKitchenOnePasswordVault(server applianceExecServer, instance, vault, token string) error {
	out, err := execSidecarInput(server, instance, kitchenOnePasswordVaultsScript(), token)
	if err != nil {
		// op names no token in its errors; the replace makes sure of it.
		return fmt.Errorf("op vault list with the 1Password token failed: %s", strings.ReplaceAll(err.Error(), token, "[token]"))
	}
	var vaults []struct {
		Name string `json:"name"`
	}
	if err := json.Unmarshal([]byte(out), &vaults); err != nil {
		return fmt.Errorf("op vault list printed no list of vaults: %w", err)
	}
	names, quoted := []string{}, []string{}
	for _, v := range vaults {
		names, quoted = append(names, v.Name), append(quoted, fmt.Sprintf("%q", v.Name))
	}
	seen := "none"
	if len(quoted) > 0 {
		seen = strings.Join(quoted, ", ")
	}
	switch {
	case len(names) == 1 && names[0] == vault:
		return nil
	case !slices.Contains(names, vault):
		return fmt.Errorf("the 1Password token sees no vault named %q; it sees %s. Nothing about 1Password changed on the Kitchen", vault, seen)
	default:
		return fmt.Errorf("the 1Password token sees %d vaults (%s), and the Kitchen's token must see %q and no other: every Tenant Member of the Shared Tenant can read it. Create a service account with read access to that vault alone. Nothing about 1Password changed on the Kitchen", len(names), seen, vault)
	}
}
