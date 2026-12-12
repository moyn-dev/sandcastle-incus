package incusx

import (
	"strings"
	"testing"
)

func TestAuthAppDevices_RouteIngressBindsHostPorts(t *testing.T) {
	// Cloudflare login (no host ports for the auth hostname) BUT route ingress on
	// → the appliance must still bind host :80/:443 for route certs.
	devices := authAppDevices(BootstrapAuthAppRequest{
		Bridge:       "sc2-net",
		StoragePool:  "local",
		IngressMode:  IngressCloudflare,
		RouteIngress: IngressACME,
	})
	for _, name := range []string{"http", "https"} {
		if _, ok := devices[name]; !ok {
			t.Fatalf("route ingress should bind host device %q, devices=%v", name, devices)
		}
	}
}

func TestAuthAppDevices_ProxiedRouteIngressLeavesHostPorts(t *testing.T) {
	// acme-proxied: an upstream SNI proxy owns the host :80/:443 and forwards to
	// the appliance, so the appliance must not try to claim them (it would fail to
	// bind against the proxy that is already there).
	devices := authAppDevices(BootstrapAuthAppRequest{
		Bridge:       "sc2-net",
		StoragePool:  "local",
		IngressMode:  IngressCloudflare,
		RouteIngress: IngressACMEProxied,
	})
	for _, name := range []string{"http", "https"} {
		if _, ok := devices[name]; ok {
			t.Fatalf("acme-proxied route ingress must not bind host device %q, devices=%v", name, devices)
		}
	}
}

func TestAuthAppDevices_NoIngressNoHostPorts(t *testing.T) {
	devices := authAppDevices(BootstrapAuthAppRequest{
		Bridge:      "sc2-net",
		StoragePool: "local",
		IngressMode: IngressCloudflare,
	})
	if _, ok := devices["https"]; ok {
		t.Fatalf("cloudflare-only (no route ingress) must not bind host :443, devices=%v", devices)
	}
}

// --default-project-domains (ADR-0036) is stored on the appliance as
// 'true' or 'false' and always handed to `auth-app serve`, so the unit never
// passes an empty value the flag cannot parse.
func TestAuthAppEnvAndUnitCarryDefaultProjectDomains(t *testing.T) {
	if !strings.Contains(authAppEnv(BootstrapAuthAppRequest{DefaultProjectDomains: true}), "SANDCASTLE_AUTH_DEFAULT_PROJECT_DOMAINS='true'\n") {
		t.Fatal("auth-app env lacks the opt-in")
	}
	if !strings.Contains(authAppEnv(BootstrapAuthAppRequest{}), "SANDCASTLE_AUTH_DEFAULT_PROJECT_DOMAINS='false'\n") {
		t.Fatal("auth-app env must define SANDCASTLE_AUTH_DEFAULT_PROJECT_DOMAINS as false when off")
	}
	if !strings.Contains(authAppUnit(), " --default-project-domains=${SANDCASTLE_AUTH_DEFAULT_PROJECT_DOMAINS}") {
		t.Fatalf("auth-app unit does not pass --default-project-domains:\n%s", authAppUnit())
	}
}

// --acme-directory (ADR-0027) is stored on the appliance like --acme-email
// and handed to `auth-app serve` by the unit.
func TestAuthAppEnvAndUnitCarryACMEDirectory(t *testing.T) {
	out := authAppEnv(BootstrapAuthAppRequest{ACMEDirectory: " https://acme-staging-v02.api.letsencrypt.org/directory "})
	if !strings.Contains(out, "SANDCASTLE_AUTH_ACME_DIRECTORY='https://acme-staging-v02.api.letsencrypt.org/directory'") {
		t.Fatalf("auth-app env missing the ACME directory:\n%s", out)
	}
	if !strings.Contains(authAppEnv(BootstrapAuthAppRequest{}), "SANDCASTLE_AUTH_ACME_DIRECTORY=''") {
		t.Fatal("auth-app env must always define SANDCASTLE_AUTH_ACME_DIRECTORY (empty = production)")
	}
	if !strings.Contains(authAppUnit(), " --acme-directory ${SANDCASTLE_AUTH_ACME_DIRECTORY}") {
		t.Fatalf("auth-app unit does not pass --acme-directory:\n%s", authAppUnit())
	}
}

func TestAuthAppEnvConfiguresCloudflareDNS01WithoutEmbeddingItsToken(t *testing.T) {
	req := BootstrapAuthAppRequest{
		RouteDNSProvider:           RouteDNSProviderCloudflare,
		RouteDNSWildcards:          []string{"*.JOT.moyn.dev."},
		RouteDNSCloudflareAPIToken: "route-dns-secret",
	}
	out := authAppEnv(req)
	if !strings.Contains(out, "SANDCASTLE_ROUTE_DNS_PROVIDER='cloudflare'") {
		t.Fatalf("auth-app env missing route DNS provider:\n%s", out)
	}
	if strings.Contains(out, "route-dns-secret") {
		t.Fatalf("auth-app env must not contain the route DNS token")
	}
	if !strings.Contains(out, "SANDCASTLE_ROUTE_DNS_WILDCARDS='*.jot.moyn.dev'") {
		t.Fatalf("auth-app env missing normalized route DNS wildcard:\n%s", out)
	}
	secretEnv := authAppRouteDNSEnv(req)
	if secretEnv != "SANDCASTLE_ROUTE_DNS_CLOUDFLARE_API_TOKEN='route-dns-secret'\n" {
		t.Fatalf("route DNS env = %q", secretEnv)
	}
}

func TestValidateRouteDNSConfig(t *testing.T) {
	tests := []struct {
		name    string
		req     BootstrapAuthAppRequest
		wantErr bool
	}{
		{name: "disabled"},
		{name: "configured", req: BootstrapAuthAppRequest{RouteIngress: IngressACMEProxied, RouteDNSProvider: RouteDNSProviderCloudflare, RouteDNSWildcards: []string{"*.jot.moyn.dev"}, RouteDNSCloudflareAPIToken: "secret"}},
		{name: "missing route ingress", req: BootstrapAuthAppRequest{RouteDNSProvider: RouteDNSProviderCloudflare, RouteDNSWildcards: []string{"*.jot.moyn.dev"}, RouteDNSCloudflareAPIToken: "secret"}, wantErr: true},
		{name: "missing token", req: BootstrapAuthAppRequest{RouteIngress: IngressACMEProxied, RouteDNSProvider: RouteDNSProviderCloudflare, RouteDNSWildcards: []string{"*.jot.moyn.dev"}}, wantErr: true},
		{name: "missing wildcard", req: BootstrapAuthAppRequest{RouteIngress: IngressACMEProxied, RouteDNSProvider: RouteDNSProviderCloudflare, RouteDNSCloudflareAPIToken: "secret"}, wantErr: true},
		{name: "invalid wildcard", req: BootstrapAuthAppRequest{RouteIngress: IngressACMEProxied, RouteDNSProvider: RouteDNSProviderCloudflare, RouteDNSWildcards: []string{"foo.*.moyn.dev"}, RouteDNSCloudflareAPIToken: "secret"}, wantErr: true},
		{name: "unknown provider", req: BootstrapAuthAppRequest{RouteIngress: IngressACMEProxied, RouteDNSProvider: "other", RouteDNSWildcards: []string{"*.jot.moyn.dev"}, RouteDNSCloudflareAPIToken: "secret"}, wantErr: true},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			err := validateRouteDNSConfig(tt.req)
			if (err != nil) != tt.wantErr {
				t.Fatalf("error = %v, wantErr %v", err, tt.wantErr)
			}
		})
	}
}

// OIDC login is opt-in: the env always defines the variables (empty = off)
// and the unit passes each one as a single argument.
func TestAuthAppEnvAndUnitCarryOIDCLogin(t *testing.T) {
	out := authAppEnv(BootstrapAuthAppRequest{
		OIDCIssuer:          " https://ring.example.com ",
		OIDCClientID:        "sandcastle",
		OIDCClientSecret:    "s3cret",
		OIDCDisplayName:     "Ring",
		BootstrapOIDCAdmins: []string{"thies=thies@example.com", "enno=enno@example.com"},
	})
	for _, want := range []string{
		"SANDCASTLE_AUTH_OIDC_ISSUER='https://ring.example.com'",
		"SANDCASTLE_AUTH_OIDC_CLIENT_ID='sandcastle'",
		"SANDCASTLE_AUTH_OIDC_CLIENT_SECRET='s3cret'",
		"SANDCASTLE_AUTH_OIDC_DISPLAY_NAME='Ring'",
		"SANDCASTLE_AUTH_OIDC_BOOTSTRAP_ADMINS='thies=thies@example.com,enno=enno@example.com'",
	} {
		if !strings.Contains(out, want) {
			t.Fatalf("auth-app env missing %q:\n%s", want, out)
		}
	}
	if !strings.Contains(authAppEnv(BootstrapAuthAppRequest{}), "SANDCASTLE_AUTH_OIDC_ISSUER=''") {
		t.Fatal("auth-app env must always define SANDCASTLE_AUTH_OIDC_ISSUER (empty = OIDC login off)")
	}
	for _, want := range []string{
		" --oidc-issuer ${SANDCASTLE_AUTH_OIDC_ISSUER}",
		" --oidc-client-id ${SANDCASTLE_AUTH_OIDC_CLIENT_ID}",
		" --oidc-client-secret ${SANDCASTLE_AUTH_OIDC_CLIENT_SECRET}",
		" --oidc-display-name ${SANDCASTLE_AUTH_OIDC_DISPLAY_NAME}",
		" --bootstrap-oidc-admin ${SANDCASTLE_AUTH_OIDC_BOOTSTRAP_ADMINS}\n",
	} {
		if !strings.Contains(authAppUnit(), want) {
			t.Fatalf("auth-app unit missing %q:\n%s", want, authAppUnit())
		}
	}
}

// --default-project-routing (#376) is stored on the appliance and always
// handed to `auth-app serve`; empty selects the Auth App's default.
func TestAuthAppEnvAndUnitCarryDefaultProjectRouting(t *testing.T) {
	if !strings.Contains(authAppEnv(BootstrapAuthAppRequest{DefaultProjectRouting: "machine"}), "SANDCASTLE_AUTH_DEFAULT_PROJECT_ROUTING='machine'\n") {
		t.Fatal("auth-app env lacks the routing")
	}
	if !strings.Contains(authAppEnv(BootstrapAuthAppRequest{}), "SANDCASTLE_AUTH_DEFAULT_PROJECT_ROUTING=''\n") {
		t.Fatal("auth-app env must define SANDCASTLE_AUTH_DEFAULT_PROJECT_ROUTING empty when unset")
	}
	if !strings.Contains(authAppUnit(), " --default-project-routing=${SANDCASTLE_AUTH_DEFAULT_PROJECT_ROUTING}") {
		t.Fatalf("auth-app unit does not pass --default-project-routing:\n%s", authAppUnit())
	}
}
