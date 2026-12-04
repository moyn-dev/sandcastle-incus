package authapp

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

func kitchenAddressHandler(t *testing.T, tenants ...authTestTenant) (http.Handler, map[string]string) {
	t.Helper()
	db := authDBForTest(t)
	tokens := map[string]string{}
	for _, user := range []string{"thieso2", "mallory"} {
		if err := UpsertUser(context.Background(), db, User{UserKey: user, GitHubUsername: user, Allowlisted: true}); err != nil {
			t.Fatal(err)
		}
		token, err := CreateCLIToken(context.Background(), db, user, timeNow())
		if err != nil {
			t.Fatal(err)
		}
		tokens[user] = token
	}
	handler := NewHandler(db, HandlerOptions{
		AuthHostname: "sc2.thieso2.dev",
		Admin:        testAuthAdminConfig(),
		Tenants:      tenant.MemoryStore{Projects: v2TenantProjectsForAuthTest(tenants...)},
		TenantAccess: &fakeTenantAccessManager{},
	})
	return handler, tokens
}

func tenantAccessFor(t *testing.T, handler http.Handler, token string) (TenantAccessListResult, string) {
	t.Helper()
	req := httptest.NewRequest(http.MethodGet, "/api/tenants", nil)
	req.Header.Set("Authorization", "Bearer "+token)
	res := httptest.NewRecorder()
	handler.ServeHTTP(res, req)
	if res.Code != http.StatusOK {
		t.Fatalf("tenants = %d %q", res.Code, res.Body.String())
	}
	var payload TenantAccessListResult
	if err := json.Unmarshal(res.Body.Bytes(), &payload); err != nil {
		t.Fatal(err)
	}
	return payload, res.Body.String()
}

func TestTenantsAPIReportsTheKitchenToMembersAndNonMembers(t *testing.T) {
	handler, tokens := kitchenAddressHandler(t,
		authTestTenant{Tenant: "thieso2"},
		authTestTenant{Tenant: "mallory"},
		authTestTenant{Tenant: "moyn-dev", Members: []string{"thieso2"},
			Kitchen: `{"project":"services","machine":"kitchen","hostname":"kitchen.moyn.dev","launchPath":"/sc2/moyn-dev/boxes"}`},
	)
	member, _ := tenantAccessFor(t, handler, tokens["thieso2"])
	if member.Kitchen == nil || *member.Kitchen != (KitchenAddress{URL: "https://kitchen.moyn.dev", Member: true}) {
		t.Fatalf("member's kitchen = %#v", member.Kitchen)
	}
	outsider, body := tenantAccessFor(t, handler, tokens["mallory"])
	if outsider.Kitchen == nil || *outsider.Kitchen != (KitchenAddress{URL: "https://kitchen.moyn.dev", Member: false}) {
		t.Fatalf("non-member's kitchen = %#v", outsider.Kitchen)
	}
	if strings.Contains(body, "moyn-dev") {
		t.Fatalf("a non-member learns the Shared Tenant's name: %s", body)
	}
}

func TestTenantsAPIReportsNoKitchenWithoutAPublishedOne(t *testing.T) {
	for name, record := range map[string]string{
		"no kitchen":  "",
		"unpublished": `{"project":"services","machine":"kitchen"}`,
		"unreadable":  `{`,
	} {
		t.Run(name, func(t *testing.T) {
			handler, tokens := kitchenAddressHandler(t,
				authTestTenant{Tenant: "thieso2"},
				authTestTenant{Tenant: "moyn-dev", Members: []string{"thieso2"}, Kitchen: record},
			)
			payload, body := tenantAccessFor(t, handler, tokens["thieso2"])
			if payload.Kitchen != nil || strings.Contains(body, `"kitchen"`) {
				t.Fatalf("kitchen = %#v in %s", payload.Kitchen, body)
			}
			if len(payload.Tenants) != 2 {
				t.Fatalf("tenants = %#v", payload.Tenants)
			}
		})
	}
}
