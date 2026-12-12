package cli

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"os"
	"sort"
	"strconv"
	"strings"

	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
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

// portDefaultFileScript writes $1 to tenant.DefaultPortPath, the port
// forwarder-setup and box.sh read when the guest API does not answer, or
// removes the file when $1 is -. box.sh trusts the file when the key is
// missing, so sc port default writes it only after the key is stored and
// removes it before the key goes: the file never names a port the key does
// not.
const portDefaultFileScript = `file=` + tenant.DefaultPortPath + `
if [ "$1" = - ]; then
  rm -f "$file"
else
  mkdir -p "${file%/*}"
  printf '%s\n' "$1" > "$file.new"
  chmod 0644 "$file.new"
  mv -f "$file.new" "$file"
fi`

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
	var stdout bytes.Buffer
	argv := append([]string{"exec", machine.Name, "--", "sh", "-ceu", script, "sh"}, args...)
	if err := runMachineIncus(ctx, config, target, argv, &stdout); err != nil {
		return nil, fmt.Errorf("machine %s:%s: %w", machineProject(machine), machine.Name, err)
	}
	return parseOpenList(stdout.String()), nil
}

// runMachineIncus runs `incus <argv>` in the Machine's Incus project with the
// user's restricted certificate.
func runMachineIncus(ctx context.Context, config commandConfig, target hostTarget, argv []string, stdout io.Writer) error {
	summary := target.summary
	if strings.TrimSpace(summary.InfraProject) == "" {
		live, err := requireV2Tenant(ctx, config)
		if err != nil {
			return err
		}
		summary = live
	}
	incusDir := resolveIncusDir(config.adminConfig.Remote)
	if incusDir == "" {
		return fmt.Errorf("no Sandcastle-managed Incus config found for remote %q; add one with: sc remote add", config.adminConfig.Remote)
	}
	runner := config.incusRunner
	if runner == nil {
		runner = runIncusCLI
	}
	env := append(os.Environ(), "INCUS_CONF="+incusDir, "INCUS_PROJECT="+summary.V2IncusProjectName(machineProject(target.machine)), "INCUS_REMOTE="+config.adminConfig.Remote)
	return runner(ctx, argv, env, nil, stdout, config.stderr)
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
	command.AddCommand(newPortDefaultCommand(config, opts))
	command.AddCommand(verb("open [[remote:]project:]machine port...", "Open ports on a machine", portOpenScript, cobra.MinimumNArgs(2)))
	command.AddCommand(verb("close [[remote:]project:]machine port...", "Close ports on a machine", portCloseScript, cobra.MinimumNArgs(2)))
	list := verb("list [[remote:]project:]machine", "List a machine's open ports", portListScript, cobra.ExactArgs(1))
	list.Aliases = []string{"ls"}
	command.AddCommand(list)
	return command
}

type portDefaultResult struct {
	Machine     string `json:"machine"`
	DefaultPort int    `json:"defaultPort"`
	// Stamped is false when the Machine has no meta.KeyV2DefaultPort and
	// DefaultPort is sidecarroute.DefaultPort.
	Stamped   bool  `json:"stamped"`
	OpenPorts []int `json:"openPorts,omitempty"`
}

func formatPortDefaultResult(result portDefaultResult) string {
	line := result.Machine + ": default port " + strconv.Itoa(result.DefaultPort)
	if !result.Stamped {
		line += " (Sandcastle's default)"
	}
	if result.OpenPorts == nil {
		return line
	}
	return line + "\n" + formatPortResult(portResult{Machine: result.Machine, OpenPorts: result.OpenPorts})
}

// newPortDefaultCommand reads or sets a Machine's default port, the instance
// key meta.KeyV2DefaultPort that sidecar routing sends the derived name to.
// It writes the key with `incus config set` and the user's restricted
// certificate, as sc tunnel and sc tailnet write theirs: a restricted project
// limits devices and security.* keys, not user.* keys. Setting opens the port
// first, so the route never points at a closed port, and never closes the old
// one.
func newPortDefaultCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	return &cobra.Command{
		Use:   "default [[remote:]project:]machine [port|default]",
		Short: "Show or set the port a machine's own name goes to",
		Long: `Without a port, prints the machine's default port: where the tenant sidecar
sends its derived name <machine>.<project domain>. With a port, stores it on
the machine: it opens the port, then stores ` + meta.KeyV2DefaultPort + `, then writes ` + tenant.DefaultPortPath + `.
"default" goes back to Sandcastle's default, ` + strconv.Itoa(sidecarroute.DefaultPort) + `. The port opened
before stays open; close it with sc port close. Setting needs a running machine.
On a Kitchen Box whose router is gone, "default" sends its name to 3000, where
nothing listens.`,
		Args: cobra.RangeArgs(1, 2),
		RunE: func(cmd *cobra.Command, args []string) error {
			want, reset := 0, false
			if len(args) == 2 {
				if args[1] == "default" {
					reset = true
				} else {
					port, err := parsePortNumber(args[1])
					if err != nil {
						return err
					}
					want = port
				}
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
			machine := target.machine
			name := machineProject(machine) + ":" + machine.Name
			if len(args) == 2 && !machine.Running {
				return fmt.Errorf("machine %s is stopped; start it with: sc start %s", name, name)
			}
			var stored bytes.Buffer
			if err := runMachineIncus(cmd.Context(), bound, target, []string{"config", "get", machine.Name, meta.KeyV2DefaultPort}, &stored); err != nil {
				return fmt.Errorf("machine %s: read its default port: %w", name, err)
			}
			have := meta.DefaultPortFromConfig(map[string]string{meta.KeyV2DefaultPort: stored.String()})
			result := portDefaultResult{Machine: name, DefaultPort: meta.Machine{DefaultPort: have}.EffectiveDefaultPort(), Stamped: have != 0}
			if len(args) == 1 {
				return writeOutput(bound.stdout, opts.output, formatPortDefaultResult(result), result)
			}
			if reset {
				want = sidecarroute.DefaultPort
				if _, err := runMachinePortScript(cmd.Context(), bound, target, portDefaultFileScript, []string{"-"}); err != nil {
					return err
				}
			}
			open, err := runMachinePortScript(cmd.Context(), bound, target, portOpenScript, []string{strconv.Itoa(want)})
			if err != nil {
				return err
			}
			if !reset && have != 0 && have != want {
				if _, err := runMachinePortScript(cmd.Context(), bound, target, portDefaultFileScript, []string{"-"}); err != nil {
					return err
				}
			}
			switch {
			case reset && strings.TrimSpace(stored.String()) != "":
				err = runMachineIncus(cmd.Context(), bound, target, []string{"config", "unset", machine.Name, meta.KeyV2DefaultPort}, io.Discard)
			case !reset && have != want:
				err = runMachineIncus(cmd.Context(), bound, target, []string{"config", "set", machine.Name, meta.KeyV2DefaultPort + "=" + strconv.Itoa(want)}, io.Discard)
			}
			if err != nil {
				return fmt.Errorf("machine %s: store its default port: %w", name, err)
			}
			if !reset {
				if _, err := runMachinePortScript(cmd.Context(), bound, target, portDefaultFileScript, []string{strconv.Itoa(want)}); err != nil {
					return err
				}
			}
			result = portDefaultResult{Machine: name, DefaultPort: want, Stamped: !reset, OpenPorts: open}
			return writeOutput(bound.stdout, opts.output, formatPortDefaultResult(result), result)
		},
	}
}
