package tenant

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"sort"
	"strings"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
)

// KeyFacts is everything the Tenant Authorized Keys are derived from, already
// read from storage. Tests build it by hand.
type KeyFacts struct {
	// LoginUser is the one unix user every Machine of the tenant logs in as;
	// DefaultV2UnixUser when empty.
	LoginUser  string
	TenantKeys []string
	// Members may come in any order; the derivation sorts them by name.
	Members    []MemberKeys
	KitchenKey string
}

// MemberKeys is one Tenant Member's User SSH Public Keys, read off the
// member's Personal Tenant.
type MemberKeys struct {
	Member string
	Keys   []string
	// Suspended: the member was taken off the Login Allowlist
	// (meta.KeyV2Suspended on the Personal Tenant). The membership stays, the
	// keys grant nothing until the user is allowlisted again.
	Suspended bool
}

// KeySetID is the content identity of a set: "sha256:<hex>" over the body of
// its key file, every byte after the header line.
type KeySetID string

// KeyFileMode is the mode the key file is published with. sshd's StrictModes
// refuses a group- or world-writable file.
const KeyFileMode = 0o644

// KeyFile is the published form of a set: one file named after the login
// user, which sshd reads as /.sc/keys/%u.
type KeyFile struct {
	Name    string
	Content []byte
	Mode    int
}

// ErrKeyFileTorn means the header digest does not match the body: a reader
// saw a half-written file, or someone edited it. Such a file is never current.
var ErrKeyFileTorn = errors.New("tenant authorized keys file does not match its header digest")

const (
	keyFileMagic   = "sandcastle-authorized-keys"
	keyFileVersion = "1"
	keyFileNotice  = "# Tenant Authorized Keys. Written by Sandcastle. Edits are overwritten."
	keyOriginLine  = "# origin "
)

type keyOrigin struct {
	member  string
	kitchen bool
}

func (o keyOrigin) String() string {
	switch {
	case o.kitchen:
		return "kitchen"
	case o.member != "":
		return "member " + o.member
	default:
		return "tenant"
	}
}

type authorizedKey struct {
	line   string
	origin keyOrigin
}

// AuthorizedKeys is the Tenant Authorized Keys value. It is built only by
// DeriveAuthorizedKeys (the desired set) and ParseKeyFile (an observed file).
type AuthorizedKeys struct {
	loginUser string
	entries   []authorizedKey
	id        KeySetID
}

// DeriveAuthorizedKeys is the single definition of the set: the tenant's own
// keys, then every member's keys with members sorted by name and suspended
// members left out, then the Kitchen's key. Lines are trimmed, blank lines dropped, and an exact
// duplicate line keeps its first place, as meta.FormatSSHKeys does.
func DeriveAuthorizedKeys(facts KeyFacts) AuthorizedKeys {
	loginUser := strings.TrimSpace(facts.LoginUser)
	if loginUser == "" {
		loginUser = DefaultV2UnixUser
	}
	keys := AuthorizedKeys{loginUser: loginUser}
	seen := map[string]bool{}
	add := func(origin keyOrigin, values ...string) {
		for _, line := range meta.ParseSSHKeys(strings.Join(values, "\n")) {
			if !seen[line] {
				seen[line] = true
				keys.entries = append(keys.entries, authorizedKey{line: line, origin: origin})
			}
		}
	}
	add(keyOrigin{}, facts.TenantKeys...)
	members := append([]MemberKeys(nil), facts.Members...)
	sort.SliceStable(members, func(i, j int) bool { return members[i].Member < members[j].Member })
	for _, member := range members {
		if member.Suspended {
			continue
		}
		add(keyOrigin{member: member.Member}, member.Keys...)
	}
	add(keyOrigin{kitchen: true}, facts.KitchenKey)
	keys.id = keySetID(keys.body())
	return keys
}

func (k AuthorizedKeys) ID() KeySetID      { return k.id }
func (k AuthorizedKeys) LoginUser() string { return k.loginUser }

// Lines is every key line of the set in file order.
func (k AuthorizedKeys) Lines() []string {
	lines := make([]string, 0, len(k.entries))
	for _, entry := range k.entries {
		lines = append(lines, entry.line)
	}
	return lines
}

// Floor is the tenant's own keys: the part of the set a new Machine bakes, so
// the owner keeps a way in when the published file cannot be read.
func (k AuthorizedKeys) Floor() []string {
	var lines []string
	for _, entry := range k.entries {
		if entry.origin == (keyOrigin{}) {
			lines = append(lines, entry.line)
		}
	}
	return lines
}

// Authorizes reports whether the set holds publicKey, compared on key type
// and key data so a different comment still matches.
func (k AuthorizedKeys) Authorizes(publicKey string) bool {
	material := SSHKeyMaterial(publicKey)
	if material == "" {
		return false
	}
	for _, entry := range k.entries {
		if SSHKeyMaterial(entry.line) == material {
			return true
		}
	}
	return false
}

func (k AuthorizedKeys) MemberKeys(member string) []string {
	var lines []string
	for _, entry := range k.entries {
		if entry.origin.member == member && member != "" {
			lines = append(lines, entry.line)
		}
	}
	return lines
}

// File renders the set as published. There is no timestamp: the content is a
// function of the facts, and an empty set still carries the header, so
// "published, empty" differs from "never published".
//
//	# sandcastle-authorized-keys 1 sha256:<hex of every byte after this line>
//	# Tenant Authorized Keys. Written by Sandcastle. Edits are overwritten.
//	# origin tenant
//	ssh-ed25519 AAAA... laptop
//	# origin member alice
//	ssh-ed25519 AAAA...
//	# origin kitchen
//	ssh-ed25519 AAAA... kitchen@box
func (k AuthorizedKeys) File() KeyFile {
	body := k.body()
	content := fmt.Appendf(nil, "# %s %s %s\n", keyFileMagic, keyFileVersion, keySetID(body))
	return KeyFile{Name: k.loginUser, Content: append(content, body...), Mode: KeyFileMode}
}

func (k AuthorizedKeys) body() []byte {
	var body bytes.Buffer
	body.WriteString(keyFileNotice + "\n")
	for i, entry := range k.entries {
		if i == 0 || k.entries[i-1].origin != entry.origin {
			body.WriteString(keyOriginLine + entry.origin.String() + "\n")
		}
		body.WriteString(entry.line + "\n")
	}
	return body.Bytes()
}

func keySetID(body []byte) KeySetID {
	sum := sha256.Sum256(body)
	return KeySetID("sha256:" + hex.EncodeToString(sum[:]))
}

// ParseKeyFile reads a published key file back into the value it was rendered
// from. loginUser is the file's name. A file whose body does not match its
// header digest is ErrKeyFileTorn.
func ParseKeyFile(loginUser string, content []byte) (AuthorizedKeys, error) {
	header, body, ok := bytes.Cut(content, []byte("\n"))
	if !ok {
		return AuthorizedKeys{}, ErrKeyFileTorn
	}
	fields := strings.Fields(string(header))
	if len(fields) != 4 || fields[0] != "#" || fields[1] != keyFileMagic {
		return AuthorizedKeys{}, fmt.Errorf("not a tenant authorized keys file: header %q", header)
	}
	if fields[2] != keyFileVersion {
		return AuthorizedKeys{}, fmt.Errorf("tenant authorized keys file format %q is not supported", fields[2])
	}
	id := keySetID(body)
	if KeySetID(fields[3]) != id {
		return AuthorizedKeys{}, ErrKeyFileTorn
	}
	keys := AuthorizedKeys{loginUser: loginUser, id: id}
	var origin *keyOrigin
	for _, line := range strings.Split(strings.TrimSuffix(string(body), "\n"), "\n") {
		switch {
		case line == "" || line == keyFileNotice:
		case strings.HasPrefix(line, keyOriginLine):
			parsed, err := parseKeyOrigin(strings.TrimPrefix(line, keyOriginLine))
			if err != nil {
				return AuthorizedKeys{}, err
			}
			origin = &parsed
		case origin == nil:
			return AuthorizedKeys{}, fmt.Errorf("tenant authorized keys file: key line before any origin line")
		default:
			keys.entries = append(keys.entries, authorizedKey{line: line, origin: *origin})
		}
	}
	return keys, nil
}

func parseKeyOrigin(value string) (keyOrigin, error) {
	switch fields := strings.Fields(value); {
	case len(fields) == 1 && fields[0] == "tenant":
		return keyOrigin{}, nil
	case len(fields) == 1 && fields[0] == "kitchen":
		return keyOrigin{kitchen: true}, nil
	case len(fields) == 2 && fields[0] == "member":
		return keyOrigin{member: fields[1]}, nil
	}
	return keyOrigin{}, fmt.Errorf("tenant authorized keys file: unknown origin %q", value)
}

// SSHKeyMaterial is "<type> <base64>", the key without its options and its
// comment, so the same key matches however it was written. A line is read as
// sshd reads it: when the first word is no key type, it is the options, which
// end at the first blank outside double quotes. Only \" is an escape.
func SSHKeyMaterial(key string) string {
	fields := strings.Fields(key)
	if len(fields) >= 2 && !isSSHKeyType(fields[0]) {
		if rest := strings.Fields(afterSSHKeyOptions(strings.TrimSpace(key))); len(rest) >= 2 && isSSHKeyType(rest[0]) {
			fields = rest
		}
	}
	if len(fields) < 2 {
		return strings.TrimSpace(key)
	}
	return fields[0] + " " + fields[1]
}

// isSSHKeyType tells a key type from an option: every OpenSSH public key
// type, certificates included, starts with one of these, and no option does.
func isSSHKeyType(word string) bool {
	return strings.HasPrefix(word, "ssh-") || strings.HasPrefix(word, "ecdsa-") || strings.HasPrefix(word, "sk-")
}

func afterSSHKeyOptions(line string) string {
	quoted := false
	for i := 0; i < len(line); i++ {
		switch c := line[i]; {
		case c == '\\' && i+1 < len(line) && line[i+1] == '"':
			i++
		case c == '"':
			quoted = !quoted
		case !quoted && (c == ' ' || c == '\t'):
			return line[i+1:]
		}
	}
	return ""
}
