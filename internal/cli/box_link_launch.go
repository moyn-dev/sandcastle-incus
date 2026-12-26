package cli

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"os"
	"os/exec"
	"strings"
)

// kitchenLinkPreview is the Kitchen's preview of an X post or an article
// (POST /api/cli/links, #613): checked fields only. About holds the title and
// summary a model wrote from a stranger's text, inside the Kitchen's frame of
// untrusted material.
type kitchenLinkPreview struct {
	Draft        int64    `json:"draft"`
	URL          string   `json:"url"`
	Source       string   `json:"source"`
	SummaryState string   `json:"summary_state"`
	SummaryNote  *string  `json:"summary_note"`
	About        *string  `json:"about"`
	Repositories []string `json:"repositories"`
	Prompt       string   `json:"prompt"`
	Page         string   `json:"page"`
}

// isWebLink is whether a target may be a link to preview: a URL, or a host
// and path such as x.com/ada/status/1, since a GitHub owner holds no dot. A
// github.com link is a Launch Target; for another GitHub host the Kitchen
// decides, and its preview says so.
func isWebLink(target string) bool {
	lower := strings.ToLower(strings.TrimSpace(target))
	rest, schemed := strings.CutPrefix(lower, "https://")
	if !schemed {
		rest, schemed = strings.CutPrefix(lower, "http://")
	}
	host, _, _ := strings.Cut(rest, "/")
	host = strings.TrimSuffix(strings.TrimPrefix(host, "www."), ".")
	if host == "github.com" {
		return false
	}
	// git@github.com:o/r is a clone address; a URL with a port or a user name
	// reaches the Kitchen, which says why it takes none.
	if !schemed && strings.ContainsAny(host, "@:") {
		return false
	}
	return schemed || (strings.Contains(host, ".") && strings.Contains(rest, "/"))
}

// withScheme is a link with https:// in front when it has no scheme.
func withScheme(target string) string {
	lower := strings.ToLower(strings.TrimSpace(target))
	if strings.HasPrefix(lower, "https://") || strings.HasPrefix(lower, "http://") {
		return strings.TrimSpace(target)
	}
	return "https://" + strings.TrimSpace(target)
}

// previewLink asks the Kitchen for its preview of a link. ok is false when the
// target is a Launch Target, or the Kitchen has no previews: sc launches it as
// before.
func previewLink(ctx context.Context, kitchen kitchenClient, target string) (preview kitchenLinkPreview, ok bool, err error) {
	_, err = kitchen.call(ctx, http.MethodPost, "/api/cli/links", map[string]any{"url": withScheme(target)}, &preview)
	var refusal *kitchenError
	if errors.As(err, &refusal) && (refusal.field == "launch_target" || refusal.status == http.StatusNotFound) {
		return kitchenLinkPreview{}, false, nil
	}
	return preview, err == nil, err
}

// linkPreviewText is the preview as sc shows it before the prompt.
func linkPreviewText(preview kitchenLinkPreview) string {
	var text strings.Builder
	fmt.Fprintf(&text, "Link: %s (%s)\n", preview.URL, preview.Source)
	if preview.About != nil {
		fmt.Fprintf(&text, "\n%s\n", strings.TrimRight(*preview.About, "\n"))
	} else if preview.SummaryNote != nil {
		fmt.Fprintf(&text, "No summary: %s\n", *preview.SummaryNote)
	} else if preview.SummaryState == "pending" {
		text.WriteString("The summary is not written yet.\n")
	}
	if len(preview.Repositories) > 0 {
		fmt.Fprintf(&text, "Repositories: %s\n", strings.Join(preview.Repositories, ", "))
	}
	fmt.Fprintf(&text, "Preview in the browser: %s\n", preview.Page)
	return terminalSafe(text.String())
}

// editPrompt opens the prompt in the person's editor and returns what they
// saved. An empty prompt launches nothing.
func editPrompt(config commandConfig, prompt string) (string, error) {
	file, err := os.CreateTemp("", "sc-link-prompt-*.md")
	if err != nil {
		return "", err
	}
	defer os.Remove(file.Name())
	if _, err := file.WriteString(prompt); err != nil {
		file.Close()
		return "", err
	}
	if err := file.Close(); err != nil {
		return "", err
	}
	editor := firstNonEmptyString(os.Getenv("VISUAL"), os.Getenv("EDITOR"), "vi")
	command := exec.Command("sh", "-c", editor+` "$1"`, "sh", file.Name())
	command.Stdin, command.Stdout, command.Stderr = config.stdin, config.stderr, config.stderr
	if err := command.Run(); err != nil {
		return "", fmt.Errorf("the editor %s failed: %w", editor, err)
	}
	edited, err := os.ReadFile(file.Name())
	if err != nil {
		return "", err
	}
	if strings.TrimSpace(string(edited)) == "" {
		return "", errors.New("the prompt is empty, so nothing was launched")
	}
	return string(edited), nil
}

// linkPrompt is the prompt a link's Box starts with: --message, else the
// Kitchen's prompt as the person edited it, else with --yes the Kitchen's.
func linkPrompt(config commandConfig, preview kitchenLinkPreview, message string, yes bool) (string, error) {
	if message != "" {
		return message, nil
	}
	if yes {
		return preview.Prompt, nil
	}
	if !isTerminalInput(config) {
		return "", errors.New("refusing to launch a link without a terminal for its prompt: give --yes for the Kitchen's prompt, or --message")
	}
	return editPrompt(config, preview.Prompt)
}
