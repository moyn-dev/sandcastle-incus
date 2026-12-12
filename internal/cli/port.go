package cli

import (
	"bytes"
	"context"
	"fmt"
	"os"
	"sort"
	"strconv"
	"strings"

	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/sidecarroute"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

// `sc port` changes a Machine's open list from a laptop (ADR-0037 decision 5):
// one file per open port in sidecarroute.PortsDir, written over Incus with the
// user's restricted certificate. Every verb prints the list it leaves behind.

// portListScript prints the open list, one entry per line; a missing
// directory is an empty list.
const portListScript = `dir=` + sidecarroute.PortsDir + `
[ -d "$dir" ] || exit 0
ls -1 "$dir"`

// portOpenScript creates one file per port argument, owned like the directory
// so the Machine's login user can close it with sc-port. It runs as root in a
// directory that user owns, so it follows no link there: it refuses a
// symbolic link at ports.d/<port>, and makes each file under a fresh name
// that it renames into place, so a link made meanwhile is replaced, not
// followed. A missing ports.d is
// made by forwarder-setup when the platform payload has it, else the way
// forwarder-setup makes it: 0755 and owned by the login user. It links the
// payload's sc-port onto the non-login PATH as forwarder-setup does, for a
// Machine whose ports.d predates that link. It runs forwarder-setup also when
// the forwarder's unit is missing, and fails when it is still missing after:
// forwarder-setup installs nothing without the caddy user, and an open list
// with no forwarder reaches nothing.
const portOpenScript = `dir=` + sidecarroute.PortsDir + `
setup=` + tenant.SCPlatformPath + "/" + tenant.SCPayloadForwarderSetupPath + `
scport=` + tenant.SCPlatformPath + "/" + tenant.SCPayloadSCPortPath + `
unit=/etc/systemd/system/` + tenant.ForwarderUnitName + `
` + tenant.LoginOwnerShellFunc + `
if [ -r "$scport" ] && [ ! -L /usr/local/bin/sc-port ]; then
  mkdir -p /usr/local/bin && ln -sfn "$scport" /usr/local/bin/sc-port || echo "could not link /usr/local/bin/sc-port" >&2
fi
if { [ ! -d "$dir" ] || [ ! -e "$unit" ]; } && [ -r "$setup" ]; then
  sh "$setup" >&2 || echo "forwarder-setup failed; creating $dir directly" >&2
fi
if [ ! -d "$dir" ]; then
  mkdir -m 0755 "$dir"
  owner="$(login_owner)"
  if [ -n "$owner" ]; then chown "$owner" "$dir"; fi
fi
for port in "$@"; do
  if [ -L "$dir/$port" ]; then
    echo "$dir/$port is a symbolic link, not an open port; remove it and open the port again" >&2
    exit 1
  fi
  [ -e "$dir/$port" ] && continue
  new="$(mktemp "$dir/.open.XXXXXX")"
  chmod 0644 "$new"
  chown -h --reference="$dir" "$new"
  mv -fT "$new" "$dir/$port"
done
ls -1 "$dir"
if [ ! -e "$unit" ]; then
  echo "the forwarder is not installed on this Machine, so no request reaches an open port; install Caddy with sudo ` + tenant.CaddySetupCommand + " " + tenant.CaddySetupRefreshFlag + ` and open the port again" >&2
  exit 1
fi`

const portCloseScript = `dir=` + sidecarroute.PortsDir + `
[ -d "$dir" ] || exit 0
for port in "$@"; do
  rm -f -- "$dir/$port"
done
ls -1 "$dir"`

// parsePorts validates port arguments and returns them deduplicated and
// sorted.
func parsePorts(args []string) ([]int, error) {
	seen := map[int]bool{}
	var ports []int
	for _, arg := range args {
		port, err := parsePortNumber(arg)
		if err != nil {
			return nil, err
		}
		if !seen[port] {
			seen[port] = true
			ports = append(ports, port)
		}
	}
	sort.Ints(ports)
	return ports, nil
}

// parseOpenList reads `ls -1` of the open list. Entries that are not a port
// do not open anything for the forwarder, so they are not reported.
func parseOpenList(output string) []int {
	ports := []int{}
	for _, line := range strings.Split(output, "\n") {
		if port, err := parsePortNumber(line); err == nil && strings.TrimSpace(line) == strconv.Itoa(port) {
			ports = append(ports, port)
		}
	}
	sort.Ints(ports)
	return ports
}

// runMachinePortScript runs script on the Machine as `sh -ceu script sh
// args...` and returns the open list it prints.
func runMachinePortScript(ctx context.Context, config commandConfig, target hostTarget, script string, args []string) ([]int, error) {
	machine := target.machine
	if !machine.Running {
		return nil, fmt.Errorf("machine %s:%s is stopped; start it with: sc start %s:%s", machineProject(machine), machine.Name, machineProject(machine), machine.Name)
	}
	summary := target.summary
	if strings.TrimSpace(summary.InfraProject) == "" {
		live, err := requireV2Tenant(ctx, config)
		if err != nil {
			return nil, err
		}
		summary = live
	}
	incusDir := resolveIncusDir(config.adminConfig.Remote)
	if incusDir == "" {
		return nil, fmt.Errorf("no Sandcastle-managed Incus config found for remote %q; add one with: sc remote add", config.adminConfig.Remote)
	}
	runner := config.incusRunner
	if runner == nil {
		runner = runIncusCLI
	}
	env := append(os.Environ(), "INCUS_CONF="+incusDir, "INCUS_PROJECT="+summary.V2IncusProjectName(machineProject(machine)), "INCUS_REMOTE="+config.adminConfig.Remote)
	argv := append([]string{"exec", machine.Name, "--", "sh", "-ceu", script, "sh"}, args...)
	var stdout bytes.Buffer
	if err := runner(ctx, argv, env, nil, &stdout, config.stderr); err != nil {
		return nil, fmt.Errorf("machine %s:%s: %w", machineProject(machine), machine.Name, err)
	}
	return parseOpenList(stdout.String()), nil
}

func readMachineOpenPorts(ctx context.Context, config commandConfig, target hostTarget) ([]int, error) {
	return runMachinePortScript(ctx, config, target, portListScript, nil)
}

type portResult struct {
	Machine   string `json:"machine"`
	OpenPorts []int  `json:"openPorts"`
}

func formatPortResult(result portResult) string {
	if len(result.OpenPorts) == 0 {
		return result.Machine + ": no open ports"
	}
	ports := make([]string, 0, len(result.OpenPorts))
	for _, port := range result.OpenPorts {
		ports = append(ports, strconv.Itoa(port))
	}
	return result.Machine + ": open ports " + strings.Join(ports, " ")
}

func newPortCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "port",
		Short: "Open, close or list the ports a machine's public names may reach",
		Long: `A machine's public names reach only its open ports (ADR-0037). The open
list lives on the machine in ` + sidecarroute.PortsDir + `, one file per port;
these verbs change it over Incus. On the machine itself, sc-port does the same
without credentials. The machine must be running.`,
	}
	verb := func(use, short, script string, args cobra.PositionalArgs) *cobra.Command {
		return &cobra.Command{
			Use:   use,
			Short: short,
			Args:  args,
			RunE: func(cmd *cobra.Command, args []string) error {
				ports, err := parsePorts(args[1:])
				if err != nil {
					return err
				}
				bound, reference, restore, err := rebindForReference(config, args[0])
				if err != nil {
					return err
				}
				defer restore()
				target, err := resolveHostMachine(cmd.Context(), bound, reference)
				if err != nil {
					return err
				}
				portArgs := make([]string, 0, len(ports))
				for _, port := range ports {
					portArgs = append(portArgs, strconv.Itoa(port))
				}
				open, err := runMachinePortScript(cmd.Context(), bound, target, script, portArgs)
				if err != nil {
					return err
				}
				result := portResult{Machine: machineProject(target.machine) + ":" + target.machine.Name, OpenPorts: open}
				return writeOutput(bound.stdout, opts.output, formatPortResult(result), result)
			},
		}
	}
	command.AddCommand(verb("open [[remote:]project:]machine port...", "Open ports on a machine", portOpenScript, cobra.MinimumNArgs(2)))
	command.AddCommand(verb("close [[remote:]project:]machine port...", "Close ports on a machine", portCloseScript, cobra.MinimumNArgs(2)))
	list := verb("list [[remote:]project:]machine", "List a machine's open ports", portListScript, cobra.ExactArgs(1))
	list.Aliases = []string{"ls"}
	command.AddCommand(list)
	return command
}
