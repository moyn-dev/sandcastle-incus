package incusx

import (
	"context"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/pem"
	"errors"
	"fmt"
	"net/http"
	"sort"
	"strings"
	"time"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/usertrust"
)

// errRestrictedCertificateNotFound marks a Grant/Revoke lookup that found no
// trust entry under the plan's certificate name. With shared client identity
// the keypair's one trust entry is named after whichever tenant enrolled it
// first, so callers holding the caller's certificate can recover by unioning
// projects into that entry by fingerprint instead (EnsureClientCertificate).
var errRestrictedCertificateNotFound = errors.New("restricted certificate not found")

// TrustServer is the part of the Incus API the trust manager uses. It reads
// projects to decide which tenant a project belongs to (tenantProjects).
type TrustServer interface {
	GetCertificates() ([]api.Certificate, error)
	GetProjects() ([]api.Project, error)
	UpdateCertificate(fingerprint string, certificate api.CertificatePut, ETag string) error
	DeleteCertificate(fingerprint string) error
	CreateCertificateToken(certificate api.CertificatesPost) (incus.Operation, error)
}

// trustCertificateAdder is the part of the Incus API that trusts a
// certificate directly, without an enrollment token.
type trustCertificateAdder interface {
	CreateCertificate(certificate api.CertificatesPost) error
}

type TrustManager struct {
	Remote     string
	ConfigPath string
	Server     TrustServer
}

func NewTrustManager(remote string) TrustManager {
	return TrustManager{Remote: remote}
}

func NewTrustManagerForServer(server incus.InstanceServer) TrustManager {
	return TrustManager{Server: server}
}

func (m TrustManager) Grant(ctx context.Context, plan usertrust.UserPlan) error {
	server, err := m.server()
	if err != nil {
		return err
	}
	certs, err := findCertificates(server, plan.CertificateName)
	if err != nil {
		return err
	}
	granted := 0
	for _, cert := range certs {
		if err := validateGrantCertificate(cert, plan.CertificateName); err != nil {
			return err
		}
		// A restricted client entry with ZERO projects is a dead keypair: every
		// live device holds at least one project (enrollment grants one, and
		// #113 sweeps entries a teardown emptied). Extending it would re-arm
		// standing trust nothing legitimate uses (#115) — skip, never grant.
		if len(cert.Projects) == 0 {
			continue
		}
		if err := extendCertificateProjects(server, cert, plan); err != nil {
			return err
		}
		granted++
	}
	if granted == 0 {
		return fmt.Errorf("every trust entry named %q holds no projects (dead keypairs from torn-down tenants); remove them (`incus config trust remove <fingerprint>`) and re-enroll the user", plan.CertificateName)
	}
	return nil
}

// extendCertificateProjects unions plan.Projects into one trust entry — the
// shared write behind Grant and GrantTenantFleet.
func extendCertificateProjects(server TrustServer, cert api.Certificate, plan usertrust.UserPlan) error {
	projects := mergeProjects(cert.Projects, plan.Projects)
	if err := server.UpdateCertificate(cert.Fingerprint, api.CertificatePut{
		Name:        cert.Name,
		Type:        api.CertificateTypeClient,
		Restricted:  true,
		Projects:    projects,
		Certificate: cert.Certificate,
		Description: plan.Description,
	}, ""); err != nil {
		return fmt.Errorf("update certificate %s: %w", cert.Fingerprint[:min(12, len(cert.Fingerprint))], err)
	}
	return nil
}

// GrantTenantFleet extends the tenant's OTHER enrolled devices with
// plan.Projects: trust entries under plan.CertificateName that ALREADY hold a
// project of the tenant (see tenantProjects). Same-named entries with no such project are never touched —
// a name-bucket Grant re-armed dead keypairs whose project names recurred
// (#115); an entry emptied by a teardown, or one granting only another
// tenant's projects, is not part of this tenant's fleet. The CALLER's own
// certificate is extended separately by fingerprint (EnsureClientCertificate).
// Finding no fleet entries is a no-op, not an error.
func (m TrustManager) GrantTenantFleet(ctx context.Context, plan usertrust.UserPlan, tenantNamespace string) error {
	tenantNamespace = strings.TrimSpace(tenantNamespace)
	if tenantNamespace == "" || strings.TrimSpace(plan.CertificateName) == "" {
		return nil
	}
	server, err := m.server()
	if err != nil {
		return err
	}
	owned, err := tenantProjects(server, tenantNamespace)
	if err != nil {
		return err
	}
	certificates, err := server.GetCertificates()
	if err != nil {
		return fmt.Errorf("list Incus certificates: %w", err)
	}
	for _, cert := range certificates {
		if cert.Name != plan.CertificateName || cert.Type != api.CertificateTypeClient || !cert.Restricted {
			continue
		}
		if !holdsAny(cert.Projects, owned) {
			continue
		}
		if err := extendCertificateProjects(server, cert, plan); err != nil {
			return err
		}
	}
	return nil
}

func (m TrustManager) Revoke(ctx context.Context, plan usertrust.UserPlan) error {
	server, err := m.server()
	if err != nil {
		return err
	}
	certs, err := findCertificates(server, plan.CertificateName)
	if err != nil {
		return err
	}
	for _, cert := range certs {
		if err := validateGrantCertificate(cert, plan.CertificateName); err != nil {
			return err
		}
		projects := removeProjects(cert.Projects, plan.Projects)
		if err := server.UpdateCertificate(cert.Fingerprint, api.CertificatePut{
			Name:        cert.Name,
			Type:        api.CertificateTypeClient,
			Restricted:  true,
			Projects:    projects,
			Certificate: cert.Certificate,
			Description: plan.Description,
		}, ""); err != nil {
			return fmt.Errorf("update certificate %s: %w", cert.Fingerprint[:12], err)
		}
	}
	return nil
}

func (m TrustManager) Delete(ctx context.Context, plan usertrust.UserPlan) error {
	server, err := m.server()
	if err != nil {
		return err
	}
	certs, err := findCertificates(server, plan.CertificateName)
	if err != nil {
		return err
	}
	for _, cert := range certs {
		if err := validateGrantCertificate(cert, plan.CertificateName); err != nil {
			return err
		}
		if err := server.DeleteCertificate(cert.Fingerprint); err != nil {
			return fmt.Errorf("delete certificate %s: %w", cert.Fingerprint[:12], err)
		}
	}
	return nil
}

func (m TrustManager) ListTenantUsers(ctx context.Context, plan usertrust.TenantUsersPlan) (usertrust.TenantUsersResult, error) {
	server, err := m.server()
	if err != nil {
		return usertrust.TenantUsersResult{}, err
	}
	owned, err := tenantProjects(server, plan.IncusProject)
	if err != nil {
		return usertrust.TenantUsersResult{}, err
	}
	certificates, err := server.GetCertificates()
	if err != nil {
		return usertrust.TenantUsersResult{}, fmt.Errorf("list Incus certificates: %w", err)
	}
	users := []string{}
	for _, cert := range certificates {
		if cert.Type != api.CertificateTypeClient || !cert.Restricted {
			continue
		}
		// A tenant's users are the entries holding ANY project of its
		// namespace: a Personal Tenant's own login certificate holds the app
		// projects but not the infra project, so matching the infra project
		// alone listed "none" for every personal tenant.
		if !holdsAny(cert.Projects, owned) {
			continue
		}
		user := strings.TrimPrefix(cert.Name, usertrust.CertificateNamePrefix)
		if user == "" {
			user = cert.Name
		}
		users = append(users, user)
	}
	sort.Strings(users)
	return usertrust.TenantUsersResult{
		Tenant:       plan.Tenant,
		IncusProject: plan.IncusProject,
		Users:        users,
	}, nil
}

// EnsureClientCertificate implements shared client identity across installs
// sharing one Incus daemon: when the client's existing certificate is already
// trusted (enrolled by ANY install), Incus keys trust by fingerprint — one
// entry, one project list — so this unions the plan's projects into that
// entry instead of trying to add the certificate again. Returns whether the
// certificate was found (true = enrollment token redemption will be a no-op
// for the client; the union here is what actually grants access).
func (m TrustManager) EnsureClientCertificate(ctx context.Context, certificatePEM string, plan usertrust.UserPlan) (bool, error) {
	fingerprint, err := certificatePEMFingerprint(certificatePEM)
	if err != nil {
		return false, err
	}
	server, err := m.server()
	if err != nil {
		return false, err
	}
	certificates, err := server.GetCertificates()
	if err != nil {
		return false, err
	}
	for _, cert := range certificates {
		if !strings.EqualFold(cert.Fingerprint, fingerprint) {
			continue
		}
		projects := mergeProjects(cert.Projects, plan.Projects)
		description := cert.Description
		if description == "" {
			description = plan.Description
		}
		if err := server.UpdateCertificate(cert.Fingerprint, api.CertificatePut{
			Name:        cert.Name,
			Type:        api.CertificateTypeClient,
			Restricted:  true,
			Projects:    projects,
			Certificate: cert.Certificate,
			Description: description,
		}, ""); err != nil {
			return false, fmt.Errorf("extend certificate %s: %w", cert.Fingerprint[:12], err)
		}
		return true, nil
	}
	return false, nil
}

// EnsureScopedCertificate trusts certificatePEM as a restricted client
// certificate whose projects are EXACTLY projects. Unlike a user grant it
// never unions: a service credential (the Kitchen's) must lose a project the
// operator no longer names. It reports whether the trust store changed.
func (m TrustManager) EnsureScopedCertificate(ctx context.Context, certificatePEM, name, description string, projects []string) (bool, error) {
	fingerprint, err := certificatePEMFingerprint(certificatePEM)
	if err != nil {
		return false, err
	}
	if len(projects) == 0 {
		return false, fmt.Errorf("a restricted certificate needs at least one project")
	}
	want := append([]string{}, projects...)
	sort.Strings(want)
	server, err := m.server()
	if err != nil {
		return false, err
	}
	certificates, err := server.GetCertificates()
	if err != nil {
		return false, fmt.Errorf("list Incus certificates: %w", err)
	}
	for _, cert := range certificates {
		if !strings.EqualFold(cert.Fingerprint, fingerprint) {
			continue
		}
		have := append([]string{}, cert.Projects...)
		sort.Strings(have)
		if cert.Restricted && cert.Type == api.CertificateTypeClient && cert.Name == name && strings.Join(have, ",") == strings.Join(want, ",") {
			return false, nil
		}
		if err := server.UpdateCertificate(cert.Fingerprint, api.CertificatePut{
			Name:        name,
			Type:        api.CertificateTypeClient,
			Restricted:  true,
			Projects:    want,
			Certificate: cert.Certificate,
			Description: description,
		}, ""); err != nil {
			return false, fmt.Errorf("scope certificate %s: %w", cert.Fingerprint[:12], err)
		}
		return true, nil
	}
	adder, ok := server.(trustCertificateAdder)
	if !ok {
		return false, fmt.Errorf("this Incus connection cannot add a certificate")
	}
	block, _ := pem.Decode([]byte(certificatePEM))
	if err := adder.CreateCertificate(api.CertificatesPost{
		CertificatePut: api.CertificatePut{
			Name:        name,
			Type:        api.CertificateTypeClient,
			Restricted:  true,
			Projects:    want,
			Certificate: base64.StdEncoding.EncodeToString(block.Bytes),
			Description: description,
		},
	}); err != nil {
		return false, fmt.Errorf("trust certificate %s: %w", name, err)
	}
	return true, nil
}

// kitchenCertificatePrefix starts the name of every Kitchen trust entry.
// A person's entries start with usertrust.CertificateNamePrefix.
const kitchenCertificatePrefix = "kitchen-"

func isKitchenCertificate(cert api.Certificate) bool {
	return strings.HasPrefix(cert.Name, kitchenCertificatePrefix)
}

// RemoveKitchenCertificate removes a Kitchen's trust entries: the one with
// the recorded fingerprint, and any entry carrying the Kitchen's name. Both
// come from the tenant's Kitchen record, never from the Machine. Entries that
// are already gone are not an error.
func (m TrustManager) RemoveKitchenCertificate(ctx context.Context, fingerprint, name string) (int, error) {
	server, err := m.server()
	if err != nil {
		return 0, err
	}
	certificates, err := server.GetCertificates()
	if err != nil {
		return 0, fmt.Errorf("list Incus certificates: %w", err)
	}
	removed := 0
	for _, cert := range certificates {
		byFingerprint := fingerprint != "" && strings.EqualFold(cert.Fingerprint, fingerprint)
		byName := name != "" && cert.Name == name && isKitchenCertificate(cert)
		if !byFingerprint && !byName {
			continue
		}
		if err := server.DeleteCertificate(cert.Fingerprint); err != nil {
			return removed, fmt.Errorf("remove certificate %s: %w", cert.Fingerprint[:min(12, len(cert.Fingerprint))], err)
		}
		removed++
	}
	return removed, nil
}

// certificatePEMFingerprint returns the SHA-256 fingerprint (hex) of the
// first certificate in the PEM, matching Incus trust-store fingerprints.
func certificatePEMFingerprint(certificatePEM string) (string, error) {
	block, _ := pem.Decode([]byte(certificatePEM))
	if block == nil || block.Type != "CERTIFICATE" {
		return "", fmt.Errorf("no certificate in PEM")
	}
	sum := sha256.Sum256(block.Bytes)
	return hex.EncodeToString(sum[:]), nil
}

func (m TrustManager) CreateToken(ctx context.Context, plan usertrust.UserPlan) (usertrust.TokenResult, error) {
	server, err := m.server()
	if err != nil {
		return usertrust.TokenResult{}, err
	}
	// A certificate add token can only be minted when the daemon is listening on
	// the network ("Can't issue token when server isn't listening on network").
	// A freshly `incus admin init --minimal`'d host only has the unix socket, so
	// ensure the network listener is on before provisioning issues a token.
	if err := ensureServerListening(server); err != nil {
		return usertrust.TokenResult{}, err
	}
	op, err := server.CreateCertificateToken(api.CertificatesPost{
		Token: true,
		CertificatePut: api.CertificatePut{
			Name:        plan.CertificateName,
			Type:        api.CertificateTypeClient,
			Restricted:  plan.Restricted,
			Projects:    plan.Projects,
			Description: plan.Description,
		},
	})
	if err != nil {
		return usertrust.TokenResult{}, err
	}
	opAPI := op.Get()
	return tokenResult(plan, &opAPI)
}

// tokenResult reads the enrollment token out of its Incus operation.
func tokenResult(plan usertrust.UserPlan, op *api.Operation) (usertrust.TokenResult, error) {
	token, err := op.ToCertificateAddToken()
	if err != nil {
		return usertrust.TokenResult{}, err
	}
	remoteName := plan.RemoteName
	if remoteName == "" {
		remoteName = usertrust.RestrictedName(plan.User)
	}
	return usertrust.TokenResult{
		User:            plan.User,
		CertificateName: plan.CertificateName,
		RemoteName:      remoteName,
		Restricted:      plan.Restricted,
		Projects:        plan.Projects,
		Token:           token.String(),
		Operation:       op.ID,
	}, nil
}

// tokenOperationServer is the part of the Incus API that reads and cancels
// an enrollment token's operation.
type tokenOperationServer interface {
	GetOperation(uuid string) (*api.Operation, string, error)
	DeleteOperation(uuid string) error
}

// tokenReuseMargin is how long a reused token must stay valid at least. A
// token the server-wide core.remote_token_expiry ends sooner is replaced.
const tokenReuseMargin = 2 * time.Minute

// EnsureToken returns a pending enrollment token for plan. It reuses the
// token of previousOperation while that one is still pending, matches plan
// and does not expire soon; otherwise it removes it (when still pending)
// and creates a new one with CreateToken (#133).
func (m TrustManager) EnsureToken(ctx context.Context, plan usertrust.UserPlan, previousOperation string) (usertrust.TokenResult, error) {
	if previousOperation = strings.TrimSpace(previousOperation); previousOperation != "" {
		server, err := m.server()
		if err != nil {
			return usertrust.TokenResult{}, err
		}
		if ops, ok := server.(tokenOperationServer); ok {
			op, _, err := ops.GetOperation(previousOperation)
			switch {
			case err != nil && !api.StatusErrorCheck(err, http.StatusNotFound):
				return usertrust.TokenResult{}, fmt.Errorf("read enrollment token operation %s: %w", previousOperation, err)
			case err == nil && op.StatusCode == api.Running && op.Class == api.OperationClassToken:
				if tokenMatches(op, plan, time.Now()) {
					return tokenResult(plan, op)
				}
				if err := m.DeleteToken(ctx, previousOperation); err != nil {
					return usertrust.TokenResult{}, err
				}
			}
		}
	}
	return m.CreateToken(ctx, plan)
}

// tokenMatches reports whether a pending token operation was made for plan
// and stays valid for tokenReuseMargin.
func tokenMatches(op *api.Operation, plan usertrust.UserPlan, now time.Time) bool {
	if raw, ok := op.Metadata["expiresAt"].(string); ok && raw != "" {
		expiresAt, err := time.Parse(time.RFC3339Nano, raw)
		if err != nil || expiresAt.Before(now.Add(tokenReuseMargin)) {
			return false
		}
	}
	request, ok := op.Metadata["request"].(map[string]any)
	if !ok {
		return false
	}
	if name, _ := request["name"].(string); name != plan.CertificateName {
		return false
	}
	if restricted, _ := request["restricted"].(bool); restricted != plan.Restricted {
		return false
	}
	have := map[string]bool{}
	if projects, ok := request["projects"].([]any); ok {
		for _, project := range projects {
			if name, ok := project.(string); ok && name != "" {
				have[name] = true
			}
		}
	}
	want := map[string]bool{}
	for _, project := range plan.Projects {
		if project != "" {
			want[project] = true
		}
	}
	if len(have) != len(want) {
		return false
	}
	for project := range want {
		if !have[project] {
			return false
		}
	}
	return true
}

// DeleteToken removes a pending enrollment token. A token already redeemed
// or gone is not an error.
func (m TrustManager) DeleteToken(ctx context.Context, operation string) error {
	server, err := m.server()
	if err != nil {
		return err
	}
	ops, ok := server.(tokenOperationServer)
	if !ok {
		return fmt.Errorf("this Incus connection cannot remove an enrollment token")
	}
	if err := ops.DeleteOperation(operation); err != nil && !api.StatusErrorCheck(err, http.StatusNotFound) {
		return fmt.Errorf("remove enrollment token %s: %w", operation, err)
	}
	return nil
}

// defaultHostHTTPSAddress is where the host Incus listens for the network API.
// mTLS + restricted per-tenant certs are the isolation boundary (ADR-0017), so
// binding all interfaces is intentional; the client's remote URL is pinned to the
// sidecar's tailnet IP, not to whatever addresses the daemon advertises.
const defaultHostHTTPSAddress = ":8443"

// ensureServerListening turns on the daemon's network listener if it is off, so
// CreateCertificateToken can mint enrollment tokens. It is idempotent and a no-op
// when core.https_address is already set or the server can't be introspected.
func ensureServerListening(server TrustServer) error {
	full, ok := server.(incus.InstanceServer)
	if !ok {
		return nil
	}
	info, etag, err := full.GetServer()
	if err != nil {
		return fmt.Errorf("read Incus server config: %w", err)
	}
	if strings.TrimSpace(info.Config["core.https_address"]) != "" {
		return nil
	}
	put := info.Writable()
	if put.Config == nil {
		put.Config = map[string]string{}
	}
	put.Config["core.https_address"] = defaultHostHTTPSAddress
	if err := full.UpdateServer(put, etag); err != nil {
		return fmt.Errorf("enable Incus network listener (core.https_address=%s): %w", defaultHostHTTPSAddress, err)
	}
	return nil
}

func (m TrustManager) server() (TrustServer, error) {
	if m.Server != nil {
		return m.Server, nil
	}
	loaded, err := LoadCLIConfig(m.ConfigPath)
	if err != nil {
		return nil, fmt.Errorf("load Incus config: %w", err)
	}
	remote := m.Remote
	if remote == "" {
		remote = loaded.DefaultRemote
	}
	server, err := connectInstanceServer(loaded, remote)
	if err != nil {
		return nil, fmt.Errorf("connect to Incus remote %q: %w", remote, err)
	}
	return server, nil
}

func findCertificates(server TrustServer, name string) ([]api.Certificate, error) {
	certificates, err := server.GetCertificates()
	if err != nil {
		return nil, fmt.Errorf("list Incus certificates: %w", err)
	}
	var matches []api.Certificate
	for _, cert := range certificates {
		if cert.Name == name {
			matches = append(matches, cert)
		}
	}
	if len(matches) == 0 {
		return nil, fmt.Errorf("restricted certificate %q not found; create a token first and add the client certificate: %w", name, errRestrictedCertificateNotFound)
	}
	return matches, nil
}

func validateGrantCertificate(certificate api.Certificate, name string) error {
	if certificate.Type != api.CertificateTypeClient {
		return fmt.Errorf("restricted certificate %q is %q, want client certificate", name, certificate.Type)
	}
	if !certificate.Restricted {
		return fmt.Errorf("restricted certificate %q is not restricted", name)
	}
	return nil
}

func mergeProjects(existing []string, added []string) []string {
	seen := map[string]bool{}
	merged := make([]string, 0, len(existing)+len(added))
	for _, project := range append(existing, added...) {
		if project == "" || seen[project] {
			continue
		}
		seen[project] = true
		merged = append(merged, project)
	}
	return merged
}

func removeProjects(existing []string, removed []string) []string {
	removedSet := map[string]bool{}
	for _, project := range removed {
		removedSet[project] = true
	}
	result := make([]string, 0, len(existing))
	for _, project := range existing {
		if project == "" || removedSet[project] {
			continue
		}
		result = append(result, project)
	}
	return result
}

func containsProject(projects []string, want string) bool {
	for _, project := range projects {
		if project == want {
			return true
		}
	}
	return false
}

// errNoMemberCertificate marks a member lookup that found no live device
// certificate. A revoke treats it as nothing to do; every other error fails.
var errNoMemberCertificate = errors.New("no live restricted certificate")

// memberDeviceCertificates finds a Tenant Member's live device certificates:
// the entries named plan.CertificateName, else — shared client identity: a
// keypair's ONE trust entry is named after whichever tenant/install enrolled
// it first — every restricted client entry that already holds a project of
// the member's own Personal Tenant (memberNamespace = <prefix>-<member>),
// decided by project metadata (tenantProjects), never by the name alone.
// Dead entries (no projects) are never returned.
func memberDeviceCertificates(server TrustServer, plan usertrust.UserPlan, memberNamespace string) ([]api.Certificate, error) {
	certificates, err := server.GetCertificates()
	if err != nil {
		return nil, fmt.Errorf("list Incus certificates: %w", err)
	}
	var named, others []api.Certificate
	for _, cert := range certificates {
		if cert.Type != api.CertificateTypeClient || !cert.Restricted || len(cert.Projects) == 0 {
			continue
		}
		if cert.Name == plan.CertificateName {
			named = append(named, cert)
			continue
		}
		// A Kitchen's certificate is never a person's device.
		if isKitchenCertificate(cert) {
			continue
		}
		others = append(others, cert)
	}
	if len(named) > 0 {
		return named, nil
	}
	var holders []api.Certificate
	if len(others) > 0 {
		owned, err := tenantProjects(server, memberNamespace)
		if err != nil {
			return nil, err
		}
		for _, cert := range others {
			if holdsAny(cert.Projects, owned) {
				holders = append(holders, cert)
			}
		}
	}
	if len(holders) > 0 {
		return holders, nil
	}
	return nil, fmt.Errorf("%w for %s: none named %q and none holding a project of %s (the member must `sc login` on this install first)", errNoMemberCertificate, plan.User, plan.CertificateName, memberNamespace)
}

// GrantTenantMember extends a Tenant Member's device certificates (see
// memberDeviceCertificates) with plan.Projects.
func (m TrustManager) GrantTenantMember(ctx context.Context, plan usertrust.UserPlan, memberNamespace string) error {
	server, err := m.server()
	if err != nil {
		return err
	}
	certs, err := memberDeviceCertificates(server, plan, memberNamespace)
	if err != nil {
		return err
	}
	for _, cert := range certs {
		if err := extendCertificateProjects(server, cert, usertrust.UserPlan{Projects: plan.Projects, Description: cert.Description}); err != nil {
			return err
		}
	}
	return nil
}

// RevokeTenantMember removes plan.Projects from a Tenant Member's device
// certificates (see memberDeviceCertificates). A member with no live entry
// has nothing to revoke.
func (m TrustManager) RevokeTenantMember(ctx context.Context, plan usertrust.UserPlan, memberNamespace string) error {
	server, err := m.server()
	if err != nil {
		return err
	}
	certs, err := memberDeviceCertificates(server, plan, memberNamespace)
	if errors.Is(err, errNoMemberCertificate) {
		return nil
	}
	if err != nil {
		return err
	}
	for _, cert := range certs {
		if err := server.UpdateCertificate(cert.Fingerprint, api.CertificatePut{
			Name: cert.Name, Type: api.CertificateTypeClient, Restricted: true,
			Projects: removeProjects(cert.Projects, plan.Projects), Certificate: cert.Certificate, Description: cert.Description,
		}, ""); err != nil {
			return fmt.Errorf("update certificate %s: %w", cert.Fingerprint[:min(12, len(cert.Fingerprint))], err)
		}
	}
	return nil
}

// tenantProjects returns the Incus projects of the tenant whose infra project
// is infraProject, decided by project metadata. Names alone cannot decide it:
// tenant and project names may both contain dashes, so the Shared Tenant
// `alice-team`'s project `<prefix>-alice-team-default` also starts with
// `<prefix>-alice-` (#279). The infra project must be a managed kind=infra
// project whose name is its own install prefix and tenant; the app projects
// are the kind=project projects naming that tenant under `<infraProject>-`.
// A missing infra project yields no projects; a failed read is an error.
func tenantProjects(server TrustServer, infraProject string) (map[string]bool, error) {
	infraProject = strings.TrimSpace(infraProject)
	if infraProject == "" {
		return nil, nil
	}
	projects, err := server.GetProjects()
	if err != nil {
		return nil, fmt.Errorf("list Incus projects: %w", err)
	}
	tenantName := ""
	for _, project := range projects {
		if project.Name != infraProject || !meta.IsManaged(project.Config) || project.Config[meta.KeyKind] != meta.KindInfra {
			continue
		}
		owner := strings.TrimSpace(project.Config[meta.KeyTenant])
		prefix := firstNonEmpty(strings.TrimSpace(project.Config[meta.KeyV2Prefix]), strings.TrimSuffix(project.Name, "-"+owner))
		if owner != "" && prefix+"-"+owner == project.Name {
			tenantName = owner
		}
	}
	if tenantName == "" {
		return nil, nil
	}
	owned := map[string]bool{infraProject: true}
	for _, project := range projects {
		if !strings.HasPrefix(project.Name, infraProject+"-") || !meta.IsManaged(project.Config) {
			continue
		}
		if project.Config[meta.KeyKind] == meta.KindV2Project && strings.TrimSpace(project.Config[meta.KeyTenant]) == tenantName {
			owned[project.Name] = true
		}
	}
	return owned, nil
}

// holdsAny reports whether projects contains any project of owned.
func holdsAny(projects []string, owned map[string]bool) bool {
	for _, project := range projects {
		if owned[project] {
			return true
		}
	}
	return false
}
