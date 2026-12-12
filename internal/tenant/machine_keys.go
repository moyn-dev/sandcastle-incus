package tenant

import (
	"fmt"
	"regexp"
	"strings"
)

// MachineKeyState says whether one Machine's sshd reads the Tenant Authorized
// Keys from the sc-keys volume (ADR-0034). It is derived from the Machine on
// every check and stored nowhere. The first six constants are in the order
// the pieces build on each other, and a Machine is in the first state that
// applies: the volume's mount, the sshd setup, what sshd then resolves, the
// key file, and its owner and modes.
type MachineKeyState string

const (
	// MachineKeysMountMissing: nothing is mounted at /.sc/keys. The project
	// has no sc-keys volume or device yet, or a VM did not take the device.
	// The sshd setup is never installed in this state: its start-up wait
	// would hold every sshd start for the full timeout.
	MachineKeysMountMissing MachineKeyState = "mount-missing"
	// MachineKeysNotInstalled: the sshd drop-in or the mount wait is absent
	// or is not the one this release writes.
	MachineKeysNotInstalled MachineKeyState = "not-installed"
	// MachineKeysNotEffective: both files are there, but sshd does not
	// resolve the key file for the login user, resolves it for root as well,
	// has not reloaded since the drop-in was written, or systemd has not
	// loaded the mount wait.
	MachineKeysNotEffective MachineKeyState = "installed-not-effective"
	// MachineKeysFileMissing: sshd is set up, the volume holds no key file
	// for the login user.
	MachineKeysFileMissing MachineKeyState = "file-missing"
	// MachineKeysFileRefused: the key file is there, but sshd's StrictModes
	// refuses its owner or modes, or the login user cannot read it. A host
	// without idmapped mounts shows a file written after the attach as
	// 65534:65534, which is this state.
	MachineKeysFileRefused MachineKeyState = "file-refused"
	// MachineKeysEffective: a key in the published file logs in.
	MachineKeysEffective MachineKeyState = "effective"

	// The remaining states are not read from inside the Machine.

	// MachineKeysStopped: the Machine is not running and was not checked.
	MachineKeysStopped MachineKeyState = "stopped"
	// MachineKeysRunning: the Machine runs and its sshd setup was not read.
	// A revoke's strip reports it: the strip only removes keys, and a check
	// of sshd would cost every Machine a second exec.
	MachineKeysRunning MachineKeyState = "running"
	// MachineKeysBare: a --bare Machine has no login user and no sshd.
	MachineKeysBare MachineKeyState = "bare"
	// MachineKeysUnknown: the check could not run or its answer could not be
	// read; the detail has the cause.
	MachineKeysUnknown MachineKeyState = "unknown"
)

// Settled reports whether a fleet run has nothing left to do for a Machine
// in this state.
func (s MachineKeyState) Settled() bool {
	return s == MachineKeysEffective || s == MachineKeysStopped || s == MachineKeysBare || s == MachineKeysRunning
}

// Repair names the command that moves a Machine out of this state, "" when
// there is none to run. machine is a reference `sc fix` accepts.
func (s MachineKeyState) Repair(tenantName string, machine string) string {
	publish := "the operator runs: sc-adm tenant keys-sync " + tenantName
	switch s {
	case MachineKeysMountMissing:
		return publish + " (a VM that still lacks the mount afterwards needs a restart), then: sc fix " + machine + " --only " + MachineKeysFixupName
	case MachineKeysNotInstalled, MachineKeysNotEffective:
		return "sc fix " + machine + " --only " + MachineKeysFixupName
	case MachineKeysFileMissing, MachineKeysFileRefused:
		return publish
	case MachineKeysStopped:
		return "start the Machine, then: sc fix " + machine + " --only " + MachineKeysFixupName
	default:
		return ""
	}
}

// MachineKeysFixupName is the name of the `sc fix` fixup, and the prefix of
// the line the scripts report their state on.
const MachineKeysFixupName = "authorized-keys"

// MachineKeyCheck is what a check or an apply reported for one Machine.
type MachineKeyCheck struct {
	State  MachineKeyState `json:"state"`
	Detail string          `json:"detail,omitempty"`
}

// MachineKeyStatus is one Machine's row of a key migration or a revoke.
//
// It answers two questions that do not depend on each other. State says
// whether sshd reads the published key file. RevokedKeys counts what the
// login user's own authorized_keys files still hold of the tenant's removed
// keys. A Machine in any state can hold any number of them, and the operator
// needs the number, so the count stands beside the state and is no state of
// its own. Settled is the one place that reads both.
type MachineKeyStatus struct {
	Tenant       string `json:"tenant"`
	IncusProject string `json:"incusProject"`
	Machine      string `json:"machine"`
	Type         string `json:"type"`
	// State is read from the Machine after any apply, never assumed.
	State MachineKeyState `json:"state"`
	// Before is the state the apply found; empty when nothing was applied.
	Before MachineKeyState `json:"before,omitempty"`
	Detail string          `json:"detail,omitempty"`
	// RevokedKeys is nil when the Machine gave no report: it is stopped or
	// bare, the tenant's strip list could not be built, or the list is empty
	// and a revoke had nothing to remove.
	RevokedKeys *RevokedKeysReport `json:"revokedKeys,omitempty"`
	// RevokedKeysError is why a running Machine gave no report, or one that
	// does not cover every file.
	RevokedKeysError string `json:"revokedKeysError,omitempty"`
	// RevokedKeysNote is why the unmanaged lines of a Machine were not
	// counted while the tenant has no revoked key. Nothing was to be removed,
	// so it fails no run.
	RevokedKeysNote string `json:"revokedKeysNote,omitempty"`
}

// Suspension is what taking a user's keys out of the Shared Tenants did.
type Suspension struct {
	// Tenants are the Shared Tenants that list the user. Their keys were,
	// or may have been, tombstoned, so each of them is to be stripped.
	Tenants []string
	// Unrendered is set when a tenant stored the tombstones and then failed
	// to render its profiles. The suspension holds; the tenant needs
	// `sc-adm tenant rerender`.
	Unrendered error
}

// Settled reports whether a fleet run has nothing left to do for the
// Machine: sshd reads the key file and no revoked key is left.
func (s MachineKeyStatus) Settled() bool {
	return s.State.Settled() && s.RevokedKeysSettled()
}

// RevokedKeysSettled reports whether the Machine was asked, where it could
// be, and holds no revoked key.
func (s MachineKeyStatus) RevokedKeysSettled() bool {
	return s.RevokedKeysError == "" && (s.RevokedKeys == nil || s.RevokedKeys.Present == 0)
}

// Text is the row as the CLI prints it and the Auth App logs it: one line,
// then one indented line per revoked or unmanaged key.
func (s MachineKeyStatus) Text() string {
	state := string(s.State)
	if !s.State.Settled() {
		state = strings.ToUpper(state)
	}
	line := s.IncusProject + "/" + s.Machine + " (" + s.Type + "): " + state
	if s.Before != "" {
		line += " (was " + string(s.Before) + ")"
	}
	if s.Detail != "" {
		line += ": " + s.Detail
	}
	if s.RevokedKeysError != "" {
		line += "; REVOKED KEYS NOT CHECKED: " + s.RevokedKeysError
	}
	if s.RevokedKeysNote != "" {
		line += "; unmanaged lines not counted: " + s.RevokedKeysNote
	}
	if report := s.RevokedKeys; report != nil {
		line += fmt.Sprintf("; revoked keys: %d removed, ", report.Removed)
		if report.Present > 0 {
			line += fmt.Sprintf("%d STILL PRESENT", report.Present)
		} else {
			line += "none present"
		}
		if report.Unmanaged > 0 {
			line += fmt.Sprintf(", %d unmanaged line(s)", report.Unmanaged)
		}
		for _, detail := range report.Lines {
			line += "\n    " + detail
		}
	}
	return line
}

var machineKeyStateLine = regexp.MustCompile(`^` + MachineKeysFixupName + `: ([a-z-]+)(?: \((.*)\))?$`)

// ParseMachineKeyCheck reads the state line a Machine key script ends with.
// Only the six states a Machine can report about itself are accepted.
func ParseMachineKeyCheck(output string) (MachineKeyCheck, error) {
	lines := strings.Split(strings.TrimSpace(output), "\n")
	for i := len(lines) - 1; i >= 0; i-- {
		match := machineKeyStateLine.FindStringSubmatch(strings.TrimSpace(lines[i]))
		if match == nil {
			continue
		}
		state := MachineKeyState(match[1])
		switch state {
		case MachineKeysMountMissing, MachineKeysNotInstalled, MachineKeysNotEffective,
			MachineKeysFileMissing, MachineKeysFileRefused, MachineKeysEffective:
			return MachineKeyCheck{State: state, Detail: match[2]}, nil
		}
		return MachineKeyCheck{}, fmt.Errorf("the Machine reported an unknown %s state %q", MachineKeysFixupName, match[1])
	}
	return MachineKeyCheck{}, fmt.Errorf("the Machine reported no %s state", MachineKeysFixupName)
}

const (
	// SSHDKeysDropInPath makes sshd read the published key file. sshd keeps
	// the first value it reads for a directive; inside a Match block the
	// value still overrides a global one from any file.
	SSHDKeysDropInPath = "/etc/ssh/sshd_config.d/50-sandcastle-keys.conf"
	// sshdKeysWaitFile is the systemd drop-in of the ssh service that holds
	// sshd back until /.sc/keys is mounted.
	sshdKeysWaitFile = "50-sc-keys-wait.conf"
	// SSHDKeysWaitPath is where it lives on the images cloud-init is rendered
	// for, whose service is ssh.service.
	SSHDKeysWaitPath = "/etc/systemd/system/ssh.service.d/" + sshdKeysWaitFile
	// sshdKeysAuthorizedKeysFile is the value sshd resolves for the login
	// user. The first two entries are OpenSSH's default, so every key that
	// logs in today still does; .ssh/authorized_keys2 stays for that reason.
	sshdKeysAuthorizedKeysFile = ".ssh/authorized_keys .ssh/authorized_keys2 " + SCKeysPath + "/%u"
)

var machineKeyLoginUser = regexp.MustCompile(`^[a-z_][a-z0-9_-]{0,31}$`)

// SSHDKeysSetup is the sshd setup of one login user: the two files a Machine
// carries and the scripts that install and check them. Cloud-init, `sc fix`
// and `sc-adm tenant keys-migrate` all render from this one value.
type SSHDKeysSetup struct {
	loginUser string
	// root prefixes every path the scripts touch. It is empty outside the
	// tests, which run the scripts against a directory tree of their own.
	root string
}

// NewSSHDKeysSetup refuses a login user that is not a plain unix name: the
// name is written into an sshd Match pattern and into a root shell script.
func NewSSHDKeysSetup(loginUser string) (SSHDKeysSetup, error) {
	if !machineKeyLoginUser.MatchString(loginUser) {
		return SSHDKeysSetup{}, fmt.Errorf("login user %q is not a plain unix user name, so no sshd Match block can name it", loginUser)
	}
	return SSHDKeysSetup{loginUser: loginUser}, nil
}

// DropIn is the content of SSHDKeysDropInPath. The Match block ends with the
// file, so root and every other unix user keep sshd's default, and a file
// planted on the volume under another name is never read.
func (s SSHDKeysSetup) DropIn() string {
	return "# Sandcastle: sshd also reads the Tenant Authorized Keys (ADR-0034).\n" +
		"# Written by cloud-init and by `sc fix --only " + MachineKeysFixupName + "`; edits are overwritten.\n" +
		"Match User " + s.loginUser + "\n" +
		"    AuthorizedKeysFile " + sshdKeysAuthorizedKeysFile + "\n"
}

// SSHDKeysWaitUnit is the content of the systemd drop-in. A VM's agent mounts
// /.sc/keys about 1.5 s after sshd would first serve, and a login refused in
// that window costs the client OpenSSH's 16 s source penalty. sshd therefore
// starts only once the mount is there, or after 30 s without it: the keys in
// ~/.ssh/authorized_keys must keep working when the volume is gone. systemd
// expands a single $ itself, hence $$.
const SSHDKeysWaitUnit = `# Sandcastle: sshd starts once the Tenant Authorized Keys volume is mounted (ADR-0034).
[Service]
ExecStartPre=-/bin/sh -c 'command -v mountpoint >/dev/null || exit 0; i=0; while ! mountpoint -q ` + SCKeysPath + ` && [ $$i -lt 300 ]; do i=$$((i+1)); sleep 0.1; done; mountpoint -q ` + SCKeysPath + ` || echo "sc-keys: ` + SCKeysPath + ` not mounted after 30s, starting sshd anyway"'
`

// sshdKeysActivate makes systemd and sshd load the two files. An sshd that
// refuses the configuration loses the drop-in again instead of its next
// start. service is the unit name without the suffix and dropIn the file's
// path, or shell expansions of them. The text holds no double quote:
// cloud-init embeds it in one.
func sshdKeysActivate(service string, dropIn string) string {
	return "systemctl daemon-reload; " +
		"if sshd -t; then systemctl try-reload-or-restart " + service + "; " +
		"else rm -f " + dropIn + "; echo 'sandcastle: sshd refused the Tenant Authorized Keys drop-in, removed it' >&2; fi"
}

// writeFiles is a cloud-init write_files fragment (entries only). write_files
// runs before the openssh-server package is installed, so on an image
// without sshd the first start already reads the drop-in.
func (s SSHDKeysSetup) writeFiles() string {
	return "  - path: " + SSHDKeysDropInPath + "\n    permissions: '0644'\n    content: |\n" + indentBlock(s.DropIn(), 6) +
		"  - path: " + SSHDKeysWaitPath + "\n    permissions: '0644'\n    content: |\n" + indentBlock(SSHDKeysWaitUnit, 6)
}

// sshdKeysRuncmd is the cloud-init runcmd entry for an image whose sshd
// already runs when cloud-init writes the files.
var sshdKeysRuncmd = "  - [sh, -c, \"" + sshdKeysActivate("ssh", SSHDKeysDropInPath) + "\"]\n"

// sshdKeysCloudInit returns the write_files and runcmd fragments for a login
// user, both empty for a name no Match block can carry: such a Machine boots
// as it did before and `sc fix` names the reason.
func sshdKeysCloudInit(loginUser string) (writeFiles string, runcmd string) {
	setup, err := NewSSHDKeysSetup(loginUser)
	if err != nil {
		return "", ""
	}
	return setup.writeFiles(), sshdKeysRuncmd
}

// CheckScript is a read-only /bin/sh script, run as root, that derives the
// Machine's MachineKeyState and ends with the state line. It exits 0 for
// every state and non-zero only when it could not look.
func (s SSHDKeysSetup) CheckScript() string {
	return s.scriptHead() + `sc_keys_state
sc_keys_report
`
}

// ApplyScript is the idempotent /bin/sh script, run as root, that installs
// the sshd setup on a Machine created before cloud-init carried it, and then
// reports the state like CheckScript. It writes no key and removes none.
// Every file is moved into place whole, and a run that stops anywhere leaves
// a state the check names and the next run completes. It exits non-zero only
// when the setup itself is not in effect afterwards; a missing mount or key
// file is the publication's to repair and is reported, not failed.
func (s SSHDKeysSetup) ApplyScript() string {
	return s.scriptHead() + `sc_keys_install() {
  if ! sshd -t; then
    echo "  ! sshd -t already fails before any change; nothing was written"
    return 1
  fi
  mkdir -p "$(dirname "$WAIT")" "$(dirname "$DROPIN")"
  want_wait > "$WAIT.sc-tmp" && chmod 0644 "$WAIT.sc-tmp" && mv "$WAIT.sc-tmp" "$WAIT" || return 1
  want_dropin > "$DROPIN.sc-tmp" && chmod 0644 "$DROPIN.sc-tmp" && mv "$DROPIN.sc-tmp" "$DROPIN" || return 1
  echo "  + wrote $DROPIN and $WAIT"
  ` + sshdKeysActivate(`$SVC`, `$DROPIN`) + `
}
sc_keys_state
case "$state" in
  not-installed|installed-not-effective)
    sc_keys_install || true
    sc_keys_state
    ;;
  mount-missing)
    echo "  - nothing installed: sshd would wait 30s for $KEYS at every start"
    ;;
  *)
    echo "  = the sshd setup is already in effect"
    ;;
esac
sc_keys_report
case "$state" in not-installed|installed-not-effective) exit 1 ;; esac
`
}

func (s SSHDKeysSetup) scriptHead() string {
	return `set -u
PATH="$PATH:/usr/sbin:/sbin"
U='` + s.loginUser + `'
ROOT='` + s.root + `'
KEYS=$ROOT` + SCKeysPath + `
DROPIN=$ROOT` + SSHDKeysDropInPath + `
WANT_FILES='` + sshdKeysAuthorizedKeysFile + `'
SVC=ssh
systemctl cat ssh.service >/dev/null 2>&1 || { systemctl cat sshd.service >/dev/null 2>&1 && SVC=sshd; }
WAIT=$ROOT/etc/systemd/system/$SVC.service.d/` + sshdKeysWaitFile + `
if ! id -u "$U" >/dev/null 2>&1; then
  echo "login user $U does not exist on this Machine"
  exit 3
fi
want_dropin() {
  cat <<'SC_KEYS_EOF'
` + s.DropIn() + `SC_KEYS_EOF
}
want_wait() {
  cat <<'SC_KEYS_EOF'
` + SSHDKeysWaitUnit + `SC_KEYS_EOF
}
sshd_files_for() {
  sshd -T -C "user=$1,host=x,addr=127.0.0.1" 2>/dev/null | sed -n 's/^authorizedkeysfile //p'
}
# sshd's StrictModes walks from the key file up to /: each must belong to
# root or the login user and be writable by nobody else.
sc_keys_refused() {
  uid="$(id -u "$U")"
  p="$KEYS/$U"
  while :; do
    owner="$(stat -c %u "$p")"; group="$(stat -c %g "$p")"; mode="$(stat -c %a "$p")"
    if [ "$owner" != 0 ] && [ "$owner" != "$uid" ]; then
      echo "$p belongs to $owner:$group, sshd StrictModes needs root or $U"; return 0
    fi
    if [ $(( 0$mode & 022 )) -ne 0 ]; then
      echo "$p has mode $mode, sshd StrictModes refuses group or world write"; return 0
    fi
    [ "$p" = "${ROOT:-/}" ] && break
    p="$(dirname "$p")"
  done
  if [ ! -f "$KEYS/$U" ]; then echo "$KEYS/$U is not a regular file"; return 0; fi
  if ! runuser -u "$U" -- cat "$KEYS/$U" >/dev/null 2>&1; then
    echo "$U cannot read $KEYS/$U"; return 0
  fi
  return 1
}
sc_keys_state() {
  detail=""
  if ! mountpoint -q "$KEYS"; then
    state=mount-missing
    if want_dropin | cmp -s - "$DROPIN"; then detail="nothing is mounted at $KEYS; the sshd drop-in is installed"
    else detail="nothing is mounted at $KEYS; the sshd drop-in is not installed"; fi
    return
  fi
  if ! want_dropin | cmp -s - "$DROPIN"; then
    state=not-installed; detail="$DROPIN is absent or not the one this release writes"; return
  fi
  if ! want_wait | cmp -s - "$WAIT"; then
    state=not-installed; detail="$WAIT is absent or not the one this release writes"; return
  fi
  state=installed-not-effective
  got="$(sshd_files_for "$U")"
  if [ "$got" != "$WANT_FILES" ]; then
    detail="sshd resolves AuthorizedKeysFile '$got' for $U, not '$WANT_FILES'"; return
  fi
  case "$(sshd_files_for root)" in *"` + SCKeysPath + `"*)
    detail="sshd reads $KEYS for root as well: the Match block does not scope the drop-in"; return ;;
  esac
  if ! systemctl show "$SVC.service" -p ExecStartPre 2>/dev/null | grep -q "mountpoint -q ` + SCKeysPath + `"; then
    detail="systemd has not loaded $WAIT (systemctl daemon-reload)"; return
  fi
  if [ "$(systemctl show "$SVC.service" -p ActiveState --value 2>/dev/null)" = active ]; then
    loaded="$(date -d "$(systemctl show "$SVC.service" -p StateChangeTimestamp --value)" +%s 2>/dev/null || true)"
    written="$(stat -c %Y "$DROPIN")"
    if [ -n "$loaded" ] && [ "$written" -gt "$loaded" ]; then
      detail="the running sshd started or reloaded before $DROPIN was written"; return
    fi
  fi
  if [ ! -e "$KEYS/$U" ]; then
    state=file-missing; detail="$KEYS/$U does not exist: the Tenant Authorized Keys are not published to this project"; return
  fi
  if detail="$(sc_keys_refused)"; then state=file-refused; return; fi
  state=effective; detail=""
}
sc_keys_report() {
  if [ -n "$detail" ]; then echo "` + MachineKeysFixupName + `: $state ($detail)"; else echo "` + MachineKeysFixupName + `: $state"; fi
}
`
}
