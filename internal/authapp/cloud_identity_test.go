package authapp

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestCloudIdentityConfigsAreUserAndTenantOwnedCRUD(t *testing.T) {
	db := authDBForTest(t)
	config, err := UpsertCloudIdentityConfig(context.Background(), db, CloudIdentityConfig{
		UserKey:     "octocat",
		Tenant:      "prod",
		Name:        "prod",
		GCPAudience: "//iam.googleapis.com/projects/123/locations/global/workloadIdentityPools/pool/providers/provider",
	})
	if err != nil {
		t.Fatal(err)
	}
	if config.UserKey != "octocat" || config.Provider != "gcp" {
		t.Fatalf("config = %#v", config)
	}
	other, err := ListCloudIdentityConfigs(context.Background(), db, "hubot")
	if err != nil {
		t.Fatal(err)
	}
	if len(other) != 0 {
		t.Fatalf("other user configs = %#v", other)
	}
	if _, err := UpsertCloudIdentityConfig(context.Background(), db, CloudIdentityConfig{
		UserKey:     "octocat",
		Tenant:      "prod",
		Name:        "prod",
		GCPAudience: "updated",
	}); err != nil {
		t.Fatal(err)
	}
	if _, err := UpsertCloudIdentityConfig(context.Background(), db, CloudIdentityConfig{
		UserKey:     "octocat",
		Tenant:      "stage",
		Name:        "prod",
		GCPAudience: "stage-audience",
	}); err != nil {
		t.Fatal(err)
	}
	configs, err := ListCloudIdentityConfigs(context.Background(), db, "octocat")
	if err != nil {
		t.Fatal(err)
	}
	if len(configs) != 2 || configs[0].GCPAudience != "updated" || configs[1].GCPAudience != "stage-audience" {
		t.Fatalf("configs = %#v", configs)
	}
	if err := DeleteCloudIdentityConfig(context.Background(), db, "octocat", "prod", "prod"); err != nil {
		t.Fatal(err)
	}
	configs, err = ListCloudIdentityConfigs(context.Background(), db, "octocat")
	if err != nil {
		t.Fatal(err)
	}
	if len(configs) != 1 || configs[0].Tenant != "stage" {
		t.Fatalf("deleted configs = %#v", configs)
	}
}

func TestMachineWorkloadIdentitySelectsUserOwnedCloudConfig(t *testing.T) {
	db := authDBForTest(t)
	if _, err := UpsertCloudIdentityConfig(context.Background(), db, CloudIdentityConfig{
		UserKey:                           "octocat",
		Tenant:                            "acme",
		Name:                              "prod",
		GCPAudience:                       "aud",
		GCPSubjectTokenType:               "jwt",
		GCPServiceAccountImpersonationURL: "impersonate",
	}); err != nil {
		t.Fatal(err)
	}
	request, err := MachineWorkloadIdentityForCloudConfig(context.Background(), db, "octocat", "acme", "prod", "https://auth.example.com/internal/workload/token", "secret")
	if err != nil {
		t.Fatal(err)
	}
	if request.TokenEndpoint == "" || request.RuntimeSecret != "secret" || request.GCP.Audience != "aud" || request.GCP.ServiceAccountImpersonationURL != "impersonate" {
		t.Fatalf("request = %#v", request)
	}
	if _, err := MachineWorkloadIdentityForCloudConfig(context.Background(), db, "hubot", "acme", "prod", "endpoint", "secret"); err == nil {
		t.Fatal("expected owner isolation error")
	}
	if _, err := MachineWorkloadIdentityForCloudConfig(context.Background(), db, "octocat", "other", "prod", "endpoint", "secret"); err == nil {
		t.Fatal("expected tenant isolation error")
	}
}

func TestCloudIdentityConfigUIUsesSessionOwner(t *testing.T) {
	db := authDBForTest(t)
	if _, err := AllowlistGitHubUser(context.Background(), db, GitHubProfile{Login: "octocat", ID: "1"}); err != nil {
		t.Fatal(err)
	}
	sessionID, err := CreateSession(context.Background(), db, "octocat", timeNow())
	if err != nil {
		t.Fatal(err)
	}
	handler := NewHandler(db, HandlerOptions{})
	request := httptest.NewRequest(http.MethodPost, "/cloud-identities", strings.NewReader("tenant=acme&name=prod&gcp_audience=aud"))
	request.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	request.AddCookie(&http.Cookie{Name: sessionCookie.plainName, Value: sessionID})
	response := httptest.NewRecorder()
	handler.ServeHTTP(response, request)
	if response.Code != http.StatusSeeOther {
		t.Fatalf("save = %d %q", response.Code, response.Body.String())
	}
	configs, err := ListCloudIdentityConfigs(context.Background(), db, "octocat")
	if err != nil {
		t.Fatal(err)
	}
	if len(configs) != 1 || configs[0].Tenant != "acme" || configs[0].Name != "prod" {
		t.Fatalf("configs = %#v", configs)
	}
}

func TestCloudIdentityConfigAPIAcceptsCLIToken(t *testing.T) {
	db := authDBForTest(t)
	if err := UpsertUser(context.Background(), db, User{UserKey: "octocat", GitHubUsername: "octocat", Allowlisted: true}); err != nil {
		t.Fatal(err)
	}
	token, err := CreateCLIToken(context.Background(), db, "octocat", timeNow())
	if err != nil {
		t.Fatal(err)
	}
	handler := NewHandler(db, HandlerOptions{})
	body := `{"tenant":"acme","name":"gcp","provider":"gcp","gcp_audience":"//iam.googleapis.com/projects/123/locations/global/workloadIdentityPools/pool/providers/provider","gcp_service_account_impersonation_url":"https://iamcredentials.googleapis.com/v1/projects/-/serviceAccounts/sa@example.iam.gserviceaccount.com:generateAccessToken"}`
	request := httptest.NewRequest(http.MethodPost, "/api/cloud-identities", strings.NewReader(body))
	request.Header.Set("Authorization", "Bearer "+token)
	response := httptest.NewRecorder()
	handler.ServeHTTP(response, request)
	if response.Code != http.StatusOK {
		t.Fatalf("save = %d %q", response.Code, response.Body.String())
	}
	var payload CloudIdentityUpsertRequest
	if err := json.Unmarshal(response.Body.Bytes(), &payload); err != nil {
		t.Fatal(err)
	}
	if payload.Tenant != "acme" || payload.Name != "gcp" || payload.GCPAudience == "" || payload.GCPServiceAccountImpersonationURL == "" {
		t.Fatalf("payload = %#v", payload)
	}
	configs, err := ListCloudIdentityConfigs(context.Background(), db, "octocat")
	if err != nil {
		t.Fatal(err)
	}
	if len(configs) != 1 || configs[0].Tenant != "acme" || configs[0].Name != "gcp" {
		t.Fatalf("configs = %#v", configs)
	}

	get := httptest.NewRequest(http.MethodGet, "/api/cloud-identities?tenant=acme&name=gcp", nil)
	get.Header.Set("Authorization", "Bearer "+token)
	getResponse := httptest.NewRecorder()
	handler.ServeHTTP(getResponse, get)
	if getResponse.Code != http.StatusOK {
		t.Fatalf("get = %d %q", getResponse.Code, getResponse.Body.String())
	}
	if !strings.Contains(getResponse.Body.String(), `"tenant":"acme"`) {
		t.Fatalf("get body = %q", getResponse.Body.String())
	}
}
