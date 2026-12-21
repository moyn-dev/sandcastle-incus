package cli

import (
	"context"
	"fmt"
	"os"
	"sort"
	"strings"
	"text/tabwriter"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
)

// The tree behind `sc ls <path>`: every level's children, one data source per
// level, so a path listing is a walk over them. Root lists the installs (the
// user config's Auth Hostnames), an install its accessible tenants (its Auth
// App, recorded enrollments offline), a tenant its projects (Auth App
// resource cache, live Incus fallback) and a project its machines (`sc ls`'s
// own cache-first listing). Below the install level every lookup goes
// through the remote enrolled for the tenant.

// pathEntry is one child of a directory in the tree.
type pathEntry struct {
	Name string `json:"name"`
	// Path is the entry's absolute Sandcastle Path.
	Path string `json:"path,omitempty"`
	// RemotePath is a machine's path in the remote form of ADR-0030
	// (/remote/tenant/project/machine), kept for one minor release.
	RemotePath string `json:"remote_path,omitempty"`
	// Kind is the child's level: install, tenant, project or machine.
	Kind string `json:"kind"`
	// Fields carries the long-format columns for the entry, in column order.
	Fields []string `json:"fields,omitempty"`
	// State and PrivateIP name a machine's STATE and IP columns, so a
	// script need not count positions in Fields.
	State     string `json:"state,omitempty"`
	PrivateIP string `json:"privateIP,omitempty"`
	// PublicHostnames is a machine's set of Machine Public Hostnames, as
	// the project listing's field of the same name has it.
	PublicHostnames []string `json:"publicHostnames,omitempty"`
	// DefaultPort is where sidecar routing sends the machine's derived
	// name (meta.Machine.EffectiveDefaultPort).
	DefaultPort int `json:"defaultPort,omitempty"`
	// CreatedAt is a machine's creation time, RFC 3339 in UTC, when Incus
	// reports one.
	CreatedAt string `json:"createdAt,omitempty"`
}

// pathListing is one directory's listing.
type pathListing struct {
	Path    string      `json:"path"`
	Level   string      `json:"level"`
	Entries []pathEntry `json:"entries"`
	// Machine is set when the path named a machine (a leaf) rather than a
	// directory; Entries is then that one machine.
	Machine bool `json:"machine,omitempty"`
}

// pathListPayload is what `sc ls <path…>` returns: one listing per matched
// directory (or leaf), plus the directories that could not be read.
type pathListPayload struct {
	Listings []pathListing `json:"listings"`
	Warnings []string      `json:"warnings,omitempty"`
}

// pathListOptions are `sc ls`'s path-mode flags.
type pathListOptions struct {
	Long      bool
	Directory bool
	Recursive bool
}

// longColumns are the long-format headers per directory level.
func longColumns(depth int) []string {
	switch depth {
	case levelRoot:
		return []string{"INSTALL", "AUTH", "REMOTES"}
	case levelInstall:
		return []string{"TENANT", "ROLE", "SHARED", "REMOTE"}
	case levelTenant:
		return []string{"PROJECT", "DOMAIN", "IMAGE"}
	default:
		return []string{"MACHINE", "TYPE", "STATE", "IP", "CREATED", "RENDERED"}
	}
}

// configForPosition returns a command config bound to the remote and tenant
// a path names. The current remote costs nothing; another enrolled remote is
// bound like the "<remote>:" prefix binds it, carrying that install's own
// login (the bare binding only carries its certificate). A tenant other than
// the remote's is set as the Current Tenant of the returned config. The
// returned func unbinds and MUST be called.
func configForPosition(config commandConfig, remote string, tenant string) (commandConfig, func(), error) {
	noop := func() {}
	current := strings.TrimSpace(config.adminConfig.Remote)
	if remote == "" || remote == current {
		if tenant == "" || tenant == strings.TrimSpace(config.adminConfig.Tenant) {
			return config, noop, nil
		}
		scoped := config
		scoped.adminConfig.Tenant = tenant
		return newUserCommandConfig(scoped.name, scoped.stdin, scoped.stdout, scoped.stderr, scoped.adminConfig), noop, nil
	}
	dir := scconfig.ResolveConfigPath(remote)
	if dir == "" {
		return config, noop, fmt.Errorf("no enrolled Sandcastle remote %q; run `sc remote list` to see installs", remote)
	}
	prev, had := os.LookupEnv("INCUS_CONF")
	os.Setenv("INCUS_CONF", dir)
	restore := func() {
		if had {
			os.Setenv("INCUS_CONF", prev)
		} else {
			os.Unsetenv("INCUS_CONF")
		}
	}
	admin := adminForRemote(config.adminConfig, remote)
	if tenant != "" {
		admin.Tenant = tenant
		admin.Project = shortProjectName(scconfig.SharedIncusRemoteProject(remote), tenant)
	}
	return newUserCommandConfig(config.name, config.stdin, config.stdout, config.stderr, admin), restore, nil
}

// childrenOf lists the children of a directory in the tree.
func childrenOf(ctx context.Context, config commandConfig, segments []string) ([]pathEntry, error) {
	ix := loadInstallIndex()
	switch len(segments) {
	case levelRoot:
		return installEntries(ix), nil
	case levelInstall:
		return tenantEntries(ctx, config, ix, segments[0])
	}
	if len(segments) > levelProject {
		return nil, fmt.Errorf("%s is a machine, not a directory", formatPath(segments))
	}
	remote, err := ix.positionRemote(config, segments[0], segments[1])
	if err != nil {
		return nil, err
	}
	if len(segments) == levelTenant {
		return projectEntries(ctx, config, remote, segments[1])
	}
	entries, err := machineEntries(ctx, config, segments[0]+"/"+segments[1], remote, segments[1], segments[2])
	for i := range entries {
		entries[i].RemotePath = formatPath([]string{remote, segments[1], segments[2], entries[i].Name})
	}
	return entries, err
}

func installEntries(ix installIndex) []pathEntry {
	entries := []pathEntry{}
	for _, record := range ix.installs {
		entries = append(entries, pathEntry{Name: record.Name, Kind: "install", Fields: []string{record.Name, displayValue(record.AuthHost), displayValue(strings.Join(record.sortedRemotes(), ","))}})
	}
	return entries
}

// installTenants asks an install's Auth App for the tenants the user can
// access, with the login of one of its remotes (the anchor), or the token
// recorded for its Auth Hostname when no remote is enrolled.
func installTenants(ctx context.Context, config commandConfig, ix installIndex, install string) ([]authapp.TenantAccessSummary, error) {
	if config.authTenants != nil {
		return config.authTenants.ListTenants(ctx)
	}
	if remote := ix.anchorRemote(config, install); remote != "" {
		bound, restore, err := configForPosition(config, remote, "")
		if err != nil {
			return nil, err
		}
		defer restore()
		client, err := tenantClient(bound)
		if err != nil {
			return nil, err
		}
		return client.ListTenants(ctx)
	}
	record, ok := ix.install(install)
	if !ok || record.AuthHost == "" {
		return nil, fmt.Errorf("no install %q", install)
	}
	cfg, _ := scconfig.LoadSandcastleConfig(scconfig.DefaultConfigPath())
	token := cfg.AuthTokenForAuthHostname(record.AuthHost)
	if token == "" {
		return nil, fmt.Errorf("no CLI Auth Token for %s; run sc login %s", record.AuthHost, record.AuthHost)
	}
	return authapp.DeviceClient{BaseURL: record.AuthHost, AuthToken: token}.ListTenants(ctx)
}

// tenantEntries lists every tenant the install's Auth App says the user can
// access (ADR-0032 decision 2), with the remote enrolled for it here, if any.
// When the Auth App does not answer, the tenants enrolled on this client
// stand in, and a note on stderr says the list may be incomplete: a down
// install must not hide its paths.
func tenantEntries(ctx context.Context, config commandConfig, ix installIndex, install string) ([]pathEntry, error) {
	record, known := ix.install(install)
	if !known {
		if _, err := ix.positionRemote(config, install, ""); err != nil {
			return nil, err
		}
	}
	entries := []pathEntry{}
	tenants, err := installTenants(ctx, config, ix, install)
	if err == nil {
		for _, row := range tenantListRows(tenants, strings.TrimSpace(config.adminConfig.Tenant)) {
			entries = append(entries, pathEntry{Name: row.Tenant, Kind: "tenant", Fields: []string{row.Tenant, row.Role, yesNo(row.Shared), displayValue(record.Remotes[row.Tenant])}})
		}
	} else {
		recorded := record.sortedTenants()
		if len(recorded) == 0 {
			return nil, err
		}
		if config.stderr != nil {
			fmt.Fprintf(config.stderr, "note: %s: %v; listing the tenants enrolled on this client, which may be incomplete\n", formatPath([]string{install}), err)
		}
		for _, tenantName := range recorded {
			entries = append(entries, pathEntry{Name: tenantName, Kind: "tenant", Fields: []string{tenantName, "-", "-", record.Remotes[tenantName]}})
		}
	}
	sort.Slice(entries, func(i, j int) bool { return entries[i].Name < entries[j].Name })
	return entries, nil
}

func projectEntries(ctx context.Context, config commandConfig, remote string, tenantName string) ([]pathEntry, error) {
	bound, restore, err := configForPosition(config, remote, tenantName)
	if err != nil {
		return nil, err
	}
	defer restore()
	summary, err := currentTenantSummary(ctx, bound)
	if err != nil {
		return nil, err
	}
	entries := []pathEntry{}
	for _, project := range summary.Projects {
		entries = append(entries, pathEntry{Name: project.Name, Kind: "project", Fields: []string{project.Name, project.Domain, project.Image}})
	}
	sort.Slice(entries, func(i, j int) bool { return entries[i].Name < entries[j].Name })
	return entries, nil
}

// machineEntries lists a project's machines. key is the tenant's path
// (install/tenant), the key markBatch records.
func machineEntries(ctx context.Context, config commandConfig, key string, remote string, tenantName string, project string) ([]pathEntry, error) {
	cache := treeCacheFrom(ctx)
	if cache != nil {
		if byProject, ok := cache.machines[key]; ok {
			return machineEntriesOf(byProject[project]), nil
		}
	}
	bound, restore, err := configForPosition(config, remote, tenantName)
	if err != nil {
		return nil, err
	}
	defer restore()
	if cache != nil && cache.batch[key] {
		// A glob is about to visit several projects of this tenant: one
		// tenant-wide request, served per project from memory, instead of
		// one round trip per project (22 projects took 3.7 s that way).
		request := listMachinesRequest{AllProjects: true}
		result, ok := listMachinesViaCache(ctx, bound, request, listRenderOptions{})
		if !ok {
			if result, err = listMachines(ctx, bound, request); err != nil {
				return nil, err
			}
		}
		byProject := map[string][]meta.Machine{}
		for _, m := range result.Machines {
			byProject[m.Project] = append(byProject[m.Project], m)
		}
		cache.machines[key] = byProject
		return machineEntriesOf(byProject[project]), nil
	}
	request := listMachinesRequest{Project: project}
	result, ok := listMachinesViaCache(ctx, bound, request, listRenderOptions{})
	if !ok {
		if result, err = listMachines(ctx, bound, request); err != nil {
			return nil, err
		}
	}
	return machineEntriesOf(result.Machines), nil
}

func machineState(m meta.Machine) string {
	if m.Running {
		return "running"
	}
	return "stopped"
}

func machineEntriesOf(machines []meta.Machine) []pathEntry {
	entries := []pathEntry{}
	for _, m := range machines {
		state := machineState(m)
		entries = append(entries, pathEntry{Name: m.Name, Kind: "machine", Fields: []string{m.Name, m.Type, state, m.PrivateIP, formatListCreatedAt(m.CreatedAt), displayValue(m.RenderedVersion)}, State: state, PrivateIP: m.PrivateIP, PublicHostnames: m.PublicNames(), DefaultPort: m.EffectiveDefaultPort(), CreatedAt: m.CreatedAt})
	}
	sort.Slice(entries, func(i, j int) bool { return entries[i].Name < entries[j].Name })
	return entries
}

// treeCache is one path listing's memory: machines already fetched per
// tenant (install/tenant → project → machines), and the tenants a glob is
// about to sweep, whose first project visit fetches the whole tenant. It
// rides the context so childrenOf keeps its signature for completion.
type treeCache struct {
	machines map[string]map[string][]meta.Machine
	batch    map[string]bool
}

type treeCacheKey struct{}

func withTreeCache(ctx context.Context) (context.Context, *treeCache) {
	cache := &treeCache{machines: map[string]map[string][]meta.Machine{}, batch: map[string]bool{}}
	return context.WithValue(ctx, treeCacheKey{}, cache), cache
}

func treeCacheFrom(ctx context.Context) *treeCache {
	cache, _ := ctx.Value(treeCacheKey{}).(*treeCache)
	return cache
}

// markBatch notes that the projects of a tenant-level match will be swept.
func (c *treeCache) markBatch(segments []string) {
	if c != nil && len(segments) == levelTenant {
		c.batch[segments[0]+"/"+segments[1]] = true
	}
}

// pathMatch is one path a (possibly globbing) argument expanded to.
type pathMatch struct {
	Segments []string
	// Entry is set for a machine (leaf) match, carrying its long fields.
	Entry *pathEntry
	// Loose marks a match a "**" produced: its depth is not the pattern's,
	// so a literal segment after it is checked against the children rather
	// than appended on trust.
	Loose bool
}

// expandPath expands globs in a path against the tree, one pattern segment
// at a time over the current set of matches. A literal directory segment is
// taken as is (listing it later reports whether it exists); a literal
// machine is checked against its project, since a leaf has no listing of its
// own to fail. "**" matches zero or more levels: each match stays and every
// descendant joins, as deep as the remaining segments leave room for. A
// subtree that cannot be read under "**" becomes a warning rather than
// failing the whole expansion.
func expandPath(ctx context.Context, config commandConfig, segments []string, warnings *[]string) ([]pathMatch, error) {
	matches := []pathMatch{{Segments: []string{}}}
	for index, segment := range segments {
		last := index == len(segments)-1
		remaining := fixedSegments(segments[index+1:])
		next := []pathMatch{}
		for _, match := range matches {
			if match.Entry != nil {
				continue // a machine has no children
			}
			if segment == globstar {
				loose := match
				loose.Loose = true
				next = append(next, loose)
				next = append(next, descendants(ctx, config, match.Segments, levelMachine-remaining, warnings)...)
				continue
			}
			if naming.IsPattern(segment) {
				treeCacheFrom(ctx).markBatch(match.Segments)
			}
			leaf := len(match.Segments) == levelProject
			if !naming.IsPattern(segment) && !leaf && !match.Loose {
				next = append(next, pathMatch{Segments: appendSegment(match.Segments, segment)})
				continue
			}
			children, err := childrenOf(ctx, config, match.Segments)
			if err != nil {
				if match.Loose {
					if warnings != nil {
						*warnings = append(*warnings, fmt.Sprintf("%s: %v", formatPath(match.Segments), err))
					}
					continue
				}
				return nil, err
			}
			for _, child := range children {
				if !naming.MatchName(segment, child.Name) {
					continue
				}
				expanded := pathMatch{Segments: appendSegment(match.Segments, child.Name), Loose: match.Loose}
				if leaf {
					entry := child
					expanded.Entry = &entry
				}
				next = append(next, expanded)
			}
		}
		if len(next) == 0 {
			if last && !naming.IsPattern(segment) {
				return nil, fmt.Errorf("no such %s: %s", levelName(len(segments)), formatPath(segments))
			}
			return nil, fmt.Errorf("nothing matches %q in %s", segment, formatPath(segments[:index]))
		}
		matches = dedupeMatches(next)
	}
	return matches, nil
}

// descendants walks a directory down to maxDepth, returning every path
// below it (machines as leaves with their entry).
func descendants(ctx context.Context, config commandConfig, segments []string, maxDepth int, warnings *[]string) []pathMatch {
	if len(segments) >= maxDepth {
		return nil
	}
	if maxDepth > levelProject {
		treeCacheFrom(ctx).markBatch(segments)
	}
	children, err := childrenOf(ctx, config, segments)
	if err != nil {
		if warnings != nil {
			*warnings = append(*warnings, fmt.Sprintf("%s: %v", formatPath(segments), err))
		}
		return nil
	}
	out := []pathMatch{}
	for _, child := range children {
		childSegments := appendSegment(segments, child.Name)
		match := pathMatch{Segments: childSegments, Loose: true}
		if len(childSegments) == levelMachine {
			entry := child
			match.Entry = &entry
		}
		out = append(out, match)
		if len(childSegments) < levelMachine {
			out = append(out, descendants(ctx, config, childSegments, maxDepth, warnings)...)
		}
	}
	return out
}

func appendSegment(segments []string, segment string) []string {
	return append(append(make([]string, 0, len(segments)+1), segments...), segment)
}

// dedupeMatches drops paths a "**" produced twice (as itself and as a
// descendant of a shallower match), keeping first-seen order.
func dedupeMatches(matches []pathMatch) []pathMatch {
	seen := map[string]bool{}
	out := make([]pathMatch, 0, len(matches))
	for _, match := range matches {
		key := formatPath(match.Segments)
		if seen[key] {
			continue
		}
		seen[key] = true
		out = append(out, match)
	}
	return out
}

// listPaths is `sc ls` in path mode: each argument is expanded, every match
// is listed (a directory's children, or the leaf itself), and directories
// recurse with -R.
func listPaths(ctx context.Context, config commandConfig, args []string, options pathListOptions) (pathListPayload, error) {
	ctx, _ = withTreeCache(ctx)
	payload := pathListPayload{Listings: []pathListing{}}
	if len(args) == 0 {
		args = []string{"."}
	}
	for _, arg := range args {
		segments, err := resolvePath(config, arg)
		if err != nil {
			return payload, err
		}
		matches, err := expandPath(ctx, config, segments, &payload.Warnings)
		if err != nil {
			return payload, err
		}
		for _, match := range matches {
			if len(match.Segments) == levelRoot {
				// "**" matched nothing: the argument's own directory.
				if err := listDirectory(ctx, config, match.Segments, options.Recursive, &payload); err != nil {
					return payload, err
				}
				continue
			}
			if match.Entry != nil {
				entry := *match.Entry
				entry.Path = formatPath(match.Segments)
				payload.Listings = append(payload.Listings, pathListing{Path: entry.Path, Level: "machine", Machine: true, Entries: []pathEntry{entry}})
				continue
			}
			if options.Directory {
				payload.Listings = append(payload.Listings, pathListing{Path: formatPath(match.Segments), Level: levelName(len(match.Segments)), Entries: []pathEntry{{Name: match.Segments[len(match.Segments)-1], Path: formatPath(match.Segments), Kind: levelName(len(match.Segments))}}})
				continue
			}
			if err := listDirectory(ctx, config, match.Segments, options.Recursive, &payload); err != nil {
				return payload, err
			}
		}
	}
	payload.Warnings = dedupeStrings(payload.Warnings)
	return payload, nil
}

func dedupeStrings(values []string) []string {
	seen := map[string]bool{}
	out := values[:0]
	for _, value := range values {
		if seen[value] {
			continue
		}
		seen[value] = true
		out = append(out, value)
	}
	return out
}

// listDirectory appends one directory's listing, recursing into its child
// directories when asked. A child that cannot be read becomes a warning, so
// one unreachable install does not hide the others (as `sc ls '*:*:*'` does).
func listDirectory(ctx context.Context, config commandConfig, segments []string, recursive bool, payload *pathListPayload) error {
	if recursive {
		// -R visits every project of a tenant: fetch its machines once.
		treeCacheFrom(ctx).markBatch(segments)
	}
	children, err := childrenOf(ctx, config, segments)
	if err != nil {
		if len(segments) > levelRoot && len(payload.Listings) > 0 {
			payload.Warnings = append(payload.Warnings, fmt.Sprintf("%s: %v", formatPath(segments), err))
			return nil
		}
		return err
	}
	for i := range children {
		children[i].Path = formatPath(appendSegment(segments, children[i].Name))
	}
	payload.Listings = append(payload.Listings, pathListing{Path: formatPath(segments), Level: levelName(len(segments)), Entries: children})
	if !recursive || len(segments) >= levelProject {
		return nil
	}
	for _, child := range children {
		if err := listDirectory(ctx, config, append(append([]string{}, segments...), child.Name), recursive, payload); err != nil {
			return err
		}
	}
	return nil
}

// formatPathList renders path-mode output the way ls does with files and
// directories: every matched machine (a leaf) is a file — all of them go
// first, together, one path per line, or one table with the path in the
// MACHINE column under -l; then every matched directory as its own block,
// its Sandcastle Path on the first line and its entries below, blocks
// separated by a blank line. -d prints only the matching paths.
func formatPathList(payload pathListPayload, options pathListOptions) string {
	var b strings.Builder
	for _, warning := range payload.Warnings {
		fmt.Fprintf(&b, "warning: %s\n", warning)
	}
	if options.Directory {
		for _, listing := range payload.Listings {
			fmt.Fprintln(&b, listing.Path)
		}
		return strings.TrimRight(b.String(), "\n")
	}
	leaves := []pathEntry{}
	for _, listing := range payload.Listings {
		if !listing.Machine {
			continue
		}
		for _, entry := range listing.Entries {
			named := entry
			named.Fields = append([]string{listing.Path}, entry.Fields[1:]...)
			named.Name = listing.Path
			leaves = append(leaves, named)
		}
	}
	blockBefore := false
	if len(leaves) > 0 {
		if options.Long {
			writeEntryTable(&b, levelProject, leaves)
		} else {
			for _, leaf := range leaves {
				fmt.Fprintln(&b, leaf.Name)
			}
		}
		blockBefore = true
	}
	for _, listing := range payload.Listings {
		if listing.Machine {
			continue
		}
		if blockBefore {
			b.WriteString("\n")
		}
		blockBefore = true
		fmt.Fprintln(&b, listing.Path)
		if len(listing.Entries) == 0 {
			continue
		}
		if options.Long {
			writeEntryTable(&b, entryDepth(listing), listing.Entries)
			continue
		}
		for _, entry := range listing.Entries {
			fmt.Fprintln(&b, entry.Name)
		}
	}
	return strings.TrimRight(b.String(), "\n")
}

// entryDepth is the directory depth whose columns describe the listing's
// entries: a machine listing shows machine columns, a project listing too.
func entryDepth(listing pathListing) int {
	if listing.Machine {
		return levelProject
	}
	switch listing.Level {
	case "root":
		return levelRoot
	case "install":
		return levelInstall
	case "tenant":
		return levelTenant
	}
	return levelProject
}

func writeEntryTable(b *strings.Builder, depth int, entries []pathEntry) {
	table := tabwriter.NewWriter(b, 0, 0, 2, ' ', 0)
	fmt.Fprintln(table, strings.Join(longColumns(depth), "\t"))
	for _, entry := range entries {
		fields := entry.Fields
		if len(fields) == 0 {
			fields = []string{entry.Name}
		}
		fmt.Fprintln(table, strings.Join(fields, "\t"))
	}
	table.Flush()
}
