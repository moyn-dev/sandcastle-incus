package cli

import (
	"context"
	"errors"
	"fmt"
	"net/url"
	"os"
	"regexp"
	"strconv"
	"strings"

	"github.com/lxc/incus/v6/shared/api"
	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
	"github.com/moyn-dev/sandcastle-incus/internal/sidecarroute"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// `sc host` says where a Machine is and how to reach it (ADR-0038 decision 2).
// It only reads: the resource cache first, the live Incus lookup when the cache
// cannot answer. The hostname verbs ride along as subcommands, so the old
// `sc host add|list|remove` alias of `sc hostname` keeps working.

type hostReferenceKind int

const (
	hostByMachine hostReferenceKind = iota
	hostByName
)

// hostReference is the parsed argument of `sc host`.
type hostReference struct {
	kind hostReferenceKind
	// machine is the reference in the CLI's machine grammar (hostByMachine).
	machine string
	// name is a lowercase hostname without a trailing dot (hostByName).
	name string
	// port is the port the input named: a URL port, else 0. A port name's
	// prefix is resolved while matching, because an explicit name may itself
	// start with digits and a dash.
	port int
	// url is the input when it was a URL.
	url string
}

func parseHostReference(input string) (hostReference, error) {
	input = strings.TrimSpace(input)
	switch {
	case input == "":
		return hostReference{}, errors.New("a machine, public name or URL is required")
	case strings.Contains(input, "://"):
		parsed, err := url.Parse(input)
		if err != nil {
			return hostReference{}, fmt.Errorf("invalid URL %q: %w", input, err)
		}
		if parsed.Scheme != "http" && parsed.Scheme != "https" {
			return hostReference{}, fmt.Errorf("URL %q: only http and https URLs name a Machine", input)
		}
		name := normalizeHostName(parsed.Hostname())
		if name == "" {
			return hostReference{}, fmt.Errorf("URL %q has no host", input)
		}
		ref := hostReference{kind: hostByName, name: name, url: input}
		if raw := parsed.Port(); raw != "" {
			port, err := parsePortNumber(raw)
			if err != nil {
				return hostReference{}, fmt.Errorf("URL %q: %w", input, err)
			}
			ref.port = port
		}
		return ref, nil
	case isPathReference(input), strings.Contains(input, ":"), !strings.Contains(input, "."):
		return hostReference{kind: hostByMachine, machine: input}, nil
	}
	return hostReference{kind: hostByName, name: normalizeHostName(input)}, nil
}

func normalizeHostName(name string) string {
	return strings.TrimSuffix(strings.ToLower(strings.TrimSpace(name)), ".")
}

func parsePortNumber(raw string) (int, error) {
	port, err := strconv.Atoi(strings.TrimSpace(raw))
	if err != nil || port < 1 || port > 65535 {
		return 0, fmt.Errorf("invalid port %q (want 1-65535)", raw)
	}
	return port, nil
}

// portNameLabel is sidecarroute's rule for the first label of a port name;
// matchHostName adds the same checks (decide.go, Routes.match).
var portNameLabel = regexp.MustCompile(`^([0-9]{1,5})-(.+)$`)

// hostMatch is the Machine a name resolved to.
type hostMatch struct {
	machine meta.Machine
	// name is the name the input matched.
	name string
	// port is the port a port name carries, else 0.
	port int
}

// matchHostName finds the Machine that answers at name: one of its private or
// public names exactly, else a port name `<port>-<derived name>`. Only the
// derived name accepts port names (ADR-0037).
func matchHostName(summary tenant.Summary, machines []meta.Machine, name string) (hostMatch, bool) {
	for _, machine := range machines {
		for _, candidate := range v2MachineNames(summary, machineProject(machine), machine.Name, machine.PublicNames()) {
			if normalizeHostName(candidate) == name {
				return hostMatch{machine: machine, name: name}, true
			}
		}
	}
	label, parent, ok := strings.Cut(name, ".")
	if !ok {
		return hostMatch{}, false
	}
	parts := portNameLabel.FindStringSubmatch(label)
	if parts == nil || len(label) > 63 || strings.HasPrefix(parts[1], "0") {
		return hostMatch{}, false
	}
	port, err := parsePortNumber(parts[1])
	if err != nil {
		return hostMatch{}, false
	}
	for _, machine := range machines {
		if derived := zoneModePublicHostname(summary, machineProject(machine), machine.Name); derived != "" && derived == parts[2]+"."+parent {
			return hostMatch{machine: machine, name: name, port: port}, true
		}
	}
	return hostMatch{}, false
}

func machineProject(machine meta.Machine) string {
	return firstNonEmptyString(machine.Project, naming.DefaultProjectName)
}

// hostTarget is a resolved `sc host` argument.
type hostTarget struct {
	summary  tenant.Summary
	machine  meta.Machine
	profiles []api.Profile
	matched  hostMatch
	source   string
}

func hostResourceClient(config commandConfig) (authResourceClient, bool) {
	if !connectCacheEnabled(os.Getenv(connectCacheEnv)) {
		return nil, false
	}
	if config.authResources != nil {
		return config.authResources, true
	}
	token := strings.TrimSpace(config.adminConfig.AuthToken)
	baseURL := commandAuthHostname(config, "")
	if token == "" || baseURL == "" {
		return nil, false
	}
	return authapp.DeviceClient{BaseURL: baseURL, AuthToken: token, Tenant: strings.TrimSpace(config.adminConfig.Tenant)}, true
}

func hostCacheList(ctx context.Context, config commandConfig, project, machine string) (authapp.ResourceListResult, bool) {
	client, ok := hostResourceClient(config)
	if !ok {
		return authapp.ResourceListResult{}, false
	}
	cacheCtx, cancel := context.WithTimeout(ctx, resourceCacheRequestTimeout())
	defer cancel()
	result, err := client.ListResources(cacheCtx, authapp.ResourceListRequest{
		Tenant:  strings.TrimSpace(config.adminConfig.Tenant),
		Project: project,
		Machine: machine,
		Include: []string{authapp.ResourceKindMachines, authapp.ResourceKindProfiles},
	})
	if err != nil {
		verboseCLI(config, "host: resource cache unavailable (%v); looking up live", err)
		return authapp.ResourceListResult{}, false
	}
	return result, true
}

// resolveHostMachine resolves a machine reference that has already been
// rebound to its remote. A bare name prefers the current project, then a
// single match anywhere in the tenant, like resolveV2MachineTarget.
func resolveHostMachine(ctx context.Context, config commandConfig, reference string) (hostTarget, error) {
	if project, name, ok := cacheableConnectReference(config, reference); ok {
		scope := project
		if !v2ReferenceHasProject(reference) {
			scope = ""
		}
		if result, ok := hostCacheList(ctx, config, scope, name); ok {
			picked, err := pickHostMachine(result.Machines, project, name, v2ReferenceHasProject(reference))
			if err != nil {
				return hostTarget{}, err
			}
			if picked != nil {
				return hostTarget{summary: result.Tenant, machine: *picked, profiles: result.Profiles, source: "cache"}, nil
			}
			verboseCLI(config, "host: %s is not in the resource cache; looking up live", reference)
		}
	}
	summary, err := requireV2Tenant(ctx, config)
	if err != nil {
		return hostTarget{}, err
	}
	project, name, err := resolveV2MachineTarget(ctx, config, summary, reference)
	if err != nil {
		return hostTarget{}, err
	}
	if config.machineStore == nil {
		return hostTarget{}, errors.New("machine metadata store is not configured")
	}
	machines, err := listMachinesScoped(ctx, config.machineStore, summary, project)
	if err != nil {
		return hostTarget{}, err
	}
	for _, machine := range machines {
		if machine.Name == name && machineProject(machine) == project {
			return hostTarget{summary: summary, machine: machine, source: "live"}, nil
		}
	}
	return hostTarget{}, fmt.Errorf("machine %s:%s not found", project, name)
}

// pickHostMachine picks the referenced machine out of a tenant-wide cache
// answer. nil means the cache does not know it.
func pickHostMachine(machines []meta.Machine, project, name string, explicitProject bool) (*meta.Machine, error) {
	var hits []meta.Machine
	for _, machine := range machines {
		if machine.Name != name {
			continue
		}
		if machineProject(machine) == project {
			return &machine, nil
		}
		if !explicitProject {
			hits = append(hits, machine)
		}
	}
	switch len(hits) {
	case 0:
		return nil, nil
	case 1:
		return &hits[0], nil
	}
	qualified := make([]string, 0, len(hits))
	for _, hit := range hits {
		qualified = append(qualified, machineProject(hit)+":"+name)
	}
	return nil, fmt.Errorf("machine %q exists in %d projects (%s); name the one you mean as project:machine", name, len(hits), strings.Join(qualified, ", "))
}

// resolveHostName finds the Machine behind a name. A cache answer is final; a
// tenant-wide live sweep runs only when the cache cannot answer.
func resolveHostName(ctx context.Context, config commandConfig, name string) (hostTarget, error) {
	var (
		summary  tenant.Summary
		machines []meta.Machine
		profiles []api.Profile
		source   = "cache"
	)
	if result, ok := hostCacheList(ctx, config, "", ""); ok {
		summary, machines, profiles = result.Tenant, result.Machines, result.Profiles
	} else {
		live, err := requireV2Tenant(ctx, config)
		if err != nil {
			return hostTarget{}, err
		}
		if config.machineStore == nil {
			return hostTarget{}, errors.New("machine metadata store is not configured")
		}
		listed, err := config.machineStore.ListMachines(ctx, live)
		if err != nil {
			return hostTarget{}, err
		}
		summary, machines, source = live, listed, "live"
	}
	match, ok := matchHostName(summary, machines, name)
	if !ok {
		return hostTarget{}, fmt.Errorf("no machine of tenant %s answers at %s", firstNonEmptyString(summary.Tenant, config.adminConfig.Tenant), name)
	}
	return hostTarget{summary: summary, machine: match.machine, profiles: profiles, matched: match, source: source}, nil
}

// hostInfo is `sc host`'s output; its JSON field names are a stable interface.
type hostInfo struct {
	// Machine is "project:name".
	Machine string `json:"machine"`
	Project string `json:"project"`
	Name    string `json:"name"`
	// State is "running" or "stopped".
	State string `json:"state"`
	Bare  bool   `json:"bare,omitempty"`
	// Address is the Machine's address on the tenant bridge; empty when it
	// is stopped.
	Address string `json:"address,omitempty"`
	// PrivateHostname is the Machine Private Hostname, also the SSH
	// HostKeyAlias.
	PrivateHostname string `json:"privateHostname,omitempty"`
	// Connect is the command that opens a shell on the Machine.
	Connect string `json:"connect"`
	// SSH is the plain ssh equivalent; absent for a bare or stopped Machine.
	SSH *hostSSH `json:"ssh,omitempty"`
	// DefaultPort is where the Machine's public names go when the request
	// names no port.
	DefaultPort int         `json:"defaultPort"`
	HTTPS       []hostHTTPS `json:"https"`
	// Matched is the name the input resolved through; Port and URL are set
	// when the input named a port (a port name or a URL port).
	Matched string `json:"matched,omitempty"`
	Port    int    `json:"port,omitempty"`
	URL     string `json:"url,omitempty"`
	// OpenPorts is the Machine's open list, read only with --ports; null
	// when it was not read.
	OpenPorts []int `json:"openPorts"`
	// Source is "cache" or "live".
	Source string `json:"source"`
}

type hostSSH struct {
	User         string `json:"user"`
	Address      string `json:"address"`
	Key          string `json:"key"`
	HostKeyAlias string `json:"hostKeyAlias"`
	Command      string `json:"command"`
}

type hostHTTPS struct {
	Name    string `json:"name"`
	URL     string `json:"url"`
	Port    int    `json:"port,omitempty"`
	Derived bool   `json:"derived,omitempty"`
}

// buildHostInfo assembles the output. keyPath is the private key `sc connect`
// uses; remotePrefix is "<remote>:" when the input addressed another install.
func buildHostInfo(target hostTarget, ref hostReference, keyPath string, remotePrefix string) hostInfo {
	machine := target.machine
	project := machineProject(machine)
	qualified := project + ":" + machine.Name
	info := hostInfo{
		Machine:     qualified,
		Project:     project,
		Name:        machine.Name,
		State:       "stopped",
		Bare:        machine.Bare,
		Address:     hostAddress(machine),
		Connect:     "sc connect " + remotePrefix + qualified,
		DefaultPort: firstPositive(machine.DefaultPort, sidecarroute.DefaultPort),
		HTTPS:       []hostHTTPS{},
		Source:      target.source,
	}
	if machine.Running {
		info.State = "running"
	}
	if names := v2MachineNames(target.summary, project, machine.Name, nil); len(names) > 0 {
		info.PrivateHostname = names[0]
	}
	if machine.Running && !machine.Bare && info.Address != "" && info.PrivateHostname != "" {
		user := cachedConnectLoginUser(target.summary, target.profiles)
		info.SSH = &hostSSH{
			User:         user,
			Address:      info.Address,
			Key:          keyPath,
			HostKeyAlias: info.PrivateHostname,
			Command:      fmt.Sprintf("ssh -i %s -o HostKeyAlias=%s %s@%s", keyPath, info.PrivateHostname, user, info.Address),
		}
	}
	derived := zoneModePublicHostname(target.summary, project, machine.Name)
	for _, name := range machine.PublicNames() {
		info.HTTPS = append(info.HTTPS, hostHTTPS{Name: name, URL: "https://" + name, Port: info.DefaultPort, Derived: name == derived})
	}
	if ref.kind == hostByName {
		info.Matched = target.matched.name
		info.Port = firstPositive(ref.port, target.matched.port)
		switch {
		case ref.url != "":
			info.URL = ref.url
		case info.Port != 0:
			info.URL = "https://" + ref.name
		}
	}
	return info
}

// hostAddress is the Machine's bridge address while it runs. A stopped
// Machine has none: a cached address is its last lease, which another
// Machine may hold by now.
func hostAddress(machine meta.Machine) string {
	if !machine.Running {
		return ""
	}
	return strings.TrimSpace(machine.PrivateIP)
}

func firstPositive(values ...int) int {
	for _, value := range values {
		if value > 0 {
			return value
		}
	}
	return 0
}

func formatHostInfo(info hostInfo) string {
	var b strings.Builder
	row := func(label, value string) { fmt.Fprintf(&b, "%-8s %s\n", label, value) }
	state := info.State
	if info.Bare {
		state += ", bare"
	}
	row("machine", fmt.Sprintf("%s (%s)", info.Machine, state))
	row("address", firstNonEmptyString(info.Address, "-"))
	row("connect", info.Connect)
	if info.SSH != nil {
		row("ssh", fmt.Sprintf("ssh -i %s %s@%s (HostKeyAlias %s)", info.SSH.Key, info.SSH.User, info.SSH.Address, info.SSH.HostKeyAlias))
	}
	if info.URL != "" {
		row("url", fmt.Sprintf("%s -> port %d", info.URL, firstPositive(info.Port, info.DefaultPort)))
	}
	for i, name := range info.HTTPS {
		label := ""
		if i == 0 {
			label = "https"
		}
		value := name.URL
		if name.Port != 0 {
			value += fmt.Sprintf(" -> port %d", name.Port)
		}
		row(label, value)
	}
	if info.OpenPorts != nil {
		ports := make([]string, 0, len(info.OpenPorts))
		for _, port := range info.OpenPorts {
			ports = append(ports, strconv.Itoa(port))
		}
		row("ports", firstNonEmptyString(strings.Join(ports, " "), "none open"))
	}
	return strings.TrimSuffix(b.String(), "\n")
}

func newHostCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var ipOnly, readPorts bool
	command := &cobra.Command{
		Use:   "host <machine|name|url>",
		Short: "Show where a machine is and how to reach it",
		Long: `Show a machine's state, address, the sc connect command, the equivalent
ssh command and each public HTTPS name with the port it reaches.

The argument is a machine reference ([[remote:]project:]machine or a
Sandcastle Path), any private or public name of the machine, a port name
(<port>-<machine>.<project domain>) or an http(s) URL. Nothing is started or
changed. --ports reads the machine's open ports from the machine itself.

The hostname verbs are also available here: sc host add|list|remove is
sc hostname add|list|remove. A machine named add, list, remove, rm or ls
is therefore read as the verb: write it as project:name (sc host
default:add).`,
		Args: cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			ref, err := parseHostReference(args[0])
			if err != nil {
				return err
			}
			bound, restore := config, func() {}
			if ref.kind == hostByMachine {
				var reference string
				bound, reference, restore, err = rebindForReference(config, ref.machine)
				if err != nil {
					return err
				}
				ref.machine = reference
			}
			defer restore()
			var target hostTarget
			if ref.kind == hostByMachine {
				target, err = resolveHostMachine(cmd.Context(), bound, ref.machine)
			} else {
				target, err = resolveHostName(cmd.Context(), bound, ref.name)
			}
			if err != nil {
				return err
			}
			if ipOnly {
				address := hostAddress(target.machine)
				if address == "" {
					return fmt.Errorf("machine %s:%s has no address (it is not running)", machineProject(target.machine), target.machine.Name)
				}
				_, err := fmt.Fprintln(bound.stdout, address)
				return err
			}
			key, _, _ := findLoginSSHKey()
			remotePrefix := ""
			if remote := strings.TrimSpace(bound.adminConfig.Remote); remote != strings.TrimSpace(config.adminConfig.Remote) {
				remotePrefix = remote + ":"
			}
			info := buildHostInfo(target, ref, key.PrivateKeyPath, remotePrefix)
			if readPorts {
				ports, err := readMachineOpenPorts(cmd.Context(), bound, target)
				if err != nil {
					return err
				}
				info.OpenPorts = ports
			}
			return writeOutput(bound.stdout, opts.output, formatHostInfo(info), info)
		},
	}
	command.Flags().BoolVar(&ipOnly, "ip", false, "print only the machine's address")
	command.Flags().BoolVar(&readPorts, "ports", false, "read the open ports from the machine (slower)")
	command.AddCommand(newHostnameAddCommand(config, opts))
	command.AddCommand(newHostnameRemoveCommand(config, opts))
	command.AddCommand(newHostnameListCommand(config, opts))
	return command
}
