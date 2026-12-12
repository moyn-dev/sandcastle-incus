package tenant

import (
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"strings"
	"time"
)

// RemovedKey is the tombstone of one key that a removal took out of a
// tenant's facts: a member revoke, an allowlist removal, a Kitchen destroy or
// `sc-adm tenant remove-ssh-key`. A login that replaces a user's key writes
// none, so the replaced key keeps working on the Machines that carry it.
type RemovedKey struct {
	// Key is the key's SSHKeyMaterial.
	Key string `json:"key"`
	// Origin is what the key was granted as, in the words of the key file's
	// origin lines: "tenant", "member <name>" or "kitchen".
	Origin string `json:"origin"`
	// At is when the key was removed, UTC to the second.
	At time.Time `json:"at"`
}

// RemovedKeys is a tenant's tombstones, oldest first. They are stored as JSON
// under meta.KeyV2RemovedKeys on the tenant's infra project, beside the facts
// the Tenant Authorized Keys are derived from.
//
// A tombstone alone removes nothing. A strip removes a key from a Machine
// only when the key is tombstoned and the current set does not authorize it
// (AuthorizedKeys.StripList).
type RemovedKeys []RemovedKey

// MaxRemovedKeys bounds the list. An RSA-4096 key is about 720 bytes, so a
// full list stays near 100 kB in the project's config. Past the bound the
// oldest tombstone is dropped: a Machine that was stopped ever since keeps
// that key in its authorized_keys, and `keys-migrate --check` then reports it
// as an unmanaged line instead of a revoked one.
const MaxRemovedKeys = 128

const (
	RemovedKeyOriginTenant  = "tenant"
	RemovedKeyOriginKitchen = "kitchen"
)

// RemovedKeyOriginMember is the origin of a key a Tenant Member held.
func RemovedKeyOriginMember(member string) string {
	return keyOrigin{member: member}.String()
}

// ParseRemovedKeys reads the stored list. An entry that is no key is an
// error: a list that cannot be read must stop a strip, not shorten it.
func ParseRemovedKeys(raw string) (RemovedKeys, error) {
	if strings.TrimSpace(raw) == "" {
		return nil, nil
	}
	var removed RemovedKeys
	if err := json.Unmarshal([]byte(raw), &removed); err != nil {
		return nil, fmt.Errorf("the removed-keys record is not readable: %w", err)
	}
	for _, entry := range removed {
		if !isKeyMaterial(entry.Key) {
			return nil, fmt.Errorf("the removed-keys record holds %q, which is no SSH key", entry.Key)
		}
	}
	return removed, nil
}

// ReadableRemovedKeys is the entries of a stored list that can be read, and
// what was wrong with the rest. A removal records onto this list: a damaged
// record must not stop a revoke, and ParseRemovedKeys would. A strip still
// refuses the damaged record.
func ReadableRemovedKeys(raw string) (RemovedKeys, error) {
	removed, err := ParseRemovedKeys(raw)
	if err == nil {
		return removed, nil
	}
	var stored RemovedKeys
	if json.Unmarshal([]byte(raw), &stored) != nil {
		return nil, err
	}
	for _, entry := range stored {
		if isKeyMaterial(entry.Key) {
			removed = append(removed, entry)
		}
	}
	return removed, err
}

// Format is the stored form, "" for an empty list.
func (r RemovedKeys) Format() string {
	if len(r) == 0 {
		return ""
	}
	encoded, err := json.Marshal(r)
	if err != nil {
		panic(err)
	}
	return string(encoded)
}

// Record returns the list with a tombstone for every key in keys, and the
// tombstones the bound pushed out. There is one tombstone per key and origin:
// the same key taken from two members is two removals, and a grant to one of
// them must not undo the other (Without). A tombstone that is recorded again
// moves to the end with the new time, so the oldest entry is always the one
// removed longest ago. Lines that are no key are skipped.
func (r RemovedKeys) Record(at time.Time, origin string, keys ...string) (kept RemovedKeys, dropped RemovedKeys) {
	recorded := map[string]bool{}
	var added RemovedKeys
	for _, key := range keys {
		material := SSHKeyMaterial(key)
		if !isKeyMaterial(material) || recorded[material] {
			continue
		}
		recorded[material] = true
		added = append(added, RemovedKey{Key: material, Origin: origin, At: at.UTC().Truncate(time.Second)})
	}
	for _, entry := range r {
		if entry.Origin != origin || !recorded[entry.Key] {
			kept = append(kept, entry)
		}
	}
	kept = append(kept, added...)
	if over := len(kept) - MaxRemovedKeys; over > 0 {
		dropped, kept = kept[:over:over], kept[over:]
	}
	return kept, dropped
}

// Without returns the list without the tombstones of keys that are granted
// again to the origin they were taken from. Such a key must not stay
// tombstoned: it would be stripped the day a login replaces it, which removes
// no other key.
//
// A key that another origin still grants keeps its tombstone. It is inert
// while that grant lasts, because a strip list never holds a key of the set,
// and it takes the key out once the last grant ends.
func (r RemovedKeys) Without(current AuthorizedKeys) RemovedKeys {
	var kept RemovedKeys
	for _, entry := range r {
		if !current.authorizesAs(entry.Origin, entry.Key) {
			kept = append(kept, entry)
		}
	}
	return kept
}

func (k AuthorizedKeys) authorizesAs(origin string, material string) bool {
	for _, entry := range k.entries {
		if entry.origin.String() == origin && SSHKeyMaterial(entry.line) == material {
			return true
		}
	}
	return false
}

// KeyStripList is what a strip may remove from a Machine and what it must
// keep. It is built only by AuthorizedKeys.StripList, so no value holds a key
// on both sides.
type KeyStripList struct {
	revoked RemovedKeys
	current []string
}

// StripList is the tombstones minus this set: the keys that were removed and
// that nothing grants today. The set itself goes along as the keys a strip
// never touches.
func (k AuthorizedKeys) StripList(removed RemovedKeys) KeyStripList {
	var list KeyStripList
	seen := map[string]bool{}
	for _, entry := range removed {
		if !seen[entry.Key] && !k.Authorizes(entry.Key) {
			seen[entry.Key] = true
			list.revoked = append(list.revoked, entry)
		}
	}
	for _, entry := range k.entries {
		if material := SSHKeyMaterial(entry.line); isKeyMaterial(material) && !seen[material] {
			seen[material] = true
			list.current = append(list.current, material)
		}
	}
	return list
}

// Revoked is the tombstones a strip acts on.
func (l KeyStripList) Revoked() RemovedKeys { return l.revoked }

// SSHKeyFingerprint is the key's SHA256 fingerprint as `ssh-keygen -l` prints
// it, "" when the key data is not base64.
func SSHKeyFingerprint(key string) string {
	fields := strings.Fields(SSHKeyMaterial(key))
	if len(fields) < 2 {
		return ""
	}
	blob, err := base64.StdEncoding.DecodeString(fields[1])
	if err != nil {
		return ""
	}
	sum := sha256.Sum256(blob)
	return "SHA256:" + base64.RawStdEncoding.EncodeToString(sum[:])
}

// isKeyMaterial reports whether value is exactly "<type> <data>". The two
// words are written into the strip's input one entry per line.
func isKeyMaterial(value string) bool {
	fields := strings.Fields(value)
	return len(fields) == 2 && isSSHKeyType(fields[0]) && fields[0]+" "+fields[1] == value
}
