package tenant

import (
	"crypto/sha256"
	"encoding/base64"
	"encoding/binary"
	"fmt"
	"strings"
	"testing"
	"time"
)

// testKey is a well-formed ed25519 public key line that is a function of its
// name, so ssh-keygen reads it and two tests name the same key alike.
func testKey(name string) string {
	seed := sha256.Sum256([]byte(name))
	var blob []byte
	for _, part := range [][]byte{[]byte("ssh-ed25519"), seed[:]} {
		blob = binary.BigEndian.AppendUint32(blob, uint32(len(part)))
		blob = append(blob, part...)
	}
	return "ssh-ed25519 " + base64.StdEncoding.EncodeToString(blob) + " " + name
}

var removedAt = time.Date(2026, 12, 11, 10, 0, 0, 0, time.UTC)

func removedKeyNames(removed RemovedKeys) string {
	var names []string
	for _, entry := range removed {
		names = append(names, entry.Origin+"="+entry.Key)
	}
	return strings.Join(names, ",")
}

func TestRemovedKeysRecordKeepsOneTombstonePerKeyNewestLast(t *testing.T) {
	alice, bob := testKey("alice"), testKey("bob")
	removed, dropped := RemovedKeys(nil).Record(removedAt, RemovedKeyOriginMember("alice"), alice, "", "garbage", alice)
	removed, _ = removed.Record(removedAt.Add(time.Hour), RemovedKeyOriginTenant, bob)
	if len(dropped) != 0 || removedKeyNames(removed) != "member alice="+SSHKeyMaterial(alice)+",tenant="+SSHKeyMaterial(bob) {
		t.Fatalf("got %s, dropped %v", removedKeyNames(removed), dropped)
	}
	// The same key under another comment is the same key; removing it again
	// renews its tombstone instead of adding a second one.
	again := SSHKeyMaterial(alice) + " alice@other-laptop"
	removed, _ = removed.Record(removedAt.Add(2*time.Hour+500*time.Millisecond), RemovedKeyOriginKitchen, again)
	if removedKeyNames(removed) != "tenant="+SSHKeyMaterial(bob)+",kitchen="+SSHKeyMaterial(alice) {
		t.Fatalf("got %s", removedKeyNames(removed))
	}
	if got := removed[1].At; !got.Equal(removedAt.Add(2 * time.Hour)) {
		t.Fatalf("the renewed tombstone is dated %s", got)
	}
}

func TestRemovedKeysSurviveTheStoredForm(t *testing.T) {
	removed, _ := RemovedKeys(nil).Record(removedAt, RemovedKeyOriginMember("alice"), testKey("alice"), testKey("bob"))
	parsed, err := ParseRemovedKeys(removed.Format())
	if err != nil || fmt.Sprint(parsed) != fmt.Sprint(removed) {
		t.Fatalf("got %v, %v; want %v", parsed, err, removed)
	}
	if RemovedKeys(nil).Format() != "" {
		t.Fatal("an empty list has a stored form")
	}
	if parsed, err := ParseRemovedKeys("  "); err != nil || parsed != nil {
		t.Fatalf("no record: got %v, %v", parsed, err)
	}
	// A record that cannot be read must stop a strip, not shorten its list.
	for _, raw := range []string{"{", `[{"key":"ssh-ed25519"}]`, `[{"key":"ssh-ed25519 AAAA\nkeep ssh-ed25519 BBBB"}]`, `[{"key":"ssh-ed25519 AAAA comment"}]`} {
		if parsed, err := ParseRemovedKeys(raw); err == nil {
			t.Fatalf("%q parsed as %v", raw, parsed)
		}
	}
}

func TestRemovedKeysDropTheOldestPastTheBound(t *testing.T) {
	var removed RemovedKeys
	for i := 0; i < MaxRemovedKeys; i++ {
		removed, _ = removed.Record(removedAt.Add(time.Duration(i)*time.Minute), RemovedKeyOriginTenant, testKey(fmt.Sprint("k", i)))
	}
	if len(removed) != MaxRemovedKeys {
		t.Fatalf("%d tombstones", len(removed))
	}
	removed, dropped := removed.Record(removedAt.Add(24*time.Hour), RemovedKeyOriginTenant, testKey("new-1"), testKey("new-2"))
	if len(removed) != MaxRemovedKeys || len(dropped) != 2 {
		t.Fatalf("%d tombstones, %d dropped", len(removed), len(dropped))
	}
	if dropped[0].Key != SSHKeyMaterial(testKey("k0")) || dropped[1].Key != SSHKeyMaterial(testKey("k1")) {
		t.Fatalf("dropped %v, want the two oldest", dropped)
	}
	if removed[0].Key != SSHKeyMaterial(testKey("k2")) || removed[MaxRemovedKeys-1].Key != SSHKeyMaterial(testKey("new-2")) {
		t.Fatalf("kept %s ... %s", removed[0].Key, removed[MaxRemovedKeys-1].Key)
	}
}

// The safety property of the whole revoke: whatever the tombstones say, a
// strip list never names a key the current set authorizes.
func TestStripListNeverNamesAKeyOfTheCurrentSet(t *testing.T) {
	owner, alice, bob, kitchen, gone := testKey("owner"), testKey("alice"), testKey("bob"), testKey("kitchen"), testKey("gone")
	facts := KeyFacts{
		TenantKeys: []string{owner},
		Members:    []MemberKeys{{Member: "alice", Keys: []string{alice}}, {Member: "bob", Keys: []string{bob}, Suspended: true}},
		KitchenKey: kitchen,
	}
	// Every key was removed once, under another comment or with none. alice
	// was granted again, the owner's key was added again, the Kitchen was
	// deployed again; bob is suspended and "gone" is in no fact.
	var removed RemovedKeys
	for _, key := range []string{owner, alice, bob, kitchen, gone} {
		removed, _ = removed.Record(removedAt, RemovedKeyOriginTenant, SSHKeyMaterial(key)+" removed@then")
	}
	keys := DeriveAuthorizedKeys(facts)
	list := keys.StripList(removed)
	for _, entry := range list.Revoked() {
		if keys.Authorizes(entry.Key) {
			t.Fatalf("the strip list names %s, which the set authorizes", entry.Key)
		}
	}
	if got, want := removedKeyNames(list.Revoked()), "tenant="+SSHKeyMaterial(bob)+",tenant="+SSHKeyMaterial(gone); got != want {
		t.Fatalf("strip list %s, want %s", got, want)
	}
	for _, key := range []string{owner, alice, kitchen} {
		if !strings.Contains(strings.Join(list.current, "\n"), SSHKeyMaterial(key)) {
			t.Fatalf("the keep side lacks %s", key)
		}
	}
	if got := removedKeyNames(removed.Without(keys)); got != removedKeyNames(list.Revoked()) {
		t.Fatalf("Without keeps %s", got)
	}
	if len(DeriveAuthorizedKeys(KeyFacts{}).StripList(nil).Revoked()) != 0 {
		t.Fatal("no tombstones gave a strip list")
	}
}

func TestASuspendedMemberGrantsNothing(t *testing.T) {
	alice, bob := testKey("alice"), testKey("bob")
	keys := DeriveAuthorizedKeys(KeyFacts{Members: []MemberKeys{{Member: "alice", Keys: []string{alice}, Suspended: true}, {Member: "bob", Keys: []string{bob}}}})
	if keys.Authorizes(alice) || !keys.Authorizes(bob) {
		t.Fatalf("lines %v", keys.Lines())
	}
	if strings.Contains(string(keys.File().Content), "member alice") {
		t.Fatalf("the key file names the suspended member:\n%s", keys.File().Content)
	}
}

func TestSSHKeyFingerprintIsTheOneSSHKeygenPrints(t *testing.T) {
	blob, _ := base64.StdEncoding.DecodeString(strings.Fields(testKey("alice"))[1])
	sum := sha256.Sum256(blob)
	want := "SHA256:" + base64.RawStdEncoding.EncodeToString(sum[:])
	if got := SSHKeyFingerprint(testKey("alice")); got != want || strings.HasSuffix(got, "=") {
		t.Fatalf("got %s, want %s", got, want)
	}
	if got := SSHKeyFingerprint("ssh-ed25519 !!! x"); got != "" {
		t.Fatalf("a key that is not base64 has fingerprint %q", got)
	}
}
