package tenant

import (
	"fmt"
	"regexp"
	"strconv"
	"strings"
)

// RevokedKeysName is the prefix of the line a strip script ends with.
const RevokedKeysName = "revoked-keys"

// KeyStrip is the strip of one login user's ~/.ssh/authorized_keys and
// ~/.ssh/authorized_keys2: the list, and the scripts that count or remove the
// listed keys on a Machine. `sc-adm tenant keys-migrate` and every revoke
// render from this one value.
type KeyStrip struct {
	loginUser string
	list      KeyStripList
	// root prefixes every path the scripts touch. It is empty outside the
	// tests, which run the scripts against a directory tree of their own.
	root string
}

// NewKeyStrip refuses a login user that is not a plain unix name: the name
// is written into a root shell script.
func NewKeyStrip(loginUser string, list KeyStripList) (KeyStrip, error) {
	if !machineKeyLoginUser.MatchString(loginUser) {
		return KeyStrip{}, fmt.Errorf("login user %q is not a plain unix user name", loginUser)
	}
	return KeyStrip{loginUser: loginUser, list: list}, nil
}

// Revoked is how many keys the strip looks for.
func (s KeyStrip) Revoked() int { return len(s.list.revoked) }

// Input is the scripts' standard input: one "strip <fingerprint> <type>
// <data>" line per revoked key and one "keep <type> <data>" line per key of
// the current set. It travels on stdin because a full list of RSA keys is
// longer than the kernel lets one argument be.
func (s KeyStrip) Input() string {
	var input strings.Builder
	for _, key := range s.list.current {
		input.WriteString("keep " + key + "\n")
	}
	for _, entry := range s.list.revoked {
		fingerprint := SSHKeyFingerprint(entry.Key)
		if fingerprint == "" {
			fingerprint = "SHA256:unknown"
		}
		input.WriteString("strip " + fingerprint + " " + entry.Key + "\n")
	}
	return input.String()
}

// Command is the command to run as root in a Machine, with Input on its
// standard input. Without remove it counts the revoked keys and the unmanaged
// lines in the login user's two files and changes nothing. With remove it
// takes out every line whose key is revoked, wherever the line stands and
// whatever options it carries. Both end with the report line and exit
// non-zero when a file could not be read or rewritten.
//
// The work runs as the login user, not as root: ~/.ssh belongs to that user,
// who could swap a file for a symlink while root follows it.
//
// A line stays when its key is in the current set. A revoked key that the
// key file mounted at /.sc/keys still holds also stays and is reported as
// present: either the key was granted again while the strip was on its way,
// or the publication failed and sshd accepts the key anyway. Every other
// line, comments and the old Sandcastle marker lines included, is written
// back as it was.
//
// A file is replaced by a rename of a temporary file in its own directory
// that already has its owner and mode, so sshd reads the old file or the new
// one, and a run that stops anywhere leaves the old one. The directory is
// locked against a second strip and the per-Machine key write.
func (s KeyStrip) Command(remove bool) []string {
	mode := "check"
	if remove {
		mode = "remove"
	}
	return []string{"/bin/sh", "-c", keyStripAsLoginUser, "sc-key-strip", s.loginUser, s.script(mode)}
}

// keyStripAsLoginUser runs the script in $2 as the user in $1.
const keyStripAsLoginUser = `PATH="$PATH:/usr/sbin:/sbin"
if ! uid="$(id -u "$1" 2>/dev/null)"; then
  echo "login user $1 does not exist on this Machine"
  exit 3
fi
[ "$(id -u)" = "$uid" ] && exec /bin/sh -c "$2"
exec runuser -u "$1" -- /bin/sh -c "$2"`

func (s KeyStrip) script(mode string) string {
	return `set -u
PATH="$PATH:/usr/sbin:/sbin"
U='` + s.loginUser + `'
ROOT='` + s.root + `'
MODE=` + mode + `
PUBLISHED=$ROOT` + SCKeysPath + `/$U
home="$(getent passwd "$U" | cut -d: -f6)"
[ -n "$home" ] || home="/home/$U"
SSH_DIR=$ROOT$home/.ssh
WORK="$(mktemp -d)" || exit 4
trap 'rm -rf "$WORK"' EXIT
cat > "$WORK/list"
present=0; removed=0; unmanaged=0; failed=0
` + keyStripFileFunc + `
if [ -d "$SSH_DIR" ]; then
  if command -v flock >/dev/null 2>&1; then
    exec 9<"$SSH_DIR"
    if ! flock -w 60 9; then
      echo "  ! $SSH_DIR is locked by another key write for more than 60s"
      exit 4
    fi
  fi
  [ "$MODE" = remove ] && rm -f "$SSH_DIR"/` + keyStripTempPrefix + `*
  sc_strip_file authorized_keys
  sc_strip_file authorized_keys2
fi
echo "` + RevokedKeysName + `: present=$present removed=$removed unmanaged=$unmanaged"
[ "$failed" = 0 ]
`
}

// keyStripTempPrefix names the temporary file of a rewrite. A run that was
// killed leaves one behind, and the next run removes it.
const keyStripTempPrefix = ".sc-strip."

// keyStripFileFunc reads one authorized_keys file. An authorized_keys line is
// "[options] <type> <data> [comment]"; options may hold quoted blanks, so the
// key is found the way sshd finds it: at the start of the line when the first
// word is a key type, else after the first blank outside quotes. parse must
// agree with SSHKeyMaterial on every line; TestScriptAndSetAgreeOnTheKeyOfALine
// holds them together.
const keyStripFileFunc = `sc_strip_file() {
  name="$1"
  f="$SSH_DIR/$name"
  [ -e "$f" ] || return 0
  f="$(readlink -f "$f")"
  if [ ! -f "$f" ]; then
    echo "  ! ~/.ssh/$name is not a regular file and was not read"
    failed=1
    return 0
  fi
  : > "$WORK/report"; : > "$WORK/unmanaged"; : > "$WORK/counts"
  if ! awk -v mode="$MODE" -v name="$name" -v list="$WORK/list" -v published="$PUBLISHED" \
      -v report="$WORK/report" -v unm="$WORK/unmanaged" -v counts="$WORK/counts" '
function clean(s) { gsub(/[^ -~]/, "?", s); return s }
function parse(line,   n, i, c, q, f) {
  K = ""; C = ""; NOKEY = 1
  sub(/\r$/, "", line); sub(/^[ \t]+/, "", line)
  if (line == "" || substr(line, 1, 1) == "#") return
  NOKEY = 0
  n = split(line, f, /[ \t]+/)
  if (n < 2) return
  if (f[1] !~ /^(ssh-|ecdsa-|sk-)/) {
    q = 0
    for (i = 1; i <= length(line); i++) {
      c = substr(line, i, 1)
      if (c == "\\" && substr(line, i + 1, 1) == "\"") { i++; continue }
      if (c == "\"") q = !q
      else if (!q && (c == " " || c == "\t")) break
    }
    line = substr(line, i + 1); sub(/^[ \t]+/, "", line)
    n = split(line, f, /[ \t]+/)
    if (n < 2 || f[1] !~ /^(ssh-|ecdsa-|sk-)/) return
  }
  K = f[1] " " f[2]
  for (i = 3; i <= n; i++) C = C (i > 3 ? " " : "") f[i]
}
BEGIN {
  gone = 0; held = 0; other = 0
  while ((getline line < list) > 0) {
    n = split(line, f, " ")
    if (f[1] == "keep" && n == 3) keep[f[2] " " f[3]] = 1
    if (f[1] == "strip" && n == 4) { strip[f[3] " " f[4]] = f[2]; data[f[4]] = f[3] " " f[4] }
  }
  while ((getline line < published) > 0) { parse(line); if (K != "") pub[K] = 1 }
}
{
  parse($0)
  if (K != "" && (K in keep)) { print; next }
  # A key line this parser cannot read must not hide a revoked key: any word
  # that is the data of one makes the line hold it. A line whose key was read
  # is judged by that key alone, and a comment is no key line.
  if (K == "" && !NOKEY) {
    n = split($0, w, /[ \t\r]+/)
    for (i = 1; i <= n; i++) if (w[i] in data) { K = data[w[i]]; C = "found by its data"; break }
  }
  if (K == "") { print; next }
  if (K in strip) {
    if (K in pub) {
      held++
      print "  ! revoked " strip[K] " (" clean(C) ") in ~/.ssh/" name " is still in the published key file and was kept; publish with: sc-adm tenant keys-sync" > report
      print; next
    }
    if (mode == "remove") { gone++; print "  - removed " strip[K] " (" clean(C) ") from ~/.ssh/" name > report; next }
    held++
    print "  ! revoked " strip[K] " (" clean(C) ") in ~/.ssh/" name > report
    print; next
  }
  if (K in pub) { print; next }
  other++
  print K " " clean(C) > unm
  print
}
END { print gone, held, other > counts }' "$f" > "$WORK/out"; then
    echo "  ! ~/.ssh/$name could not be read"
    failed=1
    return 0
  fi
  read -r gone held other < "$WORK/counts" || { failed=1; return 0; }
  present=$((present + held))
  unmanaged=$((unmanaged + other))
  if [ "$other" != 0 ]; then
    if prints="$(ssh-keygen -lf "$WORK/unmanaged" 2>/dev/null)" && [ "$(printf '%s\n' "$prints" | wc -l)" -eq "$other" ]; then
      printf '%s\n' "$prints" | while IFS= read -r print; do echo "  ? unmanaged ${print#* } in ~/.ssh/$name"; done
    else
      while IFS= read -r line; do
        printf '%s\n' "$line" > "$WORK/one"
        if print="$(ssh-keygen -lf "$WORK/one" 2>/dev/null)"; then
          echo "  ? unmanaged ${print#* } in ~/.ssh/$name"
        else
          echo "  ? unmanaged ${line%% *} ($(printf '%s\n' "$line" | cut -d' ' -f3-)) in ~/.ssh/$name"
        fi
      done < "$WORK/unmanaged"
    fi
  fi
  if [ "$gone" = 0 ]; then
    cat "$WORK/report"
    return 0
  fi
  if tmp="$(mktemp "$(dirname "$f")/` + keyStripTempPrefix + `XXXXXX")" &&
     cat "$WORK/out" > "$tmp" &&
     chown "$(stat -c %u:%g "$f")" "$tmp" && chmod "$(stat -c %a "$f")" "$tmp" &&
     mv -f "$tmp" "$f"; then
    cat "$WORK/report"
    removed=$((removed + gone))
  else
    [ -n "${tmp:-}" ] && rm -f "$tmp"
    echo "  ! ~/.ssh/$name could not be rewritten; its $gone revoked key(s) are still there"
    present=$((present + gone))
    failed=1
  fi
}`

// RevokedKeysReport is what a strip script reported for one Machine.
type RevokedKeysReport struct {
	// Present is how many revoked keys the files hold after the run.
	Present int `json:"present"`
	// Removed is how many the run took out.
	Removed int `json:"removed"`
	// Unmanaged is how many key lines are neither in the current set nor
	// revoked: hand-added keys, and keys removed before tombstones existed.
	// A strip never removes them.
	Unmanaged int `json:"unmanaged"`
	// Lines names each of them by fingerprint and comment, never by key.
	Lines []string `json:"lines,omitempty"`
}

var revokedKeysLine = regexp.MustCompile(`^` + RevokedKeysName + `: present=(\d+) removed=(\d+) unmanaged=(\d+)$`)

// ParseRevokedKeysReport reads the report line a strip script ends with and
// the detail lines before it.
func ParseRevokedKeysReport(output string) (RevokedKeysReport, error) {
	lines := strings.Split(strings.TrimRight(output, "\n"), "\n")
	for i := len(lines) - 1; i >= 0; i-- {
		match := revokedKeysLine.FindStringSubmatch(strings.TrimSpace(lines[i]))
		if match == nil {
			continue
		}
		var report RevokedKeysReport
		report.Present, _ = strconv.Atoi(match[1])
		report.Removed, _ = strconv.Atoi(match[2])
		report.Unmanaged, _ = strconv.Atoi(match[3])
		for _, line := range lines[:i] {
			if strings.HasPrefix(line, "  ") && strings.TrimSpace(line) != "" {
				report.Lines = append(report.Lines, strings.TrimSpace(line))
			}
		}
		return report, nil
	}
	return RevokedKeysReport{}, fmt.Errorf("the Machine reported no %s line", RevokedKeysName)
}
