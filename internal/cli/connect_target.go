package cli

import (
	"context"
	"fmt"
	"net/url"
	"os/exec"
	"regexp"
	"strconv"
	"strings"
)

// A Launch Target is recognised only where the argument cannot be a machine
// reference: a machine name starts with a letter and holds no "/" or "#", and
// a Sandcastle Path starts with "/", "./", "../" or "~". So `sc connect
// <machine>` keeps its meaning, also on an install without a Kitchen.
func isLaunchTarget(arg string) bool {
	arg = strings.TrimSpace(arg)
	if arg == "" || isPathReference(arg) {
		return false
	}
	return isIssueNumber(arg) || strings.ContainsAny(arg, "/#")
}

func isIssueNumber(arg string) bool {
	_, err := strconv.ParseUint(arg, 10, 64)
	return err == nil && !strings.HasPrefix(arg, "+")
}

// gitOriginURL is the remote of the clone sc runs in. Tests replace it.
var gitOriginURL = func(ctx context.Context) (string, error) {
	out, err := exec.CommandContext(ctx, "git", "config", "--get", "remote.origin.url").Output()
	return strings.TrimSpace(string(out)), err
}

// connectTarget launches the Box for a Launch Target through the Kitchen when
// it is not there yet, and hands its Sandcastle Path to connect.
func connectTarget(ctx context.Context, config commandConfig, target string, connect func(path string) error) error {
	kitchen, err := locateKitchen(ctx, config)
	if err != nil {
		return err
	}
	if kitchen == nil {
		return fmt.Errorf("%q names a Launch Target (a GitHub URL, owner/repo, owner/repo#n or an issue number), "+
			"but this install has no Kitchen to launch a Box for it. A machine name starts with a letter and has no / or #", target)
	}
	base := strings.TrimRight(kitchen.URL, "/")
	if !kitchen.Member {
		return fmt.Errorf("the Kitchen at %s launches Boxes into a Shared Tenant you are not a member of, so sc cannot connect "+
			"you to a Box: connecting needs Tenant Access to that tenant. The Kitchen works in the browser: %s/go?url=%s. "+
			"To connect from a terminal, ask an operator for Tenant Access", base, base, url.QueryEscape(target))
	}
	if isIssueNumber(target) {
		if target, err = cloneTarget(ctx, target); err != nil {
			return err
		}
	}
	client := newKitchenClient(config, base)
	box, _, err := client.launch(ctx, target)
	if err != nil {
		return err
	}
	// The Box is reached by its Sandcastle Path; anything else would be read
	// as a Launch Target again and ask the Kitchen forever.
	if !strings.HasPrefix(box.Path, "/") {
		return fmt.Errorf("the Kitchen named %q as Box %s's Sandcastle Path, which is no absolute path; its KITCHEN_LAUNCH_PROJECT must start with /", box.Path, box.Machine)
	}
	return connect(box.Path)
}

// cloneTarget turns a bare number into owner/repo#n from the clone's origin.
func cloneTarget(ctx context.Context, number string) (string, error) {
	origin, err := gitOriginURL(ctx)
	if err != nil || origin == "" {
		return "", fmt.Errorf("%s names an issue or pull request of the clone you are in, and this directory is not a git clone with a remote named origin; name the repository too, as owner/repo#%s", number, number)
	}
	repository, ok := githubRepositoryOf(origin)
	if !ok {
		return "", fmt.Errorf("the clone's origin %q names no owner/repo; name the repository, as owner/repo#%s", origin, number)
	}
	return repository + "#" + number, nil
}

var repositoryPathPattern = regexp.MustCompile(`^([A-Za-z0-9-]+)/([A-Za-z0-9._-]+?)(?:\.git)?/?$`)

// githubRepositoryOf reads owner/repo from a git remote URL in any of the
// forms git accepts: https://host/o/r.git, ssh://git@host:22/o/r, git@host:o/r.
func githubRepositoryOf(remote string) (string, bool) {
	remote = strings.TrimSpace(remote)
	var path string
	if _, rest, ok := strings.Cut(remote, "://"); ok {
		_, path, ok = strings.Cut(rest, "/")
		if !ok {
			return "", false
		}
	} else if host, rest, ok := strings.Cut(remote, ":"); ok && !strings.Contains(host, "/") {
		path = rest
	} else {
		return "", false
	}
	match := repositoryPathPattern.FindStringSubmatch(path)
	if match == nil {
		return "", false
	}
	return match[1] + "/" + match[2], true
}
