package cli

import (
	"fmt"
	"net/http"
	"net/url"
	"strings"

	"github.com/spf13/cobra"
)

// newKitchenImageCommand builds `sc kitchen image`: the Dockerfile images the
// Kitchen builds for repositories whose default branch has [image] (#472).
func newKitchenImageCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "image",
		Short: "Dockerfile images the Kitchen builds for repositories",
	}
	command.AddCommand(newKitchenImageRebuildCommand(config, opts))
	return command
}

func newKitchenImageRebuildCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	return &cobra.Command{
		Use:   "rebuild <owner/repo>",
		Short: "Build a repository's Dockerfile image again, for a Kitchen admin",
		Long: "Build the Dockerfile image of the repository's default branch again, for the build key it has now, " +
			"in fresh builder and verifier Boxes. Use it when what the Dockerfile fetches changed while the " +
			"Dockerfile did not, such as a package mirror. The cache alias moves to the new image only after it is " +
			"verified, and the image before keeps the alias kitchen-dockerfile-previous-<key>; a failed rebuild " +
			"leaves the alias where it was. New Boxes boot the new image; Boxes that exist keep their disk. The " +
			"command starts the rebuild and returns; `sc kitchen job show <job>` shows its log. Only a Kitchen admin may.",
		Args: cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			repository := args[0]
			match := repositoryPathPattern.FindStringSubmatch(repository)
			if match == nil || strings.HasSuffix(repository, "/") {
				return fmt.Errorf("%q is no repository; write it as owner/repo", repository)
			}
			kitchen, err := kitchenFor(cmd.Context(), config)
			if err != nil {
				return err
			}
			var answer struct {
				Job        int64  `json:"job"`
				Kind       string `json:"kind"`
				Repository string `json:"repository"`
			}
			path := "/api/cli/repositories/" + url.PathEscape(match[1]) + "/" + url.PathEscape(match[2]) + "/image/rebuilds"
			if _, err := kitchen.call(cmd.Context(), http.MethodPost, path, map[string]string{}, &answer); err != nil {
				return err
			}
			text := fmt.Sprintf("Rebuilding the Dockerfile image of %s: job %d. `sc kitchen job show %d` shows its log.",
				answer.Repository, answer.Job, answer.Job)
			return writeKitchenAnswer(config, opts, text, answer)
		},
	}
}
