package cli

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"slices"
	"strings"
	"time"
)

// ghcrPullCheckURL is where the deploy asks GitHub who a pull token belongs
// to and what it may do. Tests point it elsewhere.
var ghcrPullCheckURL = "https://api.github.com/user"

// checkGHCRPullToken answers the login of a classic GitHub token whose only
// scope is read:packages, and refuses any other token. Every Box gets this
// token, so one that may write, or read code, must not go out.
func checkGHCRPullToken(ctx context.Context, token string) (string, error) {
	ctx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, ghcrPullCheckURL, nil)
	if err != nil {
		return "", err
	}
	req.Header.Set("Authorization", "token "+token)
	req.Header.Set("Accept", "application/vnd.github+json")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		return "", fmt.Errorf("check the ghcr.io pull token with GitHub: %w", err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return "", fmt.Errorf("check the ghcr.io pull token with GitHub: it answered %s", resp.Status)
	}
	header, classic := resp.Header["X-Oauth-Scopes"]
	if !classic {
		return "", fmt.Errorf("the ghcr.io pull token is not a classic token: GHCR takes a classic token with the scope read:packages")
	}
	var scopes []string
	for _, scope := range strings.Split(strings.Join(header, ","), ",") {
		if scope = strings.TrimSpace(scope); scope != "" {
			scopes = append(scopes, scope)
		}
	}
	if !slices.Equal(scopes, []string{"read:packages"}) {
		return "", fmt.Errorf("the ghcr.io pull token must have the scope read:packages and no other, it has %q: every Box gets it", strings.Join(scopes, ", "))
	}
	var user struct {
		Login string `json:"login"`
	}
	if err := json.NewDecoder(resp.Body).Decode(&user); err != nil || user.Login == "" {
		return "", fmt.Errorf("check the ghcr.io pull token with GitHub: no login in its answer")
	}
	return user.Login, nil
}
