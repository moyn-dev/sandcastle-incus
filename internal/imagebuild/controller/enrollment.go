package controller

import (
	"encoding/json"
	"fmt"
	"os"
	"sort"
	"strings"
	"sync"
	"time"
)

// EnrollmentsSchema versions the enrollment file.
const EnrollmentsSchema = "sandcastle.image-build-enrollments/v1"

// Enrollment admits one client certificate for one Launch Project. It is kept apart from every user's access:
// only `sc-adm image-build enroll` writes it, and removing it is revocation.
type Enrollment struct {
	Fingerprint   string    `json:"fingerprint"`
	LaunchProject string    `json:"launch_project"`
	GitHubHost    string    `json:"github_host"`
	Label         string    `json:"label"`
	NotAfter      time.Time `json:"not_after"`
	EnrolledAt    time.Time `json:"enrolled_at"`
	// AcceptedDirectAccess names the Incus certificates the administrator accepted as able to reach the Launch
	// Project, the Kitchen's or the controller's Machine directly when enrolling.
	AcceptedDirectAccess []string `json:"accepted_direct_access,omitempty"`
}

// EnrollmentFile is the file's content.
type EnrollmentFile struct {
	Schema      string       `json:"schema"`
	Enrollments []Enrollment `json:"enrollments"`
}

// Validate checks the file: one enrollment per fingerprint and per Launch Project.
func (f EnrollmentFile) Validate() error {
	if f.Schema != EnrollmentsSchema {
		return fmt.Errorf("enrollment schema %q, want %q", f.Schema, EnrollmentsSchema)
	}
	fps, projects := map[string]bool{}, map[string]bool{}
	for _, e := range f.Enrollments {
		switch {
		case len(e.Fingerprint) != 64 || strings.Trim(e.Fingerprint, "0123456789abcdef") != "":
			return fmt.Errorf("enrollment %q: the fingerprint is not 64 lowercase hex digits", e.Label)
		case e.LaunchProject == "" || e.GitHubHost == "":
			return fmt.Errorf("enrollment %s names no Launch Project or GitHub host", e.Fingerprint)
		case e.NotAfter.IsZero():
			return fmt.Errorf("enrollment %s has no expiry", e.Fingerprint)
		case fps[e.Fingerprint]:
			return fmt.Errorf("certificate %s is enrolled twice", e.Fingerprint)
		case projects[e.LaunchProject]:
			return fmt.Errorf("Launch Project %s is enrolled twice", e.LaunchProject)
		}
		fps[e.Fingerprint], projects[e.LaunchProject] = true, true
	}
	return nil
}

// Put returns the file with e in place of any enrollment of its Launch Project or certificate.
func (f EnrollmentFile) Put(e Enrollment) EnrollmentFile {
	out := EnrollmentFile{Schema: EnrollmentsSchema}
	for _, old := range f.Enrollments {
		if old.LaunchProject != e.LaunchProject && old.Fingerprint != e.Fingerprint {
			out.Enrollments = append(out.Enrollments, old)
		}
	}
	out.Enrollments = append(out.Enrollments, e)
	sort.Slice(out.Enrollments, func(i, j int) bool { return out.Enrollments[i].LaunchProject < out.Enrollments[j].LaunchProject })
	return out
}

// Remove returns the file without the enrollments whose project or fingerprint match, and how many it removed.
func (f EnrollmentFile) Remove(project, fingerprint string) (EnrollmentFile, int) {
	out := EnrollmentFile{Schema: EnrollmentsSchema, Enrollments: []Enrollment{}}
	n := 0
	for _, e := range f.Enrollments {
		if (project != "" && e.LaunchProject == project) || (fingerprint != "" && e.Fingerprint == fingerprint) {
			n++
			continue
		}
		out.Enrollments = append(out.Enrollments, e)
	}
	return out, n
}

// Enrollments reads the enrollment file, again whenever it changes, so an enrollment or a revocation takes
// effect on the next request without a restart. An unreadable or invalid file admits nobody.
type Enrollments struct {
	path string
	mu   sync.Mutex
	stat fileStamp
	byFP map[string]Enrollment
}

// fileStamp tells a changed file: the enroll command replaces the file by rename, so a new file is a new inode
// even within one mtime tick.
type fileStamp struct {
	info os.FileInfo
}

func (s fileStamp) same(info os.FileInfo) bool {
	return s.info != nil && os.SameFile(s.info, info) && s.info.Size() == info.Size() && s.info.ModTime().Equal(info.ModTime())
}

// NewEnrollments reads path lazily.
func NewEnrollments(path string) *Enrollments { return &Enrollments{path: path} }

// Lookup returns the enrollment of a certificate fingerprint that is valid at now.
func (e *Enrollments) Lookup(fingerprint string, now time.Time) (Enrollment, bool) {
	e.mu.Lock()
	defer e.mu.Unlock()
	e.reload()
	en, ok := e.byFP[fingerprint]
	if !ok || !now.Before(en.NotAfter) {
		return Enrollment{}, false
	}
	return en, true
}

func (e *Enrollments) reload() {
	info, err := os.Stat(e.path)
	if err != nil {
		e.byFP, e.stat = nil, fileStamp{}
		return
	}
	if e.stat.same(info) {
		return
	}
	e.byFP, e.stat = nil, fileStamp{info}
	data, err := os.ReadFile(e.path)
	if err != nil {
		return
	}
	var f EnrollmentFile
	if json.Unmarshal(data, &f) != nil || f.Validate() != nil {
		return
	}
	e.byFP = make(map[string]Enrollment, len(f.Enrollments))
	for _, en := range f.Enrollments {
		e.byFP[en.Fingerprint] = en
	}
}
