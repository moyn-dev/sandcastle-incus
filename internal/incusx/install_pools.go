package incusx

import (
	"bufio"
	"context"
	"fmt"
	"io"
	"net/http"
	"strings"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
	"github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
)

// InstallPools is what an install records about its pools: the environment
// its Auth App (or, without one, its broker) runs with (#316).
type InstallPools struct {
	CIDRPool    string
	StoragePool string
	// Source names the file the values came from, for the operator.
	Source string
}

// installEnvMaxBytes caps the read of an appliance env file.
const installEnvMaxBytes = 64 << 10

// InstallPools reads the pools the install with prefix records: the Auth App
// appliance's env file, else the broker's. Only SANDCASTLE_CIDR_POOL and
// SANDCASTLE_STORAGE_POOL are kept; the rest of the file (which holds the
// Auth App's secrets) is never stored, logged or returned. A missing
// appliance or file yields empty values and no error; warn receives any
// other failure, which never blocks the caller.
func (c TenantCreator) InstallPools(_ context.Context, prefix string, warn func(string)) InstallPools {
	server, err := c.resolveV2Server()
	if err != nil {
		warn(fmt.Sprintf("could not read the install's pools: %v", err))
		return InstallPools{}
	}
	prefix = naming.NormalizeV2Prefix(prefix)
	for _, candidate := range []struct{ project, instance, path string }{
		{prefix + "-infra", prefix + "-auth-app", AuthAppEnvPath},
		{prefix + "-broker", prefix + "-broker", BrokerEnvPath},
	} {
		pools, err := readInstallEnv(server.UseProject(candidate.project), candidate.instance, candidate.path)
		if err != nil {
			if !api.StatusErrorCheck(err, http.StatusNotFound) && !api.StatusErrorCheck(err, http.StatusForbidden) {
				warn(fmt.Sprintf("could not read %s of %s: %v", candidate.path, candidate.instance, err))
			}
			continue
		}
		if pools.CIDRPool == "" && pools.StoragePool == "" {
			continue
		}
		pools.Source = candidate.instance + ":" + candidate.path
		// The Auth App and an install without flags write the built-in
		// storage pool name whether or not the host has it, so it says
		// nothing about this install. A CIDR pool is a real choice either
		// way: the Auth App allocates its logins' networks from it.
		if pools.StoragePool == config.DefaultStoragePool {
			pools.StoragePool = ""
		}
		return pools
	}
	return InstallPools{}
}

type instanceFileReader interface {
	GetInstanceFile(instanceName string, filePath string) (io.ReadCloser, *incus.InstanceFileResponse, error)
}

func readInstallEnv(server instanceFileReader, instance, path string) (InstallPools, error) {
	body, _, err := server.GetInstanceFile(instance, path)
	if err != nil {
		return InstallPools{}, err
	}
	defer body.Close()
	return parseInstallEnv(io.LimitReader(body, installEnvMaxBytes)), nil
}

// parseInstallEnv keeps the two pool lines of a systemd EnvironmentFile. The
// Auth App writes values in single quotes, the broker bare.
func parseInstallEnv(r io.Reader) InstallPools {
	var pools InstallPools
	scanner := bufio.NewScanner(r)
	for scanner.Scan() {
		key, value, ok := strings.Cut(strings.TrimSpace(scanner.Text()), "=")
		if !ok {
			continue
		}
		value = strings.TrimSpace(value)
		if len(value) >= 2 && (value[0] == '\'' || value[0] == '"') && value[len(value)-1] == value[0] {
			value = value[1 : len(value)-1]
		}
		switch strings.TrimSpace(key) {
		case "SANDCASTLE_CIDR_POOL":
			pools.CIDRPool = strings.TrimSpace(value)
		case "SANDCASTLE_STORAGE_POOL":
			pools.StoragePool = strings.TrimSpace(value)
		}
	}
	return pools
}
