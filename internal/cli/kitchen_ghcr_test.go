package cli

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func githubUserAnswering(t *testing.T, scopes *string, status int) {
	t.Helper()
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "token ghp_pull" {
			w.WriteHeader(http.StatusUnauthorized)
			return
		}
		if scopes != nil {
			w.Header().Set("X-OAuth-Scopes", *scopes)
		}
		w.WriteHeader(status)
		_, _ = w.Write([]byte(`{"login":"moyn-pull"}`))
	}))
	t.Cleanup(server.Close)
	old := ghcrPullCheckURL
	ghcrPullCheckURL = server.URL
	t.Cleanup(func() { ghcrPullCheckURL = old })
}

func TestCheckGHCRPullTokenTakesOnlyReadPackages(t *testing.T) {
	only := "read:packages"
	githubUserAnswering(t, &only, http.StatusOK)
	login, err := checkGHCRPullToken(context.Background(), "ghp_pull")
	if err != nil || login != "moyn-pull" {
		t.Fatalf("login %q, err %v", login, err)
	}
}

func TestCheckGHCRPullTokenRefusesWhatEveryBoxMustNotGet(t *testing.T) {
	for name, scopes := range map[string]*string{
		"more scopes":        ptr("read:packages, repo"),
		"write packages":     ptr("write:packages"),
		"no scope":           ptr(""),
		"a fine-grained one": nil,
	} {
		t.Run(name, func(t *testing.T) {
			githubUserAnswering(t, scopes, http.StatusOK)
			if login, err := checkGHCRPullToken(context.Background(), "ghp_pull"); err == nil {
				t.Fatalf("taken, as %q", login)
			}
		})
	}
	t.Run("a token GitHub refuses", func(t *testing.T) {
		only := "read:packages"
		githubUserAnswering(t, &only, http.StatusOK)
		if _, err := checkGHCRPullToken(context.Background(), "ghp_other"); err == nil || !strings.Contains(err.Error(), "401") {
			t.Fatalf("err %v", err)
		}
	})
}

func ptr(s string) *string { return &s }
