package tenant

import (
	"bytes"
	"fmt"
	"strings"
)

// ProjectKeyState is what one app project publishes of the Tenant Authorized
// Keys, compared with the set derived from the tenant's facts. The constants
// are in the order a publication builds a project up, and a project is in the
// first state that applies: the volume, its device on the default profile,
// the key file, what the file holds, and then what else the volume holds.
type ProjectKeyState string

const (
	ProjectKeysMissingVolume ProjectKeyState = "missing-volume"
	ProjectKeysMissingDevice ProjectKeyState = "missing-device"
	ProjectKeysMissingFile   ProjectKeyState = "missing-file"
	// ProjectKeysTorn is a file whose body does not match its header digest,
	// or that is no key file at all.
	ProjectKeysTorn ProjectKeyState = "torn"
	// ProjectKeysStale is an intact file that is not the derived one: another
	// set, or the right set with a mode or owner sshd's StrictModes refuses.
	ProjectKeysStale ProjectKeyState = "stale"
	// ProjectKeysExtraEntries is the derived file next to entries the
	// publisher did not write; Detail names them. The publisher owns the whole
	// volume, because the tenant's certificate can write it: a file named
	// after another unix user would be that user's key file.
	ProjectKeysExtraEntries ProjectKeyState = "extra-entries"
	ProjectKeysCurrent      ProjectKeyState = "current"
	// ProjectKeysUnknown means Incus did not answer; Detail has the error.
	ProjectKeysUnknown ProjectKeyState = "unknown"
	// ProjectKeysFactsUnreadable means a fact of the tenant could not be
	// read, so there is no derived set: the volume was neither compared nor
	// written, and its file is what it was. Detail has the cause.
	ProjectKeysFactsUnreadable ProjectKeyState = "facts-unreadable"
)

// KeyFileWrite says how a publication wrote a project's key file.
type KeyFileWrite string

const (
	// KeyFileUnwritten: the file already held the derived bytes, or the call
	// only checked.
	KeyFileUnwritten KeyFileWrite = ""
	// KeyFileWrittenAtomic: a reader saw the old file or the new one.
	KeyFileWrittenAtomic KeyFileWrite = "atomic"
	// KeyFileWrittenInPlace: the host offered no rename, so the file was
	// truncated and rewritten. A login during the write can be refused.
	KeyFileWrittenInPlace KeyFileWrite = "in-place"
)

// ProjectKeyStatus is one app project's result of a publication or a check.
// State is read back from the volume after any write, never assumed.
type ProjectKeyStatus struct {
	IncusProject string          `json:"incusProject"`
	State        ProjectKeyState `json:"state"`
	// Published is the content identity of the file on the volume; empty
	// when there is no intact file.
	Published KeySetID     `json:"published,omitempty"`
	Write     KeyFileWrite `json:"write,omitempty"`
	Detail    string       `json:"detail,omitempty"`
}

// KeyPublication is the result of publishing, or checking, one tenant's
// Tenant Authorized Keys across every one of its app projects.
type KeyPublication struct {
	Tenant    string             `json:"tenant"`
	LoginUser string             `json:"loginUser"`
	Desired   KeySetID           `json:"desired"`
	Keys      int                `json:"keys"`
	Projects  []ProjectKeyStatus `json:"projects"`
}

// Current reports whether every app project publishes the derived set.
func (p KeyPublication) Current() bool {
	for _, project := range p.Projects {
		if project.State != ProjectKeysCurrent {
			return false
		}
	}
	return true
}

// Err names every app project that does not publish the derived set, nil
// when all do.
func (p KeyPublication) Err() error {
	var failed []string
	for _, project := range p.Projects {
		if project.State == ProjectKeysCurrent {
			continue
		}
		entry := project.IncusProject + " " + string(project.State)
		if project.Detail != "" {
			entry += " (" + project.Detail + ")"
		}
		failed = append(failed, entry)
	}
	if len(failed) == 0 {
		return nil
	}
	return fmt.Errorf("tenant %s: Tenant Authorized Keys are not current in: %s", p.Tenant, strings.Join(failed, "; "))
}

// PublishedState classifies the bytes a volume holds under this set's file
// name. The whole file is compared, not the header digest alone: anyone with
// the tenant's certificate can write the volume, and a hand-edited file must
// never count as current.
func (k AuthorizedKeys) PublishedState(content []byte) (ProjectKeyState, KeySetID) {
	if bytes.Equal(content, k.File().Content) {
		return ProjectKeysCurrent, k.id
	}
	published, err := ParseKeyFile(k.loginUser, content)
	if err != nil {
		return ProjectKeysTorn, ""
	}
	return ProjectKeysStale, published.id
}
