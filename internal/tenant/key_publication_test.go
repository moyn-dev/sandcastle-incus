package tenant

import (
	"bytes"
	"strings"
	"testing"
)

func TestPublishedStateComparesTheWholeFile(t *testing.T) {
	keys := DeriveAuthorizedKeys(KeyFacts{LoginUser: "dev", TenantKeys: []string{"ssh-ed25519 AAAA laptop"}})
	file := keys.File().Content
	other := DeriveAuthorizedKeys(KeyFacts{LoginUser: "dev", TenantKeys: []string{"ssh-ed25519 BBBB desk"}})
	header, _, _ := bytes.Cut(file, []byte("\n"))
	_, otherBody, _ := bytes.Cut(other.File().Content, []byte("\n"))

	for name, tc := range map[string]struct {
		content   []byte
		want      ProjectKeyState
		published KeySetID
	}{
		"the derived file":                    {content: file, want: ProjectKeysCurrent, published: keys.ID()},
		"another intact set":                  {content: other.File().Content, want: ProjectKeysStale, published: other.ID()},
		"cut short":                           {content: file[:len(file)-3], want: ProjectKeysTorn},
		"empty":                               {content: nil, want: ProjectKeysTorn},
		"not a key file":                      {content: []byte("ssh-ed25519 AAAA laptop\n"), want: ProjectKeysTorn},
		"the derived header over another set": {content: append(append(bytes.Clone(header), '\n'), otherBody...), want: ProjectKeysTorn},
		"a key appended by hand":              {content: append(bytes.Clone(file), "ssh-ed25519 EVIL x\n"...), want: ProjectKeysTorn},
	} {
		t.Run(name, func(t *testing.T) {
			state, published := keys.PublishedState(tc.content)
			if state != tc.want || published != tc.published {
				t.Fatalf("PublishedState = %s %q, want %s %q", state, published, tc.want, tc.published)
			}
		})
	}
}

func TestKeyPublicationIsCurrentOnlyWhenEveryProjectIs(t *testing.T) {
	publication := KeyPublication{Tenant: "acme", Projects: []ProjectKeyStatus{
		{IncusProject: "sc2-acme-default", State: ProjectKeysCurrent},
		{IncusProject: "sc2-acme-web", State: ProjectKeysCurrent},
	}}
	if !publication.Current() || publication.Err() != nil {
		t.Fatalf("Current() = %v, Err() = %v for an all-current publication", publication.Current(), publication.Err())
	}
	for _, state := range []ProjectKeyState{ProjectKeysMissingVolume, ProjectKeysMissingDevice, ProjectKeysMissingFile, ProjectKeysTorn, ProjectKeysStale, ProjectKeysExtraEntries, ProjectKeysUnknown, ProjectKeysFactsUnreadable} {
		publication.Projects[1] = ProjectKeyStatus{IncusProject: "sc2-acme-web", State: state, Detail: "why"}
		err := publication.Err()
		if publication.Current() || err == nil {
			t.Fatalf("a %s project counts as current", state)
		}
		if !strings.Contains(err.Error(), "sc2-acme-web "+string(state)+" (why)") || strings.Contains(err.Error(), "sc2-acme-default") {
			t.Fatalf("Err() = %v, want it to name only the %s project", err, state)
		}
	}
	if !(KeyPublication{Tenant: "empty"}).Current() {
		t.Fatal("a tenant without app projects has nothing that is not current")
	}
}
