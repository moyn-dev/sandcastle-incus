package cli

import (
	"encoding/json"
	"fmt"
	"io"
	"os"
	"runtime"
	"strings"

	"github.com/spf13/cobra"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/recipe"
	"github.com/moyn-dev/sandcastle-incus/internal/kitchenbase"
)

// sc image build: the inputs of a Machine image built from a repository Dockerfile (#472). filter and plan run
// locally: they build nothing, start no Machine and download no layer.
func newImageBuildCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	command := &cobra.Command{
		Use:   "build",
		Short: "Resolve the exact inputs of a Machine image built from a Dockerfile",
	}
	command.AddCommand(newImageBuildFilterCommand(config, opts))
	command.AddCommand(newImageBuildPlanCommand(config, opts))
	command.AddCommand(newImageBuildPackageCommand(config, opts))
	command.AddCommand(newImageBuildRemoteCommand(config))
	command.AddCommand(newImageBuildServiceCommand(config, opts))
	return command
}

const maxBuildInputBytes = recipe.MaxContextBytes + recipe.MaxRecipeBytes + 1<<20

func readJSONInput(path string, stdin io.Reader, limit int64, v any) error {
	var r io.Reader = stdin
	if path != "-" {
		f, err := os.Open(path)
		if err != nil {
			return err
		}
		defer f.Close()
		r = f
	}
	body, err := io.ReadAll(io.LimitReader(r, limit+1))
	if err != nil {
		return err
	}
	if int64(len(body)) > limit {
		return fmt.Errorf("the input is more than %d bytes", limit)
	}
	dec := json.NewDecoder(strings.NewReader(string(body)))
	dec.DisallowUnknownFields()
	return dec.Decode(v)
}

func newImageBuildFilterCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var input string
	command := &cobra.Command{
		Use:   "filter",
		Short: "Apply Docker ignore rules to the names of a build's selected files",
		Long: `Read {"recipe": NAME, "paths": [NAMES], "ignore_rules": TEXT} as JSON from
--input (default stdin) and split the names by the rules, with Moby's own
matcher: the names to send, the names left out, and whether COPY sees the
Dockerfile itself. Rules only narrow the selection; a negation never adds a name.
Kitchen runs this before it reads any file body.`,
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			var in recipe.FilterInput
			if err := readJSONInput(input, cmd.InOrStdin(), 4<<20, &in); err != nil {
				return fmt.Errorf("filter input: %w", err)
			}
			res, err := recipe.Filter(in)
			if err != nil {
				return err
			}
			text := fmt.Sprintf("kept: %s\nignored: %s\nrecipe visible to COPY: %t",
				strings.Join(res.Kept, " "), strings.Join(res.Ignored, " "), res.RecipeVisibleToCopy)
			return writeOutput(config.stdout, opts.output, text, res)
		},
	}
	command.Flags().StringVar(&input, "input", "-", "file holding the JSON input (- for stdin)")
	return command
}

func newImageBuildPlanCommand(config commandConfig, opts *rootOptions) *cobra.Command {
	var specPath, repo, dockerfile, platform, approvalsPath, allowedSigners, contextTar, policyPath string
	var files []string
	var mirror kitchenbase.RegistryConfig
	command := &cobra.Command{
		Use:   "plan",
		Short: "Pin a Dockerfile build's sources and context and compute its build key",
		Long: `Plan one Machine image build without building it. The input is a build spec
as JSON (--spec FILE, - for stdin), as Kitchen submits it, or a checkout on disk
(--repo DIR --dockerfile PATH [--file NAME]...), read the way Kitchen reads the
default branch: only the Dockerfile and the named files, narrowed by the
Dockerfile's ignore file, never a directory walk or a symlink.

The recipe is parsed with BuildKit's pinned Dockerfile frontend. Every image of
FROM, COPY --from and RUN --mount from= is resolved once to the manifest digest
of the target platform: sandcastle/kitchen-base only at --registry, the
install's registry (sc-adm registry status --output json gives its address),
as the build's docker.io mirror; other docker.io images at the mirror first,
then Docker Hub; other registries directly. The final stage must derive from a
Kitchen base digest the signed approval list approves. The output is the plan:
the Dockerfile's SHA-256 (the recipe revision), the context manifest, the
pinned sources, the base, the platform, the packaging contract and the build
key. Commit, branch, tool bundle and checkout are not in the key.

Only manifests and image configurations are read: no layer is downloaded, no
Machine started, nothing exported. --context-tar writes the context exactly
as a build would get it; --source-policy writes the BuildKit source policy
that holds a solve to the plan's digests.`,
		Args: cobra.NoArgs,
		RunE: func(cmd *cobra.Command, args []string) error {
			var spec recipe.Spec
			switch {
			case specPath != "" && repo != "":
				return fmt.Errorf("give --spec or --repo, not both")
			case specPath != "":
				if err := readJSONInput(specPath, cmd.InOrStdin(), maxBuildInputBytes, &spec); err != nil {
					return fmt.Errorf("build spec: %w", err)
				}
				if platform != "" {
					spec.Platform = platform
				}
			case repo != "":
				if dockerfile == "" {
					return fmt.Errorf("--repo needs --dockerfile")
				}
				var err error
				if spec, _, err = recipe.LocalSpec(repo, dockerfile, files, platformOrHost(platform)); err != nil {
					return err
				}
			default:
				return fmt.Errorf("give --spec FILE or --repo DIR --dockerfile PATH")
			}
			if spec.Platform == "" {
				spec.Platform = platformOrHost("")
			}
			if err := kitchenbase.VerifySignature(approvalsPath, allowedSigners); err != nil {
				return err
			}
			approvals, err := kitchenbase.ReadApprovals(approvalsPath)
			if err != nil {
				return err
			}
			env := recipe.Env{Approvals: approvals, Resolver: recipe.RegistryResolver{}}
			if mirror.Address != "" {
				env.Resolver = recipe.RegistryResolver{Mirrors: map[string]kitchenbase.RegistryConfig{"docker.io": mirror}}
			}
			plan, err := recipe.MakePlan(cmd.Context(), spec, env)
			if err != nil {
				return err
			}
			if contextTar != "" {
				if err := writeFileWith(contextTar, func(w io.Writer) error { return recipe.WriteContext(w, spec.Files) }); err != nil {
					return err
				}
			}
			if policyPath != "" {
				if err := writeFileWith(policyPath, func(w io.Writer) error {
					enc := json.NewEncoder(w)
					enc.SetIndent("", "  ")
					return enc.Encode(plan.SourcePolicy())
				}); err != nil {
					return err
				}
			}
			return writeOutput(config.stdout, opts.output, formatBuildPlan(plan), plan)
		},
	}
	f := command.Flags()
	f.StringVar(&specPath, "spec", "", "build spec JSON, as Kitchen submits it (- for stdin)")
	f.StringVar(&repo, "repo", "", "a checkout to read the recipe and files from")
	f.StringVar(&dockerfile, "dockerfile", "", "with --repo: the Dockerfile's path from the repository root ([image] dockerfile)")
	f.StringArrayVar(&files, "file", nil, "with --repo: a build file from the Dockerfile's directory ([image] files); repeat")
	f.StringVar(&platform, "platform", "", "target platform, linux/amd64 or linux/arm64 (default: this host's)")
	f.StringVar(&approvalsPath, "approvals", "", "the signed Kitchen base approval list (its signature beside it as .sig)")
	f.StringVar(&allowedSigners, "allowed-signers", "", "ssh-keygen allowed signers file of the release key")
	f.StringVar(&mirror.Address, "registry", "", "the install's registry, host or host:port: the build's docker.io mirror")
	f.StringVar(&mirror.CAFile, "ca-file", "", "PEM CA that signs the registry's certificate (default: the system's)")
	f.BoolVar(&mirror.PlainHTTP, "plain-http", false, "plain HTTP, for a registry on the loopback interface only")
	f.StringVar(&contextTar, "context-tar", "", "write the effective build context to this tar file")
	f.StringVar(&policyPath, "source-policy", "", "write the BuildKit source policy to this JSON file")
	for _, name := range []string{"approvals", "allowed-signers"} {
		_ = command.MarkFlagRequired(name)
	}
	return command
}

func platformOrHost(p string) string {
	if p != "" {
		return p
	}
	return "linux/" + runtime.GOARCH
}

func writeFileWith(path string, write func(io.Writer) error) error {
	f, err := os.Create(path)
	if err != nil {
		return err
	}
	if err := write(f); err != nil {
		f.Close()
		return err
	}
	return f.Close()
}

func formatBuildPlan(p recipe.Plan) string {
	var b strings.Builder
	fmt.Fprintf(&b, "Recipe:   %s (sha256 %s)\n", p.RecipePath, p.RecipeSHA256)
	fmt.Fprintf(&b, "Base:     %s@%s (version %s, approval list %d)\n", p.Base.Ref, p.Base.Digest, p.Base.Version, p.Base.ApprovalsSerial)
	fmt.Fprintf(&b, "Platform: %s, contract %d, %s\n", p.Platform, p.ContractVersion, p.Frontend)
	fmt.Fprintf(&b, "Context:  %d files, %s\n", len(p.Context), p.ContextDigest)
	for _, c := range p.Context {
		fmt.Fprintf(&b, "  %s %s %d %s\n", c.Mode, c.Path, c.Size, c.SHA256)
	}
	fmt.Fprintln(&b, "Sources:")
	for _, s := range p.Sources {
		fmt.Fprintf(&b, "  %s -> %s (%s, at %s)\n", s.Ref, s.Digest, strings.Join(s.Uses, ","), s.ResolvedAt)
	}
	fmt.Fprintf(&b, "Key:      %s", p.Key)
	return b.String()
}
