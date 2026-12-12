package cli

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"

	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
)

// The SSH Config File (~/.config/sandcastle/ssh_config) is owned by sc: one
// Host entry per Machine, so plain ssh, scp, rsync and editor remotes reach a
// Machine the way `sc connect` does. The file is regenerated whole from a
// typed list of entries; the identity of each entry rides in a comment line
// so the file parses back into the same list. ~/.ssh/config only gains one
// Include line at its top.

// sshConfigIdentity names the Machine an entry belongs to. Install is the
// first segment of the Machine's Sandcastle Path.
type sshConfigIdentity struct {
	Install string
	Tenant  string
	Project string
	Machine string
}

type sshConfigEntry struct {
	sshConfigIdentity
	Alias        string
	HostName     string
	User         string
	IdentityFile string
	HostKeyAlias string
}

const (
	sshConfigEntryMarker = "# sc-machine"
	sshConfigFileHeader  = "# Managed by sc (sc config set ssh-config off stops new entries). Regenerated on every change; edits are lost.\n"
)

// aliasCandidates lists the Host names an entry may take, shortest first:
// <machine>.<project>, then .<tenant>, then .<install>.
func (id sshConfigIdentity) aliasCandidates() []string {
	short := id.Machine + "." + id.Project
	return []string{short, short + "." + id.Tenant, short + "." + id.Tenant + "." + id.Install}
}

func (id sshConfigIdentity) String() string {
	return formatPath([]string{id.Install, id.Tenant, id.Project, id.Machine})
}

func parseSSHConfigEntries(text string) []sshConfigEntry {
	var entries []sshConfigEntry
	var current *sshConfigEntry
	for _, raw := range strings.Split(text, "\n") {
		line := strings.TrimSpace(raw)
		if rest, ok := strings.CutPrefix(line, sshConfigEntryMarker+" "); ok {
			entries = append(entries, sshConfigEntry{sshConfigIdentity: parseSSHConfigIdentity(rest)})
			current = &entries[len(entries)-1]
			continue
		}
		if current == nil || line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		key, value, _ := strings.Cut(line, " ")
		value = strings.TrimSpace(value)
		switch strings.ToLower(key) {
		case "host":
			current.Alias = value
		case "hostname":
			current.HostName = value
		case "user":
			current.User = value
		case "identityfile":
			current.IdentityFile = value
		case "hostkeyalias":
			current.HostKeyAlias = value
		}
	}
	kept := entries[:0]
	for _, entry := range entries {
		if entry.Alias != "" && entry.Machine != "" {
			kept = append(kept, entry)
		}
	}
	return kept
}

func parseSSHConfigIdentity(fields string) sshConfigIdentity {
	var id sshConfigIdentity
	for _, field := range strings.Fields(fields) {
		key, value, _ := strings.Cut(field, "=")
		switch key {
		case "install":
			id.Install = value
		case "tenant":
			id.Tenant = value
		case "project":
			id.Project = value
		case "machine":
			id.Machine = value
		}
	}
	return id
}

func renderSSHConfigEntries(entries []sshConfigEntry) string {
	var b strings.Builder
	b.WriteString(sshConfigFileHeader)
	for _, entry := range entries {
		b.WriteString("\n")
		b.WriteString(renderSSHConfigEntry(entry))
	}
	return b.String()
}

// renderSSHConfigEntry is one Host block. HostKeyAlias is the Machine Private
// Hostname, so the known_hosts pin `sc connect` writes is what plain ssh
// checks, and CheckHostIP no keeps a recycled private IP from prompting.
func renderSSHConfigEntry(entry sshConfigEntry) string {
	var b strings.Builder
	fmt.Fprintf(&b, "%s install=%s tenant=%s project=%s machine=%s\n", sshConfigEntryMarker, entry.Install, entry.Tenant, entry.Project, entry.Machine)
	fmt.Fprintf(&b, "Host %s\n", entry.Alias)
	fmt.Fprintf(&b, "    HostName %s\n", entry.HostName)
	if entry.User != "" {
		fmt.Fprintf(&b, "    User %s\n", entry.User)
	}
	fmt.Fprintf(&b, "    IdentityFile %s\n", entry.IdentityFile)
	b.WriteString("    IdentitiesOnly yes\n")
	fmt.Fprintf(&b, "    HostKeyAlias %s\n", entry.HostKeyAlias)
	b.WriteString("    CheckHostIP no\n")
	return b.String()
}

// upsertSSHConfigEntry stores entry and returns the list with the entry as
// stored. A Machine already in the list keeps its alias. A newcomer takes the
// first alias candidate no other entry holds, so an alias once given is never
// renamed by a later arrival.
func upsertSSHConfigEntry(entries []sshConfigEntry, entry sshConfigEntry) ([]sshConfigEntry, sshConfigEntry, error) {
	updated := append([]sshConfigEntry(nil), entries...)
	for i := range updated {
		if updated[i].sshConfigIdentity == entry.sshConfigIdentity {
			entry.Alias = updated[i].Alias
			updated[i] = entry
			return updated, entry, nil
		}
	}
	taken := make(map[string]bool, len(updated))
	for _, existing := range updated {
		taken[existing.Alias] = true
	}
	for _, alias := range entry.aliasCandidates() {
		if !taken[alias] {
			entry.Alias = alias
			return append(updated, entry), entry, nil
		}
	}
	return entries, entry, fmt.Errorf("every ssh alias for %s is already taken in the SSH Config File", entry.sshConfigIdentity)
}

func removeSSHConfigEntry(entries []sshConfigEntry, id sshConfigIdentity) ([]sshConfigEntry, bool) {
	kept := make([]sshConfigEntry, 0, len(entries))
	for _, entry := range entries {
		if entry.sshConfigIdentity != id {
			kept = append(kept, entry)
		}
	}
	return kept, len(kept) != len(entries)
}

// sshConfigLiveMachine is what a live listing says about one Machine of a
// tenant. PrivateIP is empty while the Machine is stopped.
type sshConfigLiveMachine struct {
	PrivateIP string
}

// reconcileSSHConfigEntries brings the entries of one (install, tenant) in
// line with its live Machines: an entry whose Machine is gone is dropped, a
// running Machine's entry takes its current private IP, and a stopped
// Machine's entry is kept as it is. Entries of other installs and tenants are
// never touched. live is keyed by "<project>:<machine>".
func reconcileSSHConfigEntries(entries []sshConfigEntry, install, tenantName string, live map[string]sshConfigLiveMachine) ([]sshConfigEntry, []string) {
	kept := make([]sshConfigEntry, 0, len(entries))
	var changes []string
	for _, entry := range entries {
		if entry.Install != install || entry.Tenant != tenantName {
			kept = append(kept, entry)
			continue
		}
		machine, ok := live[entry.Project+":"+entry.Machine]
		switch {
		case !ok:
			changes = append(changes, fmt.Sprintf("ssh_config: drop Host %s (%s no longer exists)", entry.Alias, entry.sshConfigIdentity))
			continue
		case machine.PrivateIP != "" && machine.PrivateIP != entry.HostName:
			changes = append(changes, fmt.Sprintf("ssh_config: Host %s HostName %s -> %s", entry.Alias, entry.HostName, machine.PrivateIP))
			entry.HostName = machine.PrivateIP
		}
		kept = append(kept, entry)
	}
	return kept, changes
}

// ensureSSHConfigInclude puts `Include <path>` on the first line of an ssh
// config unless a line already includes the file (written as given or as
// absolute). ssh takes the first value it finds for an option, so the
// Include must precede the user's own Host * defaults.
func ensureSSHConfigInclude(existing, includePath, absolutePath string) (string, bool) {
	for _, line := range strings.Split(existing, "\n") {
		fields := strings.Fields(line)
		if len(fields) == 2 && strings.EqualFold(fields[0], "include") && (fields[1] == includePath || fields[1] == absolutePath) {
			return existing, false
		}
	}
	line := "Include " + includePath + "\n"
	if strings.TrimSpace(existing) == "" {
		return line, true
	}
	return line + "\n" + existing, true
}

// sshConfigFilePath is ~/.config/sandcastle/ssh_config.
func sshConfigFilePath() string {
	return filepath.Join(scconfig.DefaultConfigDir(), "ssh_config")
}

func loadSSHConfigEntries(path string) ([]sshConfigEntry, error) {
	data, err := os.ReadFile(path)
	if os.IsNotExist(err) {
		return nil, nil
	}
	if err != nil {
		return nil, fmt.Errorf("read %s: %w", path, err)
	}
	return parseSSHConfigEntries(string(data)), nil
}

// writeFileAtomic replaces path with data through a temp file and a rename, so
// a reader (ssh) never sees half a file. The file is 0600 in a 0700 dir.
func writeFileAtomic(path string, data []byte) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return fmt.Errorf("create %s: %w", filepath.Dir(path), err)
	}
	tmp, err := os.CreateTemp(filepath.Dir(path), "."+filepath.Base(path)+".sc-tmp-*")
	if err != nil {
		return fmt.Errorf("write %s: %w", path, err)
	}
	defer os.Remove(tmp.Name())
	if _, err := tmp.Write(data); err != nil {
		tmp.Close()
		return fmt.Errorf("write %s: %w", tmp.Name(), err)
	}
	if err := tmp.Chmod(0o600); err != nil {
		tmp.Close()
		return fmt.Errorf("chmod %s: %w", tmp.Name(), err)
	}
	if err := tmp.Close(); err != nil {
		return fmt.Errorf("write %s: %w", tmp.Name(), err)
	}
	if err := os.Rename(tmp.Name(), path); err != nil {
		return fmt.Errorf("replace %s: %w", path, err)
	}
	return nil
}

// sshConfigStore binds the SSH Config File and the user's ssh config to
// paths, so tests point both at a temp dir.
type sshConfigStore struct {
	FilePath    string
	UserSSHPath string
	IncludePath string
}

func defaultSSHConfigStore() sshConfigStore {
	path := sshConfigFilePath()
	return sshConfigStore{FilePath: path, UserSSHPath: defaultSSHConfigPath(), IncludePath: tildePath(path)}
}

// Store upserts entry into the SSH Config File and makes sure ~/.ssh/config
// includes it. It returns the entry as stored, alias included.
func (s sshConfigStore) Store(entry sshConfigEntry) (sshConfigEntry, error) {
	entries, err := loadSSHConfigEntries(s.FilePath)
	if err != nil {
		return entry, err
	}
	entries, stored, err := upsertSSHConfigEntry(entries, entry)
	if err != nil {
		return entry, err
	}
	if err := writeFileAtomic(s.FilePath, []byte(renderSSHConfigEntries(entries))); err != nil {
		return stored, err
	}
	return stored, s.ensureInclude()
}

// Preview is the entry Store would write, alias included, without writing.
func (s sshConfigStore) Preview(entry sshConfigEntry) (sshConfigEntry, error) {
	entries, err := loadSSHConfigEntries(s.FilePath)
	if err != nil {
		return entry, err
	}
	_, stored, err := upsertSSHConfigEntry(entries, entry)
	return stored, err
}

// Remove drops the entries of the given Machines. A missing file stays
// missing: removing is never an opt-in.
func (s sshConfigStore) Remove(ids ...sshConfigIdentity) error {
	entries, err := loadSSHConfigEntries(s.FilePath)
	if err != nil || entries == nil {
		return err
	}
	changed := false
	for _, id := range ids {
		var removed bool
		entries, removed = removeSSHConfigEntry(entries, id)
		changed = changed || removed
	}
	if !changed {
		return nil
	}
	return writeFileAtomic(s.FilePath, []byte(renderSSHConfigEntries(entries)))
}

// Reconcile computes the rebuild of one tenant's entries against its live
// Machines and returns the changes and a function that writes them.
func (s sshConfigStore) Reconcile(install, tenantName string, live map[string]sshConfigLiveMachine) ([]string, func() error, error) {
	entries, err := loadSSHConfigEntries(s.FilePath)
	if err != nil || entries == nil {
		return nil, func() error { return nil }, err
	}
	reconciled, changes := reconcileSSHConfigEntries(entries, install, tenantName, live)
	apply := func() error {
		if len(changes) == 0 {
			return nil
		}
		return writeFileAtomic(s.FilePath, []byte(renderSSHConfigEntries(reconciled)))
	}
	return changes, apply, nil
}

// Included reports whether ~/.ssh/config already includes the SSH Config File.
func (s sshConfigStore) Included() bool {
	existing, err := os.ReadFile(s.UserSSHPath)
	if err != nil {
		return false
	}
	_, changed := ensureSSHConfigInclude(string(existing), s.IncludePath, s.FilePath)
	return !changed
}

func (s sshConfigStore) ensureInclude() error {
	if strings.TrimSpace(s.UserSSHPath) == "" {
		return fmt.Errorf("cannot resolve ~/.ssh/config")
	}
	existing, err := os.ReadFile(s.UserSSHPath)
	if err != nil && !os.IsNotExist(err) {
		return fmt.Errorf("read %s: %w", s.UserSSHPath, err)
	}
	updated, changed := ensureSSHConfigInclude(string(existing), s.IncludePath, s.FilePath)
	if !changed {
		return nil
	}
	// A dotfile manager often links ~/.ssh/config; write through the link
	// rather than replacing it with a plain file.
	target := s.UserSSHPath
	if resolved, err := filepath.EvalSymlinks(target); err == nil {
		target = resolved
	}
	return writeFileAtomic(target, []byte(updated))
}
