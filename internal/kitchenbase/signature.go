package kitchenbase

import (
	"bytes"
	"fmt"
	"os"
	"os/exec"
	"strings"
)

// VerifySignature checks path.sig, an ssh-keygen -Y signature of path, against an allowed signers file, as
// scripts/kitchen-base.sh sign makes it. ssh-keygen does the check, as for the tool bundle.
func VerifySignature(path, allowedSigners string) error {
	sig := path + ".sig"
	for _, f := range []string{path, sig, allowedSigners} {
		if _, err := os.Stat(f); err != nil {
			return fmt.Errorf("signature check: %w", err)
		}
	}
	body, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	cmd := exec.Command("ssh-keygen", "-Y", "verify", "-f", allowedSigners, "-I", SignerIdentity, "-n", SignatureNamespace, "-s", sig)
	cmd.Stdin = bytes.NewReader(body)
	out, err := cmd.CombinedOutput()
	if err != nil {
		return fmt.Errorf("%s: the signature %s is not one of %s: %s", path, sig, allowedSigners, strings.TrimSpace(string(out)))
	}
	return nil
}
