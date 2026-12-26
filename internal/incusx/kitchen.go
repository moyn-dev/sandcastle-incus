package incusx

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"net"
	"net/http"
	"net/url"
	"regexp"
	"slices"
	"sort"
	"strconv"
	"strings"
	"unicode/utf8"

	"github.com/lxc/incus/v6/shared/api"
	localtls "github.com/lxc/incus/v6/shared/tls"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/naming"
	"github.com/moyn-dev/sandcastle-incus/internal/sidecarroute"
	"github.com/moyn-dev/sandcastle-incus/internal/usertrust"
)

// The Kitchen (kitchen/CONTEXT.md) runs as an ordinary Machine in a project of
// a Shared Tenant, not in the infra project: that is what lets a Machine
// Tunnel, the project profile and `sc` apply to it unchanged.
const (
	KitchenDefaultServicesProject = "services"
	KitchenDefaultMachine         = "kitchen"
	KitchenDefaultLaunchProject   = "boxes"
	KitchenDefaultMachineImage    = "images:debian/13/cloud"
	KitchenDefaultBoxImage        = "kitchen-box-latest"
	// KitchenDefaultArchiveDays is how long the Kitchen keeps a deleted Box's
	// archive: 0 keeps every archive for good (#436), a number of days is an
	// operator's limit.
	KitchenDefaultArchiveDays = 0
	// KitchenDefaultSummaryModel writes a deleted Box's page in the brain.
	KitchenDefaultSummaryModel = "claude-sonnet-5-5"

	// Cleanup's mode and waits on a fresh deploy. Cleanup is off until the
	// operator or a Kitchen admin says otherwise.
	KitchenDefaultCleanup            = "off"
	KitchenDefaultCleanupIdleDays    = 3.0
	KitchenDefaultCleanupStoppedDays = 30.0
	KitchenDefaultCleanupClosedDays  = 7.0
	KitchenDefaultCleanupEveryHours  = 24.0
	// KitchenLongestCleanupDays is the longest wait the Kitchen takes: a
	// hundred years. An operator who wants "never" leaves Cleanup off.
	KitchenLongestCleanupDays = 36500.0

	// KitchenDefaultBoxToken is the GitHub token a Box gets on a fresh deploy:
	// the Kitchen's GitHub App token.
	KitchenDefaultBoxToken = "app"

	// KitchenDefaultAdmission is who a fresh deploy lets in: the active
	// members of the GitHub organization.
	KitchenDefaultAdmission = "organization"

	// KitchenPort is where the web server listens inside its Machine. It
	// binds loopback only: the Machine Tunnel's connector runs beside it.
	KitchenPort = 8080

	KitchenUser       = "kitchen"
	KitchenHome       = "/var/lib/kitchen"
	KitchenWorkDir    = KitchenHome + "/app"
	KitchenDataDir    = KitchenHome + "/data"
	KitchenBinaryPath = "/usr/local/bin/kitchen"
	// KitchenSandcastlePath is the fat binary; KitchenSCPath is its `sc` name,
	// which is what selects the user CLI.
	KitchenSandcastlePath = "/usr/local/bin/sandcastle"
	KitchenSCPath         = "/usr/local/bin/sc"
	// KitchenOPPath is the 1Password CLI, installed only while the Kitchen
	// reads 1Password (kitchen ADR-0002).
	KitchenOPPath  = "/usr/local/bin/op"
	KitchenEnvPath = "/etc/kitchen/env"
	// KitchenAppKeyPath holds APP_KEY alone. It is generated on the Machine
	// once and never rewritten, so sessions and encrypted Repository secrets
	// survive every later deploy.
	KitchenAppKeyPath = "/etc/kitchen/app.key"

	KitchenWebUnit            = "kitchen-web.service"
	KitchenQueueUnit          = "kitchen-queue.service"
	KitchenBakeUnit           = "kitchen-bake.service"
	KitchenSchedulerUnit      = "kitchen-scheduler.service"
	KitchenSchedulerTimerUnit = "kitchen-scheduler.timer"

	kitchenSSHKeyPath     = KitchenHome + "/.ssh/sandcastle_ed25519"
	kitchenSandcastleDir  = KitchenHome + "/.config/sandcastle"
	kitchenIncusDir       = kitchenSandcastleDir + "/incus"
	kitchenClientCertPath = kitchenIncusDir + "/client.crt"
	kitchenClientKeyPath  = kitchenIncusDir + "/client.key"

	// kitchenRestartPendingPath exists on the Machine from the moment a deploy
	// changes something the running units have loaded until they have been
	// restarted. A deploy that is interrupted in between leaves it, and the
	// next deploy restarts although it finds every file already in place.
	kitchenRestartPendingPath = "/etc/kitchen/restart-pending"
)

// KitchenSettings is what the operator tells the Kitchen at deploy. It lands
// in the Kitchen's environment file.
type KitchenSettings struct {
	GitHubOrg          string
	GitHubClientID     string
	GitHubClientSecret string
	// GitHubURL is GitHub's web address for a GitHub Enterprise Server; empty
	// means github.com.
	GitHubURL           string
	Admins              []string
	SimulateGitHubToken string
	BoxImage            string
	// ArchiveDays is how many days the Kitchen keeps a deleted Box's archive; 0 keeps it for good.
	ArchiveDays int
	// HerdrLinks shows a herdr-add:// link on each running Box.
	HerdrLinks bool
	// NoGitCache turns off the git cache: Boxes then clone without the Launch
	// Project's mirrors on /workspace (ADR-0040). The zero value keeps it on.
	NoGitCache bool
	// OwnGitHubApp drops the client or the simulate token an earlier deploy
	// wrote, so that the Kitchen sets up its own GitHub App.
	OwnGitHubApp bool
	// Brain summaries: a deleted Box's sessions are summarized by the model and
	// written to the brain. Off unless BrainURL, BrainToken, SummaryModelURL and
	// SummaryModelKey are all set. BrainToken and SummaryModelKey are secrets.
	BrainURL        string
	BrainToken      string
	BrainPageURL    string
	SummaryModelURL string
	SummaryModelKey string
	// SummaryModel is the model's name; "" means KitchenDefaultSummaryModel.
	SummaryModel string
	// Cleanup is the mode Cleanup starts in: "off", "report" or "act"; ""
	// means off. The mode a Kitchen admin sets in the page wins over it.
	Cleanup string
	// Cleanup's waits, in days and hours; fractions are allowed and 0 means
	// the default.
	CleanupIdleDays    float64
	CleanupStoppedDays float64
	CleanupClosedDays  float64
	CleanupEveryHours  float64
	// BoxToken is the GitHub token a Box gets: "app" (the Kitchen's GitHub
	// App) or "launcher" (the user token of the person who launched it). ""
	// keeps what the Kitchen was deployed with, else app.
	BoxToken string
	// Admission is who the Kitchen lets in: "organization" (the active members
	// of GitHubOrg) or "network" (everyone who reaches it, with any GitHub
	// account). "" keeps what the Kitchen was deployed with, else organization.
	Admission string
	// The Kitchen reads Repository secrets from this 1Password vault with
	// this service account token (kitchen ADR-0002). Both or neither: with
	// neither, a deploy of an existing Kitchen keeps the pair it has, and
	// NoOnePassword drops it.
	OnePasswordVault string
	OnePasswordToken string
	NoOnePassword    bool
	// GHCRPullToken is a classic GitHub token with read:packages and nothing
	// more, of the account GHCRPullUser. Every Box gets it for pulls from
	// ghcr.io (#381): GHCR refuses the App's installation token. With
	// neither, a deploy of an existing Kitchen keeps the pair it has, and
	// NoGHCRPull drops it.
	GHCRPullUser  string
	GHCRPullToken string
	NoGHCRPull    bool
	// FetchDeny are addresses the Kitchen's web fetch refuses, normalized as
	// ParseKitchenFetchDeny answers them. The operator names some; the deploy
	// adds the Incus host's. A deploy of an existing Kitchen that names none
	// keeps the list it has.
	FetchDeny []string
	// Extra are settings the Kitchen reads and the deploy has no flag for,
	// such as the model proxy. They are written after the deploy's own. A
	// deploy keeps the extra settings the environment file already has; a
	// line of Extra replaces the kept one of the same name.
	Extra []KitchenEnvLine
	// UnsetExtra names kept extra settings this deploy removes. Nothing else
	// removes one.
	UnsetExtra []string
}

// KitchenEnvLine is one assignment of the Kitchen's environment file.
type KitchenEnvLine struct {
	Key, Value string
	// raw is the line as the environment file on the Machine has it. A kept
	// extra setting is written back as raw, byte for byte; a line this run
	// gives has none and is written with kitchenEnvValue.
	raw string
}

// The 1Password settings in the Kitchen's environment file. The deploy
// writes the pair only while the Kitchen reads 1Password. KITCHEN_OP_BIN is
// never written: the Kitchen runs KitchenOPPath, the op the deploy checked.
const (
	kitchenOnePasswordVaultEnv = "KITCHEN_1PASSWORD_VAULT"
	kitchenOnePasswordTokenEnv = "KITCHEN_1PASSWORD_TOKEN"
	kitchenOPBinEnv            = "KITCHEN_OP_BIN"
)

// The pull token for ghcr.io in the Kitchen's environment file, written only
// while the Kitchen has one.
const (
	kitchenGHCRPullUserEnv  = "KITCHEN_GHCR_PULL_USER"
	kitchenGHCRPullTokenEnv = "KITCHEN_GHCR_PULL_TOKEN"
)

var kitchenEnvKey = regexp.MustCompile(`^[A-Z][A-Z0-9_]*$`)

// IsKitchenEnvName reports whether key is a name the Kitchen's environment
// file holds: capital letters, digits and _.
func IsKitchenEnvName(key string) bool { return kitchenEnvKey.MatchString(key) }

// KitchenEnvMaxLine is the longest --env-file line the deploy takes. systemd
// refuses, and logs with its value, an assignment longer than its limit
// (near ARG_MAX); 64 KiB is far below it and above any real setting. A kept
// line has no limit: the deploy copies it as it is, as main left it.
const KitchenEnvMaxLine = 64 << 10

// IsKitchenEnvText reports whether systemd reads s as text. systemd refuses,
// and logs to the journal, a line with invalid UTF-8, a surrogate or a
// noncharacter (U+FDD0 to U+FDEF, and U+xFFFE and U+xFFFF in every plane),
// and refuses the whole file on a NUL, so such a line is refused before it
// reaches the file.
func IsKitchenEnvText(s string) bool {
	if strings.ContainsRune(s, 0) || !utf8.ValidString(s) {
		return false
	}
	for _, r := range s {
		if (r >= 0xFDD0 && r <= 0xFDEF) || r&0xFFFE == 0xFFFE {
			return false
		}
	}
	return true
}

// IsKitchenEnvPadding reports whether a value is nothing but "=": a padded
// Base32 or Base64 token pasted on a line of its own splits at its first
// "=" into its body and its padding, and the body would pass for a setting
// name in the output. A value such as "=literal" is a setting.
func IsKitchenEnvPadding(value string) bool {
	return value != "" && strings.Trim(value, "=") == ""
}

// kitchenExtraEnvRefusal says why a name cannot be an extra setting: the
// environment file cannot hold it, or the deploy writes it itself and its
// value would silently lose to the later line. nil means it can.
func kitchenExtraEnvRefusal(key string) error {
	// The two KITCHEN_ names are what keepKitchenSettings reads first on an
	// upgrade. The 1Password pair is written only with its check (ADR-0002
	// decision 3) and the op it needs.
	own := map[string]bool{
		"APP_KEY": true, "GITHUB_URL": true,
		"KITCHEN_GITHUB_CLIENT_ID": true, "KITCHEN_GITHUB_CLIENT_SECRET": true,
		kitchenOnePasswordVaultEnv: true, kitchenOnePasswordTokenEnv: true,
		kitchenGHCRPullUserEnv: true, kitchenGHCRPullTokenEnv: true,
		// Left out of an empty kitchenEnv, but the deploy writes it: a kept
		// line must not come back as an extra beside a replacing --fetch-deny.
		kitchenFetchDenyEnv: true,
	}
	for _, line := range strings.Split(kitchenEnv(kitchenPlan{}, KitchenSettings{}), "\n") {
		if name, _, ok := strings.Cut(line, "="); ok {
			own[name] = true
		}
	}
	switch {
	case !kitchenEnvKey.MatchString(key):
		return fmt.Errorf("%q is not a setting name: capital letters, digits and _", key)
	case own[key]:
		return fmt.Errorf("%s is written by the deploy itself; use its flag", key)
	case key == kitchenOPBinEnv:
		return fmt.Errorf("%s cannot be set: the Kitchen runs the op that the deploy installs and checks", key)
	}
	return nil
}

// ValidateKitchenExtraEnv refuses a name the environment file cannot hold, a
// name the deploy writes itself, and a name given twice.
func ValidateKitchenExtraEnv(extra []KitchenEnvLine) error {
	seen := map[string]bool{}
	for _, line := range extra {
		if line.Key == kitchenFetchDenyEnv {
			// Unioned with the deploy's own list, so only its form is checked.
			// The value is never quoted: a token pasted on the line would
			// reach the output.
			if _, err := ParseKitchenFetchDeny([]string{line.Value}); err != nil {
				return fmt.Errorf("%s is not a list of IP addresses", line.Key)
			}
		} else if err := kitchenExtraEnvRefusal(line.Key); err != nil {
			return err
		}
		if seen[line.Key] {
			return fmt.Errorf("%s is set twice", line.Key)
		}
		seen[line.Key] = true
	}
	return nil
}

// ValidateKitchenUnsetEnv refuses an --unset-env name that is no extra
// setting, such as one the deploy writes itself, and one the same run also
// sets. A name the Kitchen does not have is not refused: removing it again
// changes nothing.
func ValidateKitchenUnsetEnv(unset []string, extra []KitchenEnvLine) error {
	for i, key := range unset {
		// An argument that is no name is never quoted: a pasted KEY=value
		// would put the value in the error.
		if !kitchenEnvKey.MatchString(key) {
			return fmt.Errorf("--unset-env number %d is not a setting name (capital letters, digits and _)", i+1)
		}
		if err := kitchenExtraEnvRefusal(key); err != nil {
			return fmt.Errorf("--unset-env %w", err)
		}
		for _, line := range extra {
			if line.Key == key {
				return fmt.Errorf("%s is both set by --env-file and removed by --unset-env", key)
			}
		}
	}
	return nil
}

// KitchenExtraEnvChange names, never with values, what a deploy did to the
// extra settings: kept from the environment file, given by this run (new or
// replacing a kept one), and removed by --unset-env.
type KitchenExtraEnvChange struct {
	Kept    []string `json:"kept,omitempty"`
	Added   []string `json:"added,omitempty"`
	Removed []string `json:"removed,omitempty"`
}

// mergeKitchenExtraEnv is the extra settings a deploy writes: every extra
// line of the current environment file in its place, with the value given
// for its name if any, less the names unset, and then the names given that
// the file did not have. A line of a name the deploy owns is not extra.
func mergeKitchenExtraEnv(current, given []KitchenEnvLine, unset []string) ([]KitchenEnvLine, KitchenExtraEnvChange) {
	var merged []KitchenEnvLine
	var change KitchenExtraEnvChange
	last, placed := map[string]KitchenEnvLine{}, map[string]bool{}
	for _, line := range current {
		last[line.Key] = line
	}
	for _, line := range current {
		if kitchenExtraEnvRefusal(line.Key) != nil || placed[line.Key] {
			continue
		}
		placed[line.Key] = true
		line = last[line.Key]
		if slices.Contains(unset, line.Key) {
			change.Removed = append(change.Removed, line.Key)
			continue
		}
		if i := slices.IndexFunc(given, func(g KitchenEnvLine) bool { return g.Key == line.Key }); i >= 0 {
			line = given[i]
		} else {
			change.Kept = append(change.Kept, line.Key)
		}
		merged = append(merged, line)
	}
	for _, line := range given {
		change.Added = append(change.Added, line.Key)
		if !placed[line.Key] {
			merged = append(merged, line)
		}
	}
	return merged, change
}

// namesSignIn reports whether the operator said how people sign in.
func (s KitchenSettings) namesSignIn() bool {
	return s.OwnGitHubApp || strings.TrimSpace(s.GitHubClientID) != "" ||
		strings.TrimSpace(s.GitHubClientSecret) != "" || strings.TrimSpace(s.SimulateGitHubToken) != ""
}

// namesOnePassword reports whether the operator said anything of 1Password.
func (s KitchenSettings) namesOnePassword() bool {
	return s.NoOnePassword || strings.TrimSpace(s.OnePasswordVault) != "" || strings.TrimSpace(s.OnePasswordToken) != ""
}

// namesGHCRPull reports whether the operator said anything of the pull token.
func (s KitchenSettings) namesGHCRPull() bool {
	return s.NoGHCRPull || strings.TrimSpace(s.GHCRPullToken) != ""
}

// namesBoxToken reports whether the operator said which token a Box gets.
func (s KitchenSettings) namesBoxToken() bool {
	return strings.TrimSpace(s.BoxToken) != ""
}

// namesAdmission reports whether the operator said who the Kitchen lets in.
func (s KitchenSettings) namesAdmission() bool {
	return strings.TrimSpace(s.Admission) != ""
}

// admitsByNetwork reports whether the Kitchen lets in everyone who reaches it.
func (s KitchenSettings) admitsByNetwork() bool {
	return strings.ToLower(strings.TrimSpace(s.Admission)) == "network"
}

// readsOnePassword reports whether the Kitchen reads 1Password with these settings.
func (s KitchenSettings) readsOnePassword() bool {
	return strings.TrimSpace(s.OnePasswordVault) != "" && strings.TrimSpace(s.OnePasswordToken) != ""
}

// ValidateKitchenOnePassword refuses half of the 1Password pair, as a deploy
// with only some of the brain settings is refused, and the pair beside
// NoOnePassword.
func ValidateKitchenOnePassword(s KitchenSettings) error {
	vault, token := strings.TrimSpace(s.OnePasswordVault) != "", strings.TrimSpace(s.OnePasswordToken) != ""
	switch {
	case s.NoOnePassword && (vault || token):
		return fmt.Errorf("--no-1password turns 1Password off: give it without --1password-vault and without a token (--1password-token-file, SANDCASTLE_KITCHEN_1PASSWORD_TOKEN)")
	case vault && !token:
		return fmt.Errorf("--1password-vault needs the service account's token, from --1password-token-file or SANDCASTLE_KITCHEN_1PASSWORD_TOKEN")
	case token && !vault:
		return fmt.Errorf("a 1Password token needs --1password-vault, the vault the Kitchen reads")
	}
	return nil
}

// KitchenCleanupModes are the values `--cleanup` takes.
var KitchenCleanupModes = []string{"off", "report", "act"}

// KitchenBoxTokenModes are the values `--box-token` takes.
var KitchenBoxTokenModes = []string{"app", "launcher"}

const kitchenBoxTokenEnv = "KITCHEN_BOX_TOKEN"

// KitchenAdmissions are the values `--admission` takes.
var KitchenAdmissions = []string{"organization", "network"}

const kitchenAdmissionEnv = "KITCHEN_ADMISSION"

// KitchenBinaries is the pair a Kitchen Machine runs, for one architecture.
type KitchenBinaries struct {
	Kitchen []byte
	SC      []byte
	// Version is the release tag the pair came from; "" for local files.
	Version string
}

type KitchenDeployRequest struct {
	InstallPrefix   string
	Tenant          string
	ServicesProject string
	Machine         string
	MachineImage    string
	LaunchProject   string
	// Hostname is the Kitchen's public hostname; AuthHostname is the
	// install's, from which `sc` on the Machine derives the Install Name.
	Hostname     string
	AuthHostname string
	// IncusAddress overrides where `sc` on the Machine reaches the host's
	// Incus API. Empty means the tenant gateway and the host's listener port.
	IncusAddress string
	Settings     KitchenSettings
	// Binaries is asked once the Machine exists, because only then is its
	// architecture known.
	Binaries func(arch string) (KitchenBinaries, error)
	// OnePasswordCLI answers the op binary for the Machine's architecture. It
	// is asked only when the Kitchen reads 1Password after this deploy.
	OnePasswordCLI func(arch string) ([]byte, error)
	// Publish is the deploy's --publish: the Kitchen goes on the public
	// internet through a Machine Tunnel after this deploy.
	Publish bool
}

type KitchenDeployResult struct {
	Tenant             string   `json:"tenant"`
	Project            string   `json:"project"`
	IncusProject       string   `json:"incusProject"`
	Machine            string   `json:"machine"`
	LaunchProject      string   `json:"launchProject"`
	LaunchIncusProject string   `json:"launchIncusProject"`
	LaunchPath         string   `json:"launchPath"`
	Hostname           string   `json:"hostname"`
	Architecture       string   `json:"architecture"`
	Fingerprint        string   `json:"certificateFingerprint"`
	CreatedProjects    []string `json:"createdProjects,omitempty"`
	// Changed names what this run changed. It is empty when the deploy had
	// already converged.
	Changed []string `json:"changed,omitempty"`
	// TunnelHostnames are the Machine Tunnel hostnames the Machine records,
	// pending ones included.
	TunnelHostnames        []string `json:"tunnelHostnames,omitempty"`
	TunnelPendingHostnames []string `json:"tunnelPendingHostnames,omitempty"`
	Health                 string   `json:"health"`
	// GitHubAppSetupURL is the one-time link that sets up the Kitchen's own
	// GitHub App. It is empty when the Kitchen needs none: a client id was
	// given, GitHub is simulated, or the Kitchen already has its App.
	GitHubAppSetupURL string `json:"githubAppSetupUrl,omitempty"`
	// GitHubAppMissing says that the Kitchen runs with a GitHub client given
	// at deploy and has no GitHub App of its own. Such a Kitchen signs people
	// in and launches no Box: a Box gets its GitHub token from the App.
	GitHubAppMissing bool `json:"githubAppMissing,omitempty"`
	// RepositorySecrets is what `kitchen secrets:leftovers` printed in this
	// run: the repository secrets from before the Kitchen stored GitHub's
	// repository id, which no repository has until an operator places them,
	// line by line. It is empty when there are none.
	RepositorySecrets []string `json:"repositorySecrets,omitempty"`
	// OnePasswordVault is the 1Password vault the Kitchen reads Repository
	// secrets from after this deploy; empty when it reads none.
	OnePasswordVault string `json:"onePasswordVault,omitempty"`
	// OnePasswordVaultChecked says that this deploy was given the token and
	// found that it sees OnePasswordVault and no other vault. A pair kept
	// from an earlier deploy is not checked again.
	OnePasswordVaultChecked bool `json:"onePasswordVaultChecked,omitempty"`
	// GHCRPullUser is the account whose token every Box pulls from ghcr.io
	// with after this deploy; empty when the Kitchen has none.
	GHCRPullUser string `json:"ghcrPullUser,omitempty"`
	// GHCRPullKept says the pair came from the earlier deploy, unchecked.
	GHCRPullKept bool `json:"ghcrPullKept,omitempty"`
	// Admission is "network" when the Kitchen lets in everyone who reaches
	// it after this deploy; empty for an organization Kitchen.
	Admission string `json:"admission,omitempty"`
	// ExtraEnv names the extra settings this deploy kept, added and removed.
	ExtraEnv KitchenExtraEnvChange `json:"extraEnv"`
}

// kitchenPlan is everything a deploy derives before it touches the Machine.
type kitchenPlan struct {
	Prefix               string
	Tenant               string
	ServicesProject      string
	ServicesIncusProject string
	LaunchProject        string
	LaunchIncusProject   string
	Machine              string
	MachineImage         string
	Hostname             string
	AuthURL              string
	// Remote is the Incus remote `sc` on the Machine uses, named after the
	// Tenant DNS Suffix as `sc login` names it.
	Remote       string
	LaunchPath   string
	IncusAddress string
	// ServerCertificate is the host's Incus certificate, pinned on the
	// Machine because the gateway address carries no public certificate.
	ServerCertificate string
	CertificateName   string
	// Existing is the tenant's Kitchen record as this deploy found it; nil
	// when the tenant has no Kitchen yet.
	Existing *KitchenRecord
}

func planKitchen(server TenantCreateServer, req KitchenDeployRequest) (kitchenPlan, error) {
	plan := kitchenPlan{
		Prefix:          normalizeInstallPrefix(req.InstallPrefix),
		Tenant:          strings.ToLower(strings.TrimSpace(req.Tenant)),
		ServicesProject: orDefaultStr(strings.TrimSpace(req.ServicesProject), KitchenDefaultServicesProject),
		LaunchProject:   orDefaultStr(strings.TrimSpace(req.LaunchProject), KitchenDefaultLaunchProject),
		Machine:         orDefaultStr(strings.TrimSpace(req.Machine), KitchenDefaultMachine),
		MachineImage:    orDefaultStr(strings.TrimSpace(req.MachineImage), KitchenDefaultMachineImage),
		Hostname:        strings.ToLower(strings.TrimSuffix(strings.TrimSpace(req.Hostname), ".")),
	}
	if plan.Tenant == "" {
		return kitchenPlan{}, fmt.Errorf("the Shared Tenant is required")
	}
	if !isValidDNSName(plan.Hostname) {
		return kitchenPlan{}, fmt.Errorf("the Kitchen's hostname %q is not a DNS name", req.Hostname)
	}
	if plan.ServicesProject == plan.LaunchProject {
		return kitchenPlan{}, fmt.Errorf("the Kitchen's Machine cannot live in the Launch Project %q: its credential could then change its own Machine", plan.LaunchProject)
	}
	if err := naming.ValidateMachineName(plan.Machine); err != nil {
		return kitchenPlan{}, err
	}
	for _, project := range []string{plan.ServicesProject, plan.LaunchProject} {
		if err := naming.ValidateNewProjectName(project); err != nil {
			return kitchenPlan{}, err
		}
	}
	authHost := kitchenHostOnly(req.AuthHostname)
	if authHost == "" {
		return kitchenPlan{}, fmt.Errorf("the install's Auth Hostname is required: `sc` on the Kitchen's Machine names the Launch Project by it")
	}
	// The hostname is written into the YAML config of `sc` on the Machine.
	if !isValidDNSName(authHost) {
		return kitchenPlan{}, fmt.Errorf("the install's Auth Hostname %q is not a DNS name", req.AuthHostname)
	}
	plan.AuthURL = "https://" + authHost
	_, infra, _, err := tenantV2Infra(server, plan.Prefix, plan.Tenant)
	if err != nil {
		return kitchenPlan{}, fmt.Errorf("Shared Tenant %q: %w", plan.Tenant, err)
	}
	if prefix := strings.TrimSpace(infra.Config[keyV2Prefix]); prefix != "" {
		plan.Prefix = prefix
	}
	if plan.Existing, err = kitchenRecordFromConfig(infra.Config); err != nil {
		return kitchenPlan{}, fmt.Errorf("Shared Tenant %q: %w", plan.Tenant, err)
	}
	if plan.ServicesIncusProject, err = naming.V2ProjectName(plan.Prefix, plan.Tenant, plan.ServicesProject); err != nil {
		return kitchenPlan{}, err
	}
	if plan.LaunchIncusProject, err = naming.V2ProjectName(plan.Prefix, plan.Tenant, plan.LaunchProject); err != nil {
		return kitchenPlan{}, err
	}
	plan.Remote = usertrust.RemoteNameForSuffix(orDefaultStr(strings.TrimSpace(infra.Config[keyV2Suffix]), plan.Tenant))
	installName := usertrust.InstallLabelFromAuthHostname(strings.SplitN(authHost, ".", 2)[0])
	plan.LaunchPath = "/" + installName + "/" + plan.Tenant + "/" + plan.LaunchProject
	plan.CertificateName = KitchenCertificateName(plan.Prefix, plan.Tenant)

	plan.IncusAddress = strings.TrimSpace(req.IncusAddress)
	if plan.IncusAddress == "" {
		gateway, err := gatewayIPFromCIDR(infra.Config[keyV2CIDR])
		if err != nil {
			return kitchenPlan{}, fmt.Errorf("tenant %q has no private network to reach Incus over (pass the Incus address): %w", plan.Tenant, err)
		}
		plan.IncusAddress = "https://" + net.JoinHostPort(gateway, hostIncusPort(server))
	} else if address, err := url.Parse(plan.IncusAddress); err != nil || address.Scheme != "https" || address.Host == "" ||
		strings.ContainsAny(plan.IncusAddress, " \t\r\n\"'#") {
		return kitchenPlan{}, fmt.Errorf("the Incus address %q is not an https URL", req.IncusAddress)
	}
	if reader, ok := server.(serverConfigReader); ok {
		if info, _, err := reader.GetServer(); err == nil && info != nil {
			plan.ServerCertificate = info.Environment.Certificate
		}
	}
	return plan, nil
}

// KitchenCertificateName is the trust entry of a Kitchen's credential. It
// deliberately lacks the `sandcastle-` prefix of a user's certificate, so no
// name-based user grant ever widens it.
func KitchenCertificateName(prefix, tenant string) string {
	return "kitchen-" + normalizeInstallPrefix(prefix) + "-" + tenant
}

func kitchenHostOnly(raw string) string {
	host := strings.ToLower(strings.TrimSpace(raw))
	host = strings.TrimPrefix(strings.TrimPrefix(host, "https://"), "http://")
	if idx := strings.IndexAny(host, "/:"); idx >= 0 {
		host = host[:idx]
	}
	return strings.TrimSuffix(host, ".")
}

// kitchenEnvValue quotes a value for a systemd EnvironmentFile. Inside double
// quotes systemd reads backslash escapes, so those two characters are escaped
// and a line break, which would end the assignment, is dropped.
func kitchenEnvValue(value string) string {
	value = strings.NewReplacer("\n", "", "\r", "", `\`, `\\`, `"`, `\"`).Replace(value)
	return `"` + value + `"`
}

func kitchenArchiveDays(days int) int {
	if days < 0 {
		return KitchenDefaultArchiveDays
	}
	return days
}

// parseKitchenEnv reads the entries of an environment file in order. It
// knows only lines whose meaning to systemd is plain: a comment, a blank
// line, and NAME=value with the value in double quotes as kitchenEnv writes
// it, in single quotes, or bare without quotes or backslashes. Any other line,
// such as a quoted value over several lines or a line continuation, is an
// error that names its number and never its content: read as single lines,
// part of a value would pass for a setting. The entries before it are
// returned with the error.
//
// An extra setting whose value is nothing but "=" is refused too, unless
// settled says this run removes or replaces it: its name may be the body of
// a token pasted on a line of its own, and the output would print it.
func parseKitchenEnv(env string, settled func(key string) bool) ([]KitchenEnvLine, error) {
	var entries []KitchenEnvLine
	for i, raw := range strings.Split(strings.TrimSuffix(env, "\n"), "\n") {
		key, value, ok := parseKitchenEnvLine(raw)
		if !ok {
			return entries, fmt.Errorf("line %d of %s is not a single-line NAME=value the deploy can read safely (a quoted value over several lines, a line continuation or an escape); edit it on the Kitchen's Machine and deploy again", i+1, KitchenEnvPath)
		}
		if key != "" && kitchenExtraEnvRefusal(key) == nil && IsKitchenEnvPadding(value) && !settled(key) {
			return entries, fmt.Errorf("line %d of %s has a value of nothing but \"=\", as a padded token pasted on a line of its own has; remove it with --unset-env and its name, or edit it on the Kitchen's Machine, and deploy again", i+1, KitchenEnvPath)
		}
		if key != "" {
			entries = append(entries, KitchenEnvLine{Key: key, Value: value, raw: raw})
		}
	}
	return entries, nil
}

// kitchenEnvSpace is the whitespace systemd trims around a name and a value;
// \r and \n never reach parseKitchenEnvLine.
const kitchenEnvSpace = " \t"

// parseKitchenEnvLine reads one line; an empty key with ok is a blank line
// or a comment.
func parseKitchenEnvLine(raw string) (key, value string, ok bool) {
	// A carriage return or invalid UTF-8 is refused: systemd logs a value it
	// cannot read as UTF-8 to the journal.
	if strings.ContainsRune(raw, '\r') || !IsKitchenEnvText(raw) {
		return "", "", false
	}
	// systemd trims ASCII whitespace only; a non-breaking space stays part
	// of the name and then fails kitchenEnvKey.
	line := strings.Trim(raw, kitchenEnvSpace)
	switch {
	case line == "":
		return "", "", true
	case line[0] == '#' || line[0] == ';':
		// systemd continues a comment that ends in a backslash.
		return "", "", !strings.HasSuffix(line, `\`)
	}
	key, value, found := strings.Cut(line, "=")
	if key = strings.Trim(key, kitchenEnvSpace); !found || !kitchenEnvKey.MatchString(key) {
		return "", "", false
	}
	value = strings.Trim(value, kitchenEnvSpace)
	switch {
	case value == "":
		return key, "", true
	case value[0] == '"':
		var b strings.Builder
		for i := 1; i < len(value); i++ {
			switch c := value[i]; {
			case c == '"':
				return key, b.String(), i == len(value)-1
			case c == '\\':
				if i+1 >= len(value) || !strings.ContainsRune("\"\\$`", rune(value[i+1])) {
					return "", "", false
				}
				i++
				b.WriteByte(value[i])
			default:
				b.WriteByte(c)
			}
		}
		return "", "", false
	case value[0] == '\'':
		inner := value[1:]
		end := strings.IndexByte(inner, '\'')
		if inner == "" || end != len(inner)-1 || strings.ContainsRune(inner, '\\') {
			return "", "", false
		}
		return key, inner[:end], true
	case strings.ContainsAny(value, "\\\"'"):
		return "", "", false
	}
	return key, value, true
}

// kitchenEnvMap is the value of each name; the last line of a name wins, as
// it does for systemd.
func kitchenEnvMap(lines []KitchenEnvLine) map[string]string {
	values := map[string]string{}
	for _, line := range lines {
		values[line.Key] = line.Value
	}
	return values
}

// kitchenEnvValues reads the double-quoted values of an environment file as
// kitchenEnv writes them, skipping every other line, for status and
// admission. It is the reader they have always used, kept as it was: it
// trims a CRLF line as systemd does, where parseKitchenEnv refuses it.
func kitchenEnvValues(env string) map[string]string {
	values := map[string]string{}
	for _, line := range strings.Split(env, "\n") {
		key, value, ok := strings.Cut(strings.TrimSpace(line), "=")
		if !ok || len(value) < 2 || !strings.HasPrefix(value, `"`) || !strings.HasSuffix(value, `"`) {
			continue
		}
		values[key] = strings.NewReplacer(`\\`, `\`, `\"`, `"`).Replace(value[1 : len(value)-1])
	}
	return values
}

// kitchenEnvOnMachine reads the environment file on the Kitchen's running
// Machine for a deploy; a Machine without one answers "". A file that is
// there and cannot be read is an error, never an empty file: a deploy would
// then drop what it holds.
func kitchenEnvOnMachine(server applianceExecServer, instance string) (string, error) {
	env, err := execSidecarCapture(server, instance, "cat "+KitchenEnvPath+" 2>/dev/null || [ ! -e "+KitchenEnvPath+" ]")
	if err != nil {
		return "", fmt.Errorf("read the Kitchen's environment %s: %w", KitchenEnvPath, err)
	}
	return env, nil
}

// keepKitchenSettings fills in, from the Kitchen's environment file, what the
// deploy did not name: the client and the simulate token, and the 1Password
// vault and token. A deploy that names none of a group is an upgrade, and an
// upgrade must not end sign-in, nor stop the Launches whose required names
// live in 1Password alone. The client is read under both names it has been
// written with.
func keepKitchenSettings(values map[string]string, settings KitchenSettings) KitchenSettings {
	first := func(keys ...string) string {
		for _, key := range keys {
			if values[key] != "" {
				return values[key]
			}
		}
		return ""
	}
	if !settings.namesSignIn() {
		settings.GitHubClientID = first("KITCHEN_GITHUB_CLIENT_ID", "GITHUB_CLIENT_ID")
		settings.GitHubClientSecret = first("KITCHEN_GITHUB_CLIENT_SECRET", "GITHUB_CLIENT_SECRET")
		settings.SimulateGitHubToken = first("KITCHEN_SIMULATE_GITHUB_TOKEN")
	}
	if !settings.namesOnePassword() {
		settings.OnePasswordVault = values[kitchenOnePasswordVaultEnv]
		settings.OnePasswordToken = values[kitchenOnePasswordTokenEnv]
	}
	if !settings.namesGHCRPull() {
		settings.GHCRPullUser = values[kitchenGHCRPullUserEnv]
		settings.GHCRPullToken = values[kitchenGHCRPullTokenEnv]
	}
	if !settings.namesBoxToken() {
		settings.BoxToken = values[kitchenBoxTokenEnv]
	}
	if !settings.namesAdmission() {
		settings.Admission = values[kitchenAdmissionEnv]
	}
	if len(settings.FetchDeny) == 0 {
		settings.FetchDeny = mergeKitchenFetchDeny([]string{values[kitchenFetchDenyEnv]})
	}
	return settings
}

// kitchenWait renders one of Cleanup's waits for the environment file.
func kitchenWait(value, fallback float64) string {
	if value <= 0 {
		value = fallback
	}
	return strconv.FormatFloat(value, 'f', -1, 64)
}

// kitchenEnv renders the Kitchen's environment file. APP_KEY is not in it: it
// lives in KitchenAppKeyPath, which a deploy never rewrites.
func kitchenEnv(plan kitchenPlan, settings KitchenSettings) string {
	admins := make([]string, 0, len(settings.Admins))
	for _, admin := range settings.Admins {
		if admin = strings.TrimSpace(admin); admin != "" {
			admins = append(admins, admin)
		}
	}
	lines := []struct{ key, value string }{
		{"APP_NAME", "Kitchen"},
		{"APP_ENV", "production"},
		{"APP_DEBUG", "false"},
		{"APP_URL", "https://" + plan.Hostname},
		{"SERVER_HOST", "127.0.0.1"},
		{"SERVER_PORT", fmt.Sprint(KitchenPort)},
		{"LOG_CHANNEL", "stderr"},
		{"LOG_LEVEL", "info"},
		{"DB_CONNECTION", "sqlite"},
		{"DATABASE_URL", "sqlite://" + KitchenDataDir + "/kitchen.sqlite?mode=rwc"},
		{"SESSION_DRIVER", "database"},
		{"CACHE_STORE", "database"},
		{"QUEUE_CONNECTION", "database"},
		{"INERTIA_SSR", "false"},
		{"KITCHEN_SC_BIN", KitchenSCPath},
		{"KITCHEN_LAUNCH_PROJECT", plan.LaunchPath},
		{"KITCHEN_GITHUB_ORG", strings.TrimSpace(settings.GitHubOrg)},
		// The framework's names: its GitHub sign-in reads these, not KITCHEN_ ones.
		{"GITHUB_CLIENT_ID", strings.TrimSpace(settings.GitHubClientID)},
		{"GITHUB_CLIENT_SECRET", strings.TrimSpace(settings.GitHubClientSecret)},
		{"KITCHEN_ADMINS", strings.Join(admins, ",")},
		{"KITCHEN_SIMULATE_GITHUB_TOKEN", strings.TrimSpace(settings.SimulateGitHubToken)},
		{"KITCHEN_BOX_IMAGE", orDefaultStr(strings.TrimSpace(settings.BoxImage), KitchenDefaultBoxImage)},
		{"KITCHEN_ARCHIVE_DAYS", fmt.Sprint(kitchenArchiveDays(settings.ArchiveDays))},
		{"KITCHEN_HERDR_LINKS", fmt.Sprint(settings.HerdrLinks)},
		{"KITCHEN_GIT_CACHE", fmt.Sprint(!settings.NoGitCache)},
		{"KITCHEN_BRAIN_URL", strings.TrimSpace(settings.BrainURL)},
		{"KITCHEN_BRAIN_TOKEN", strings.TrimSpace(settings.BrainToken)},
		{"KITCHEN_BRAIN_PAGE_URL", strings.TrimSpace(settings.BrainPageURL)},
		{"KITCHEN_SUMMARY_MODEL_URL", strings.TrimSpace(settings.SummaryModelURL)},
		{"KITCHEN_SUMMARY_MODEL_KEY", strings.TrimSpace(settings.SummaryModelKey)},
		{"KITCHEN_SUMMARY_MODEL", orDefaultStr(strings.TrimSpace(settings.SummaryModel), KitchenDefaultSummaryModel)},
		{"KITCHEN_CLEANUP", orDefaultStr(strings.ToLower(strings.TrimSpace(settings.Cleanup)), KitchenDefaultCleanup)},
		{"KITCHEN_CLEANUP_IDLE_DAYS", kitchenWait(settings.CleanupIdleDays, KitchenDefaultCleanupIdleDays)},
		{"KITCHEN_CLEANUP_STOPPED_DAYS", kitchenWait(settings.CleanupStoppedDays, KitchenDefaultCleanupStoppedDays)},
		{"KITCHEN_CLEANUP_CLOSED_DAYS", kitchenWait(settings.CleanupClosedDays, KitchenDefaultCleanupClosedDays)},
		{"KITCHEN_CLEANUP_EVERY_HOURS", kitchenWait(settings.CleanupEveryHours, KitchenDefaultCleanupEveryHours)},
		{kitchenBoxTokenEnv, orDefaultStr(strings.ToLower(strings.TrimSpace(settings.BoxToken)), KitchenDefaultBoxToken)},
		{kitchenAdmissionEnv, orDefaultStr(strings.ToLower(strings.TrimSpace(settings.Admission)), KitchenDefaultAdmission)},
	}
	// Left out when empty: an empty GITHUB_URL is not github.com to the framework.
	if githubURL := strings.TrimSpace(settings.GitHubURL); githubURL != "" {
		lines = append(lines, struct{ key, value string }{"GITHUB_URL", githubURL})
	}
	// Left out when off, so the file of a Kitchen without 1Password is the
	// one it was before 1Password existed.
	if settings.readsOnePassword() {
		lines = append(lines,
			struct{ key, value string }{kitchenOnePasswordVaultEnv, strings.TrimSpace(settings.OnePasswordVault)},
			struct{ key, value string }{kitchenOnePasswordTokenEnv, strings.TrimSpace(settings.OnePasswordToken)})
	}
	if token := strings.TrimSpace(settings.GHCRPullToken); token != "" {
		lines = append(lines,
			struct{ key, value string }{kitchenGHCRPullUserEnv, strings.TrimSpace(settings.GHCRPullUser)},
			struct{ key, value string }{kitchenGHCRPullTokenEnv, token})
	}
	// One line for the list: the --env-file's addresses join the deploy's.
	// Left out when empty, so ValidateKitchenExtraEnv lets --env-file name it.
	deny := settings.FetchDeny
	for _, extra := range settings.Extra {
		if extra.Key == kitchenFetchDenyEnv {
			deny = append(slices.Clone(deny), extra.Value)
		}
	}
	if deny = mergeKitchenFetchDeny(deny); len(deny) > 0 {
		lines = append(lines, struct{ key, value string }{kitchenFetchDenyEnv, strings.Join(deny, ",")})
	}
	var b strings.Builder
	for _, line := range lines {
		b.WriteString(line.key + "=" + kitchenEnvValue(line.value) + "\n")
	}
	for _, extra := range settings.Extra {
		if extra.Key == kitchenFetchDenyEnv {
			continue
		}
		if extra.raw != "" {
			b.WriteString(extra.raw + "\n")
		} else {
			b.WriteString(extra.Key + "=" + kitchenEnvValue(extra.Value) + "\n")
		}
	}
	return b.String()
}

func kitchenServiceUnit(description, command string) string {
	return "[Unit]\n" +
		"Description=" + description + "\n" +
		"After=network-online.target\n" +
		"Wants=network-online.target\n\n" +
		"[Service]\n" +
		"User=" + KitchenUser + "\n" +
		"Group=" + KitchenUser + "\n" +
		"WorkingDirectory=" + KitchenWorkDir + "\n" +
		"EnvironmentFile=" + KitchenEnvPath + "\n" +
		"EnvironmentFile=" + KitchenAppKeyPath + "\n" +
		"ExecStart=" + command + "\n" +
		"Restart=always\n" +
		"RestartSec=2\n" +
		"TimeoutStopSec=30\n\n" +
		"[Install]\n" +
		"WantedBy=multi-user.target\n"
}

func kitchenWebUnit() string {
	return kitchenServiceUnit("Sandcastle Kitchen (web server)", KitchenBinaryPath)
}

// A stop signals the worker alone. It finishes its job within the stop
// timeout, and the `sc` a job runs lives until then. With systemd's default
// the `sc` died with the signal and a delete or launch in progress failed.
func kitchenQueueUnit() string {
	unit := kitchenServiceUnit("Sandcastle Kitchen (queue worker)", KitchenBinaryPath+" queue:work")
	return strings.Replace(unit, "TimeoutStopSec=30\n", "TimeoutStopSec=30\nKillMode=mixed\n", 1)
}

// The bakes of Repository images have a worker of their own: a bake takes
// many minutes, and on the one queue worker a Launch waited for it. The same
// worker takes the queue sessions (#436): the captures of running Boxes'
// sessions and the session index, which take minutes too and must hold up
// neither a Launch nor the scheduler's minute.
func kitchenBakeUnit() string {
	unit := kitchenServiceUnit("Sandcastle Kitchen (bake and session worker)", KitchenBinaryPath+" queue:work --queue=bakes,sessions")
	return strings.Replace(unit, "TimeoutStopSec=30\n", "TimeoutStopSec=30\nKillMode=mixed\n", 1)
}

// The framework's scheduler is `schedule:run` once a minute; a timer stands in
// for the cron entry its deployment guide names.
func kitchenSchedulerUnit() string {
	return "[Unit]\n" +
		"Description=Sandcastle Kitchen (scheduled tasks)\n\n" +
		"[Service]\n" +
		"Type=oneshot\n" +
		"User=" + KitchenUser + "\n" +
		"Group=" + KitchenUser + "\n" +
		"WorkingDirectory=" + KitchenWorkDir + "\n" +
		"EnvironmentFile=" + KitchenEnvPath + "\n" +
		"EnvironmentFile=" + KitchenAppKeyPath + "\n" +
		"ExecStart=" + KitchenBinaryPath + " schedule:run\n"
}

func kitchenSchedulerTimerUnit() string {
	return "[Unit]\n" +
		"Description=Sandcastle Kitchen (scheduler, every minute)\n\n" +
		"[Timer]\n" +
		"OnCalendar=minutely\n" +
		"AccuracySec=1s\n\n" +
		"[Install]\n" +
		"WantedBy=timers.target\n"
}

// kitchenSandcastleConfig is the user config of `sc` for the service user: it
// names the Launch Project as the current project, and records the install so
// that the Launch Project's Sandcastle Path resolves. It holds no auth token:
// the certificate is the credential.
func kitchenSandcastleConfig(plan kitchenPlan) string {
	return "tenant: " + plan.Tenant + "\n" +
		"project: " + plan.LaunchProject + "\n" +
		"remote: " + plan.Remote + "\n" +
		"installs:\n  " + plan.Remote + ": " + plan.AuthURL + "\n" +
		"remote_tenants:\n  " + plan.Remote + ": " + plan.Tenant + "\n" +
		"skill_reminder: \"off\"\n"
}

func kitchenIncusConfig(plan kitchenPlan) string {
	return "default-remote: " + plan.Remote + "\n" +
		"remotes:\n" +
		"  " + plan.Remote + ":\n" +
		"    addr: " + plan.IncusAddress + "\n" +
		"    auth_type: tls\n" +
		"    project: " + plan.LaunchIncusProject + "\n" +
		"    protocol: incus\n" +
		"    public: false\n"
}

// kitchenSetupScript makes the service user, its directories and its SSH key.
// The SSH private key is made on the Machine and never leaves it.
func kitchenSetupScript(machine string) string {
	return strings.Join([]string{
		"set -eu",
		`i=0; while [ $i -lt 120 ]; do case "$(systemctl is-system-running 2>/dev/null)" in running|degraded) break;; esac; i=$((i+1)); sleep 1; done`,
		// A new Machine runs cloud-init first; it makes the login user and sshd.
		"if command -v cloud-init >/dev/null 2>&1; then cloud-init status --wait >/dev/null 2>&1 || true; fi",
		"id " + KitchenUser + " >/dev/null 2>&1 || useradd --system --create-home --home-dir " + KitchenHome + " --shell /bin/bash " + KitchenUser,
		"install -d -m 0755 /etc/kitchen",
		"install -d -m 0750 -o " + KitchenUser + " -g " + KitchenUser + " " + KitchenHome + " " + KitchenWorkDir + " " + KitchenDataDir,
		"install -d -m 0700 -o " + KitchenUser + " -g " + KitchenUser + " " + KitchenHome + "/.ssh " + KitchenHome + "/.config " + kitchenSandcastleDir + " " + kitchenIncusDir + " " + kitchenIncusDir + "/servercerts",
		"[ -f " + kitchenSSHKeyPath + " ] || runuser -u " + KitchenUser + " -- ssh-keygen -q -t ed25519 -N '' -C " + KitchenUser + "@" + machine + " -f " + kitchenSSHKeyPath,
	}, "\n")
}

// kitchenGitScript installs git, which the Kitchen runs to keep a Link Box's
// work (#613, ADR-0008 decision 25: KITCHEN_GIT_BIN, /usr/bin/git). A Machine
// that has it already is left as it is, so a deploy or an update that runs it
// again changes nothing.
func kitchenGitScript() string {
	return strings.Join([]string{
		"set -eu",
		"[ -x /usr/bin/git ] && exit 0",
		"command -v apt-get >/dev/null 2>&1 || { echo 'the Kitchen needs git at /usr/bin/git, and this Machine has no apt-get to install it' >&2; exit 1; }",
		"export DEBIAN_FRONTEND=noninteractive",
		"apt-get update -q >/dev/null",
		"apt-get install -y -q --no-install-recommends git >/dev/null",
	}, "\n")
}

func kitchenOwnershipScript() string {
	return strings.Join([]string{
		"set -eu",
		"ln -sfn " + KitchenSandcastlePath + " " + KitchenSCPath,
		"chown -R " + KitchenUser + ":" + KitchenUser + " " + KitchenHome + "/.config " + KitchenHome + "/.ssh",
	}, "\n")
}

// kitchenAppKeyScript generates APP_KEY once. It prints "generated" when it
// did, and nothing on every later run.
func kitchenAppKeyScript(hostname string) string {
	return strings.Join([]string{
		"set -eu",
		"[ -s " + KitchenAppKeyPath + " ] && exit 0",
		"umask 077",
		"key=$(cd " + KitchenWorkDir + " && runuser -u " + KitchenUser + " -- env -i PATH=/usr/bin:/bin APP_ENV=production APP_URL=https://" + hostname + " " + KitchenBinaryPath + " key:generate --show)",
		`[ -n "$key" ] || { echo "kitchen key:generate printed no key" >&2; exit 1; }`,
		"touch " + kitchenRestartPendingPath,
		`printf 'APP_KEY="%s"\n' "$key" > ` + KitchenAppKeyPath + ".new",
		"mv -f " + KitchenAppKeyPath + ".new " + KitchenAppKeyPath,
		"echo generated",
	}, "\n")
}

// kitchenMigrateScript runs the migrations as a transient unit, so they read
// the same environment files, the same way, as the web server will.
// `kitchen migrate --force` applies only what is missing, so every deploy
// runs it.
//
// It is tried up to five times, two seconds apart. The Kitchen opens its
// SQLite database in write-ahead-log mode, and the first process to open a
// database that is not in that mode yet switches it. SQLite refuses the switch
// with "database is locked", without waiting, while another process is inside
// a transaction, and on an update the old web server and queue worker still
// run. Their transactions take milliseconds, so the next try gets through.
func kitchenMigrateScript() string {
	return shellRetrying(kitchenCommandScript("migrate --force"), 5, 2)
}

// shellRetrying is a shell script that runs command until it succeeds, at
// most tries times, pause seconds apart, and fails with the last failure.
func shellRetrying(command string, tries, pause int) string {
	return fmt.Sprintf("n=1; until %s; do [ \"$n\" -lt %d ] || exit 1; n=$((n+1)); sleep %d; done", command, tries, pause)
}

func kitchenCommandScript(command string) string {
	return kitchenCommandScriptWith(command, "")
}

// kitchenCommandScriptWith runs a Kitchen command as the service user with
// the unit's environment. unitOptions are more systemd-run options.
func kitchenCommandScriptWith(command, unitOptions string) string {
	if unitOptions != "" {
		unitOptions = " " + unitOptions
	}
	return "systemctl daemon-reload && systemd-run --quiet --wait --collect --pipe" +
		" -p User=" + KitchenUser + " -p Group=" + KitchenUser +
		" -p WorkingDirectory=" + KitchenWorkDir +
		" -p EnvironmentFile=" + KitchenEnvPath +
		" -p EnvironmentFile=" + KitchenAppKeyPath + unitOptions +
		" " + KitchenBinaryPath + " " + command
}

// kitchenSecretLeftoversCommand lists the repository secrets from before the
// Kitchen stored GitHub's repository id, with what GitHub says about each
// name now and the command that places them (#338). It changes nothing: which
// repository a value was set for is an operator's to say, because GitHub's
// answer for a name cannot tell the repository that left it from an older one
// that was renamed into it. Every deploy and every update prints the listing.
const kitchenSecretLeftoversCommand = "secrets:leftovers"

// kitchenSecretLeftoversIdle is what the command prints when there are none.
const kitchenSecretLeftoversIdle = "No repository secret is left over from before the Kitchen stored GitHub's repository id."

// kitchenSecretLeftoversLog is where the listing's stderr goes on the
// Kitchen's Machine, for the run that did not finish.
const kitchenSecretLeftoversLog = "/var/log/kitchen-secrets-leftovers.log"

// kitchenSecretLeftoversSeconds bounds the listing. It asks GitHub once per
// owner and once per name, and the Kitchen's HTTP client gives up on a
// request after 30 seconds.
const kitchenSecretLeftoversSeconds = 120

// kitchenSecretLeftoversScript runs the listing with a time limit. The unit
// inherits the shell's stderr, so the Kitchen's log lines land in the log file
// and not in the deploy's output.
func kitchenSecretLeftoversScript() string {
	return kitchenCommandScriptWith(kitchenSecretLeftoversCommand, fmt.Sprintf("-p RuntimeMaxSec=%d", kitchenSecretLeftoversSeconds)) +
		" 2>" + kitchenSecretLeftoversLog
}

// kitchenSecretLeftovers runs the listing and returns what it printed, line
// by line, and nothing when no secret is left over. It never fails a deploy:
// the command asks GitHub, and a deploy must not depend on GitHub answering.
func (c TenantCreator) kitchenSecretLeftovers(server applianceExecServer, instance string) []string {
	c.log("list the repository secrets from before GitHub's repository id")
	printed, err := execSidecarCapture(server, instance, kitchenSecretLeftoversScript())
	if err != nil {
		c.log("  " + err.Error())
		return []string{fmt.Sprintf(
			"the Kitchen did not finish `kitchen %s` within %d seconds or failed; its log is %s on the Kitchen's Machine. Run the command there to see which secrets wait.",
			kitchenSecretLeftoversCommand, kitchenSecretLeftoversSeconds, kitchenSecretLeftoversLog)}
	}
	var said []string
	for _, line := range strings.Split(printed, "\n") {
		if line = strings.TrimRight(line, " \t\r"); line != "" && line != kitchenSecretLeftoversIdle {
			c.log("  " + line)
			said = append(said, line)
		}
	}
	return said
}

// kitchenSetupLinkCommand makes the Kitchen print a one-time link that sets
// up its own GitHub App, and nothing when it already has one. The Kitchen
// keeps only a hash of the link's token, so the link exists nowhere but in
// this command's output.
const kitchenSetupLinkCommand = "github-app:setup-link"

// kitchenBoxTokensCommand makes the Kitchen print whether it can give a Box a
// GitHub token: "ready", or "no-app" when it has no GitHub App of its own.
const kitchenBoxTokensCommand = "github-app:box-tokens"

// kitchenHasNoApp reads the answer of kitchenBoxTokensCommand.
func kitchenHasNoApp(output string) bool {
	for _, line := range strings.Split(output, "\n") {
		if strings.TrimSpace(line) == "no-app" {
			return true
		}
	}
	return false
}

// kitchenSetupLink reads the link out of what the command printed. Only a
// link to this Kitchen's own setup page is passed on to the operator.
func kitchenSetupLink(output, hostname string) string {
	prefix := "https://" + hostname + "/setup/github-app?token="
	for _, line := range strings.Split(output, "\n") {
		if line = strings.TrimSpace(line); strings.HasPrefix(line, prefix) && len(line) > len(prefix) {
			return line
		}
	}
	return ""
}

// kitchenRestartScript restarts the units and clears the pending mark, which
// stays when a unit does not come up.
func kitchenRestartScript() string {
	return applianceStartScript(nil, KitchenWebUnit, KitchenQueueUnit, KitchenBakeUnit, KitchenSchedulerTimerUnit) + "\nrm -f " + kitchenRestartPendingPath
}

// kitchenEnsureRunningScript starts what is not running and restarts nothing.
func kitchenEnsureRunningScript() string {
	units := []string{KitchenWebUnit, KitchenQueueUnit, KitchenBakeUnit, KitchenSchedulerTimerUnit}
	lines := []string{"set -e", "systemctl enable --now " + strings.Join(units, " ") + " >/dev/null 2>&1"}
	for _, unit := range units {
		lines = append(lines, "systemctl is-active "+unit+" >/dev/null")
	}
	return strings.Join(lines, "\n")
}

// kitchenHealthScript asks /healthz on the loopback listener and prints the
// answer's body. With APP_ENV=production the Kitchen answers only its own
// host, so the probe sends it. bash's /dev/tcp keeps the probe free of curl,
// which a stock image may lack.
func kitchenHealthScript(hostname string, attempts int) string {
	probe := fmt.Sprintf(`exec 3<>/dev/tcp/127.0.0.1/%d && printf "GET /healthz HTTP/1.0\r\nHost: %s\r\n\r\n" >&3 && cat <&3`, KitchenPort, hostname)
	return strings.Join([]string{
		"i=0",
		fmt.Sprintf("while [ $i -lt %d ]; do", attempts),
		"  out=$(bash -c '" + probe + "' 2>/dev/null || true)",
		`  case "$out" in *'"status":"ok"'*) printf '%s\n' "$out" | tail -n 1; exit 0;; esac`,
		"  i=$((i+1)); sleep 1",
		"done",
		`echo "the Kitchen did not answer /healthz as ` + hostname + `" >&2`,
		"exit 1",
	}, "\n")
}

// kitchenFile is a file a deploy keeps identical on the Machine. restart says
// whether the units must restart when it changes.
type kitchenFile struct {
	applianceFile
	restart bool
}

func kitchenFiles(plan kitchenPlan, settings KitchenSettings, binaries KitchenBinaries) []kitchenFile {
	files := []kitchenFile{
		{applianceFile{KitchenBinaryPath, binaries.Kitchen, 0o755}, true},
		{applianceFile{KitchenSandcastlePath, binaries.SC, 0o755}, false},
		{applianceFile{KitchenEnvPath, []byte(kitchenEnv(plan, settings)), 0o600}, true},
		{applianceFile{"/etc/systemd/system/" + KitchenWebUnit, []byte(kitchenWebUnit()), 0o644}, true},
		{applianceFile{"/etc/systemd/system/" + KitchenQueueUnit, []byte(kitchenQueueUnit()), 0o644}, true},
		{applianceFile{"/etc/systemd/system/" + KitchenBakeUnit, []byte(kitchenBakeUnit()), 0o644}, true},
		{applianceFile{"/etc/systemd/system/" + KitchenSchedulerUnit, []byte(kitchenSchedulerUnit()), 0o644}, true},
		{applianceFile{"/etc/systemd/system/" + KitchenSchedulerTimerUnit, []byte(kitchenSchedulerTimerUnit()), 0o644}, true},
		{applianceFile{kitchenSandcastleDir + "/config.yml", []byte(kitchenSandcastleConfig(plan)), 0o600}, false},
		{applianceFile{kitchenIncusDir + "/config.yml", []byte(kitchenIncusConfig(plan)), 0o600}, false},
	}
	if strings.TrimSpace(plan.ServerCertificate) != "" {
		files = append(files, kitchenFile{applianceFile{kitchenIncusDir + "/servercerts/" + plan.Remote + ".crt", []byte(plan.ServerCertificate), 0o644}, false})
	}
	return files
}

// syncKitchenFiles writes the files whose content on the Machine differs and
// returns their paths. One exec reads every checksum and whether an earlier
// deploy left a restart pending. Before it changes the first file the units
// have loaded, it marks the restart pending on the Machine.
func syncKitchenFiles(server applianceFileServer, instance string, files []kitchenFile, unchanged map[string]string) (changed []string, restart bool, err error) {
	return syncApplianceFiles(server, instance, kitchenRestartPendingPath, files, unchanged)
}

// syncApplianceFiles is syncKitchenFiles for any appliance Machine: pending is
// the file that marks its restart pending. unchanged holds files as the
// caller read them, "" for one that was not there: when one of them differs
// now, someone else changed it meanwhile, such as an overlapping deploy, and
// nothing is written.
func syncApplianceFiles(server applianceFileServer, instance, pending string, files []kitchenFile, unchanged map[string]string) (changed []string, restart bool, err error) {
	paths := make([]string, 0, len(files))
	for _, f := range files {
		paths = append(paths, "'"+f.path+"'")
	}
	out, err := execSidecarCapture(server, instance, "sha256sum "+strings.Join(paths, " ")+" 2>/dev/null; [ ! -e "+pending+" ] || echo restart-pending")
	if err != nil {
		return nil, false, fmt.Errorf("read the files on %s: %w", instance, err)
	}
	have := map[string]string{}
	for _, line := range strings.Split(out, "\n") {
		fields := strings.Fields(line)
		switch {
		case len(fields) == 2:
			have[strings.TrimPrefix(fields[1], "*")] = fields[0]
		case len(fields) == 1 && fields[0] == "restart-pending":
			restart = true
		}
	}
	for path, content := range unchanged {
		read := sha256.Sum256([]byte(content))
		if have[path] != hex.EncodeToString(read[:]) && !(have[path] == "" && content == "") {
			return nil, false, fmt.Errorf("%s on %s changed during this deploy, perhaps by another deploy, and was left as it is: run the deploy again", path, instance)
		}
	}
	for _, f := range files {
		sum := sha256.Sum256(f.content)
		if have[f.path] == hex.EncodeToString(sum[:]) {
			continue
		}
		if f.restart && !restart {
			if err := execSidecar(server, instance, "touch "+pending); err != nil {
				return nil, false, fmt.Errorf("mark the restart of %s pending: %w", instance, err)
			}
			restart = true
		}
		if err := writeApplianceFile(server, instance, f.applianceFile); err != nil {
			return nil, false, fmt.Errorf("write %s: %w", f.path, err)
		}
		changed = append(changed, f.path)
	}
	return changed, restart, nil
}

// setKitchenInstanceConfig sets the given instance config keys and reports whether
// any of them changed.
func setKitchenInstanceConfig(server instanceConfigServer, instance string, values map[string]string) (bool, error) {
	inst, etag, err := server.GetInstance(instance)
	if err != nil {
		return false, fmt.Errorf("read instance %s: %w", instance, err)
	}
	put := inst.Writable()
	if put.Config == nil {
		put.Config = map[string]string{}
	}
	changed := false
	for key, value := range values {
		if put.Config[key] != value {
			put.Config[key] = value
			changed = true
		}
	}
	if !changed {
		return false, nil
	}
	op, err := server.UpdateInstance(instance, put, etag)
	if err != nil {
		return false, fmt.Errorf("update instance %s: %w", instance, err)
	}
	if err := op.Wait(); err != nil {
		return false, fmt.Errorf("wait for instance %s update: %w", instance, err)
	}
	return true, nil
}

// kitchenTrust returns a trust manager on the same Incus connection.
func (c TenantCreator) kitchenTrust() TrustManager {
	switch server := c.Server.(type) {
	case sdkTenantCreateServer:
		return TrustManager{Server: server.inner}
	case TrustServer:
		return TrustManager{Server: server}
	}
	return TrustManager{Remote: c.Remote, ConfigPath: c.ConfigPath}
}

func kitchenUnpublishCommand(project, machine, hostname string) string {
	return "sc tunnel unpublish " + project + ":" + machine + " --hostname " + hostname
}

// refuseSecondKitchen keeps a tenant at one Kitchen and one published
// hostname. A deploy that names another project or Machine than the recorded
// one would leave two Kitchens; a deploy that renames a published Kitchen
// would leave the old Machine Tunnel behind.
func refuseSecondKitchen(psrv TenantResourceServer, plan kitchenPlan) error {
	inst, _, err := psrv.GetInstance(plan.Machine)
	exists := err == nil
	if err != nil && !api.StatusErrorCheck(err, http.StatusNotFound) {
		return fmt.Errorf("get machine %s: %w", plan.Machine, err)
	}
	existing := plan.Existing
	if existing == nil {
		if exists {
			return fmt.Errorf("machine %s in project %s exists and is not the Kitchen of tenant %s; pick another --machine", plan.Machine, plan.ServicesProject, plan.Tenant)
		}
		return nil
	}
	if existing.Project != plan.ServicesProject || existing.Machine != plan.Machine {
		return fmt.Errorf("tenant %s already has a Kitchen, machine %s in project %s, and a tenant has one Kitchen: run `sc-adm kitchen destroy --tenant %s` first, or deploy with --project %s --machine %s",
			plan.Tenant, existing.Machine, existing.Project, plan.Tenant, existing.Project, existing.Machine)
	}
	if existing.Hostname == "" || existing.Hostname == plan.Hostname || !exists {
		return nil
	}
	if slices.Contains(meta.MachineTunnelHostnamesFromConfig(inst.Config), existing.Hostname) {
		return fmt.Errorf("the Kitchen of tenant %s is published as %s: run `%s` first, then deploy with --hostname %s",
			plan.Tenant, existing.Hostname, kitchenUnpublishCommand(existing.Project, existing.Machine, existing.Hostname), plan.Hostname)
	}
	return nil
}

// refuseNetworkOnInternet keeps a Kitchen that lets in everyone who reaches
// it off the public internet (#407): there, network admission would let in
// every GitHub account. The Kitchen cannot tell where it is reached from, so
// the deploy refuses it with --publish, and while the Machine records a
// Machine Tunnel, naming the command that removes the tunnel.
func refuseNetworkOnInternet(psrv TenantResourceServer, plan kitchenPlan, settings KitchenSettings, publish bool) error {
	if !settings.admitsByNetwork() {
		return nil
	}
	if publish {
		return fmt.Errorf("--admission network lets in everyone who reaches the Kitchen, so the Kitchen stays on the tailnet: deploy it without --publish")
	}
	return refuseNetworkWhilePublished(psrv, plan.ServicesProject, plan.Machine)
}

// refuseNetworkWhilePublished refuses network admission while the Kitchen's
// Machine records a Machine Tunnel, and names the command that removes it.
func refuseNetworkWhilePublished(psrv TenantResourceServer, project, machine string) error {
	inst, _, err := psrv.GetInstance(machine)
	if api.StatusErrorCheck(err, http.StatusNotFound) {
		return nil
	}
	if err != nil {
		return fmt.Errorf("get machine %s: %w", machine, err)
	}
	names := meta.MachineTunnelHostnamesFromConfig(inst.Config)
	if len(names) == 0 {
		return nil
	}
	commands := make([]string, 0, len(names))
	for _, name := range names {
		commands = append(commands, "`"+kitchenUnpublishCommand(project, machine, name)+"`")
	}
	return fmt.Errorf("--admission network lets in everyone who reaches the Kitchen, and the Kitchen is published on the public internet as %s: run %s first",
		strings.Join(names, ", "), strings.Join(commands, " and "))
}

// DeployKitchen brings a Kitchen up, or converges an existing one: the Launch
// Project and the services project, the tenant's Kitchen record, the Machine,
// both binaries, the environment and the units, and the Kitchen's own
// credential. Every step checks before it writes, so a second run changes
// nothing, and a run after an interrupted one finishes it.
func (c TenantCreator) DeployKitchen(ctx context.Context, req KitchenDeployRequest) (KitchenDeployResult, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return KitchenDeployResult{}, err
	}
	if req.Binaries == nil {
		return KitchenDeployResult{}, fmt.Errorf("the Kitchen's binaries are required")
	}
	if err := ValidateKitchenOnePassword(req.Settings); err != nil {
		return KitchenDeployResult{}, err
	}
	plan, err := planKitchen(server, req)
	if err != nil {
		return KitchenDeployResult{}, err
	}
	result := KitchenDeployResult{
		Tenant:             plan.Tenant,
		Project:            plan.ServicesProject,
		IncusProject:       plan.ServicesIncusProject,
		Machine:            plan.Machine,
		LaunchProject:      plan.LaunchProject,
		LaunchIncusProject: plan.LaunchIncusProject,
		LaunchPath:         plan.LaunchPath,
		Hostname:           plan.Hostname,
	}
	changed := func(what string) { result.Changed = append(result.Changed, what) }
	psrv := server.UseProject(plan.ServicesIncusProject)
	if err := refuseSecondKitchen(psrv, plan); err != nil {
		return result, err
	}
	if err := refuseNetworkOnInternet(psrv, plan, req.Settings, req.Publish); err != nil {
		return result, err
	}

	for _, project := range []struct{ short, incus string }{
		{plan.LaunchProject, plan.LaunchIncusProject},
		{plan.ServicesProject, plan.ServicesIncusProject},
	} {
		if _, _, err := server.GetProject(project.incus); err == nil {
			continue
		} else if !api.StatusErrorCheck(err, http.StatusNotFound) {
			return result, fmt.Errorf("get project %s: %w", project.incus, err)
		}
		c.log("create project " + project.short + " of tenant " + plan.Tenant)
		if _, err := c.CreateProjectV2(ctx, plan.Prefix, plan.Tenant, project.short); err != nil {
			return result, fmt.Errorf("create project %s: %w", project.short, err)
		}
		result.CreatedProjects = append(result.CreatedProjects, project.short)
		changed("project " + project.short)
	}

	var record KitchenRecord
	if plan.Existing != nil {
		record = *plan.Existing
	}
	record.Project, record.Machine = plan.ServicesProject, plan.Machine
	record.Hostname, record.LaunchProject, record.LaunchPath = plan.Hostname, plan.LaunchProject, plan.LaunchPath
	settings := req.Settings
	keepSignIn := plan.Existing != nil && !settings.namesSignIn()
	if !keepSignIn {
		record.SimulateGitHub = strings.TrimSpace(settings.SimulateGitHubToken) != ""
	}
	save := func(render bool) error {
		return c.storeKitchenRecord(server, plan.Prefix, plan.Tenant, &record, render)
	}
	saveRecord := func() error {
		if plan.Existing != nil && *plan.Existing == record {
			return nil
		}
		if err := save(false); err != nil {
			return err
		}
		changed("Kitchen record")
		return nil
	}
	// A new Kitchen's record is written before the Machine is made, so a
	// deploy that fails later finds its own Machine again on the next run. An
	// existing Kitchen's record, which may name a new hostname, waits until
	// the environment file is read, every refusal is past and the files are
	// written, so a refusal for a file changed meanwhile leaves it too.
	if plan.Existing == nil {
		if err := saveRecord(); err != nil {
			return result, err
		}
	}

	ensured, err := c.EnsureMachineV2(ctx, CreateMachineV2Request{
		IncusProject: plan.ServicesIncusProject,
		Name:         plan.Machine,
		Image:        plan.MachineImage,
	})
	if err != nil {
		return result, err
	}
	if ensured.Created {
		changed("machine " + plan.Machine)
	} else if ensured.Started {
		changed("machine " + plan.Machine + " started")
	}
	instance, _, err := psrv.GetInstance(plan.Machine)
	if err != nil {
		return result, fmt.Errorf("get machine %s: %w", plan.Machine, err)
	}
	result.Architecture = downloadArch(instance.Architecture)
	if result.Architecture == "" {
		return result, fmt.Errorf("machine %s reports the architecture %q, for which there is no Kitchen", plan.Machine, instance.Architecture)
	}
	binaries, err := req.Binaries(result.Architecture)
	if err != nil {
		return result, err
	}
	if len(binaries.Kitchen) == 0 || len(binaries.SC) == 0 {
		return result, fmt.Errorf("the Kitchen binary and the sc binary are both required")
	}

	givenOnePassword := settings.readsOnePassword()
	givenGHCRPull := settings.namesGHCRPull()
	env, err := kitchenEnvOnMachine(psrv, plan.Machine)
	if err != nil {
		return result, err
	}
	current, err := parseKitchenEnv(env, func(key string) bool {
		return slices.Contains(settings.UnsetExtra, key) ||
			slices.ContainsFunc(settings.Extra, func(line KitchenEnvLine) bool { return line.Key == key })
	})
	if err != nil {
		return result, err
	}
	if plan.Existing != nil {
		settings = keepKitchenSettings(kitchenEnvMap(current), settings)
	}
	settings.Extra, result.ExtraEnv = mergeKitchenExtraEnv(current, settings.Extra, settings.UnsetExtra)
	// A kept network admission is known only now, still before the
	// environment file and any Machine Tunnel.
	if err := refuseNetworkOnInternet(psrv, plan, settings, req.Publish); err != nil {
		return result, err
	}
	if settings.admitsByNetwork() {
		result.Admission = "network"
	}
	host, err := c.kitchenHostAddresses(ctx, server)
	if err != nil {
		return result, err
	}
	settings.FetchDeny = mergeKitchenFetchDeny(settings.FetchDeny, host)
	c.reportKitchenFetchDeny(kitchenEnvValues(kitchenEnv(plan, settings))[kitchenFetchDenyEnv])

	c.log("prepare the service user on " + plan.Machine)
	if err := execSidecar(psrv, plan.Machine, kitchenSetupScript(plan.Machine)); err != nil {
		return result, fmt.Errorf("prepare the Kitchen's machine: %w", err)
	}
	c.log("install git on " + plan.Machine)
	if err := execSidecar(psrv, plan.Machine, kitchenGitScript()); err != nil {
		return result, fmt.Errorf("install git on the Kitchen's machine: %w", err)
	}
	// op and the check come before the environment file: a refused token
	// leaves the file, and with it what the Kitchen reads, as it was.
	if settings.readsOnePassword() {
		written, err := c.installKitchenOP(psrv, plan.Machine, result.Architecture, req.OnePasswordCLI)
		if err != nil {
			return result, err
		}
		result.Changed = append(result.Changed, written...)
		vault := strings.TrimSpace(settings.OnePasswordVault)
		if givenOnePassword {
			c.log("check that the 1Password token sees vault " + vault + " and no other")
			if err := checkKitchenOnePasswordVault(psrv, plan.Machine, vault, strings.TrimSpace(settings.OnePasswordToken)); err != nil {
				return result, err
			}
			result.OnePasswordVaultChecked = true
		}
		result.OnePasswordVault = vault
	}
	if strings.TrimSpace(settings.GHCRPullToken) != "" {
		result.GHCRPullUser = strings.TrimSpace(settings.GHCRPullUser)
		result.GHCRPullKept = !givenGHCRPull
	}
	c.log("install the Kitchen, sc, the environment and the units")
	written, restart, err := syncKitchenFiles(psrv, plan.Machine, kitchenFiles(plan, settings, binaries), map[string]string{KitchenEnvPath: env})
	if err != nil {
		return result, err
	}
	if err := saveRecord(); err != nil {
		return result, err
	}
	result.Changed = append(result.Changed, written...)

	certificate, minted, err := c.ensureKitchenCertificate(ctx, psrv, plan, &record, save)
	if err != nil {
		return result, err
	}
	if minted {
		changed("certificate")
	}
	result.Fingerprint = record.Fingerprint
	if err := execSidecar(psrv, plan.Machine, kitchenOwnershipScript()); err != nil {
		return result, fmt.Errorf("set the Kitchen's file ownership: %w", err)
	}

	c.log("scope the Kitchen's certificate to " + plan.LaunchIncusProject)
	trusted, err := c.kitchenTrust().EnsureScopedCertificate(ctx, certificate, plan.CertificateName,
		"Sandcastle Kitchen of tenant "+plan.Tenant, []string{plan.LaunchIncusProject})
	if err != nil {
		return result, err
	}
	if trusted {
		changed("trust " + plan.CertificateName)
	}

	added, err := c.ensureKitchenSSHKey(psrv, plan, &record, save)
	if err != nil {
		return result, err
	}
	if added {
		changed("Kitchen ssh key")
	}

	generated, err := execSidecarCapture(psrv, plan.Machine, kitchenAppKeyScript(plan.Hostname))
	if err != nil {
		return result, fmt.Errorf("generate APP_KEY: %w", err)
	}
	if strings.TrimSpace(generated) != "" {
		changed("APP_KEY")
		restart = true
	}

	c.log("migrate the Kitchen's database")
	if err := execSidecar(psrv, plan.Machine, kitchenMigrateScript()); err != nil {
		return result, fmt.Errorf("kitchen migrate --force: %w", err)
	}
	result.RepositorySecrets = c.kitchenSecretLeftovers(psrv, plan.Machine)
	if restart {
		c.log("restart " + KitchenWebUnit + ", " + KitchenQueueUnit + ", " + KitchenBakeUnit + " and " + KitchenSchedulerTimerUnit)
		if err := execSidecar(psrv, plan.Machine, kitchenRestartScript()); err != nil {
			return result, fmt.Errorf("start the Kitchen's units: %w", err)
		}
		changed(KitchenChangedRestart)
	} else if err := execSidecar(psrv, plan.Machine, kitchenEnsureRunningScript()); err != nil {
		return result, fmt.Errorf("the Kitchen's units are not running: %w", err)
	}

	if version := strings.TrimSpace(binaries.Version); version != "" {
		stamped, err := setKitchenInstanceConfig(psrv, plan.Machine, map[string]string{meta.KeyBinaryVersion: version})
		if err != nil {
			return result, err
		}
		if stamped {
			changed("version " + version)
		}
	}

	c.log("wait for /healthz as " + plan.Hostname)
	if result.Health, err = kitchenHealth(psrv, plan.Machine, plan.Hostname, 60); err != nil {
		return result, err
	}
	if instance, _, err = psrv.GetInstance(plan.Machine); err == nil {
		result.TunnelHostnames = meta.MachineTunnelHostnamesFromConfig(instance.Config)
		result.TunnelPendingHostnames = meta.ParsePublicHostnames(instance.Config[meta.KeyV2MachineTunnelPendingHostnames])
	}
	if strings.TrimSpace(settings.GitHubClientID) == "" && strings.TrimSpace(settings.SimulateGitHubToken) == "" {
		c.log("ask the Kitchen for its GitHub App setup link")
		printed, err := execSidecarCapture(psrv, plan.Machine, kitchenCommandScript(kitchenSetupLinkCommand))
		if err != nil {
			return result, fmt.Errorf("kitchen %s: %w", kitchenSetupLinkCommand, err)
		}
		result.GitHubAppSetupURL = kitchenSetupLink(printed, plan.Hostname)
	}
	if result.GitHubAppSetupURL == "" && strings.TrimSpace(settings.SimulateGitHubToken) == "" {
		c.log("ask the Kitchen whether it can give a Box a GitHub token")
		printed, err := execSidecarCapture(psrv, plan.Machine, kitchenCommandScript(kitchenBoxTokensCommand))
		if err != nil {
			// A Kitchen binary from before the command has none to run. The answer only
			// feeds a warning, so it does not fail a deploy that is otherwise done.
			c.log(fmt.Sprintf("the Kitchen did not say (kitchen %s: %v)", kitchenBoxTokensCommand, err))
		} else {
			result.GitHubAppMissing = kitchenHasNoApp(printed)
		}
	}
	return result, nil
}

// KitchenChangedRestart is the entry of KitchenDeployResult.Changed that says
// the units were restarted.
const KitchenChangedRestart = "restart of the units"

func kitchenHealth(server applianceExecServer, instance, hostname string, attempts int) (string, error) {
	out, err := execSidecarCapture(server, instance, kitchenHealthScript(hostname, attempts))
	if err != nil {
		return "", fmt.Errorf("the Kitchen's /healthz: %w (see journalctl -u %s on the machine)", err, KitchenWebUnit)
	}
	return strings.TrimSpace(out), nil
}

// ensureKitchenCertificate returns the Kitchen's Incus client certificate. The
// pair on the Machine is kept only when it is the recorded one. Anything else
// there is replaced by a new pair, whose fingerprint is recorded before the
// pair reaches the Machine, and the recorded certificate loses its trust
// entry. So the certificate that gets trusted is always one this command
// made, whatever a Machine holds.
func (c TenantCreator) ensureKitchenCertificate(ctx context.Context, psrv applianceFileServer, plan kitchenPlan, record *KitchenRecord, save func(render bool) error) (certificatePEM string, minted bool, err error) {
	onMachine, err := execSidecarCapture(psrv, plan.Machine, "cat "+kitchenClientCertPath+" 2>/dev/null || true")
	if err != nil {
		return "", false, fmt.Errorf("read the Kitchen's certificate: %w", err)
	}
	if record.Fingerprint != "" && strings.Contains(onMachine, "BEGIN CERTIFICATE") {
		if fingerprint, err := certificatePEMFingerprint(onMachine); err == nil && strings.EqualFold(fingerprint, record.Fingerprint) {
			return onMachine, false, nil
		}
	}
	if record.Fingerprint != "" {
		c.log("the Kitchen's machine does not hold the recorded certificate; replace it")
		if _, err := c.kitchenTrust().RemoveKitchenCertificate(ctx, record.Fingerprint, ""); err != nil {
			return "", false, err
		}
	}
	certificate, key, err := localtls.GenerateMemCert(true, false)
	if err != nil {
		return "", false, fmt.Errorf("generate the Kitchen's certificate: %w", err)
	}
	if record.Fingerprint, err = certificatePEMFingerprint(string(certificate)); err != nil {
		return "", false, err
	}
	if err := save(false); err != nil {
		return "", false, err
	}
	for _, f := range []applianceFile{
		{kitchenClientKeyPath, key, 0o600},
		{kitchenClientCertPath, certificate, 0o644},
	} {
		if err := writeApplianceFile(psrv, plan.Machine, f); err != nil {
			return "", false, fmt.Errorf("write %s: %w", f.path, err)
		}
	}
	return string(certificate), true, nil
}

// ensureKitchenSSHKey records the service user's key in the Kitchen record,
// from where every Machine of the tenant authorizes it. That is how the
// Kitchen connects to a Box. The key never joins the tenant's own login keys.
func (c TenantCreator) ensureKitchenSSHKey(psrv applianceExecServer, plan kitchenPlan, record *KitchenRecord, save func(render bool) error) (bool, error) {
	reported, err := execSidecarCapture(psrv, plan.Machine, "cat "+kitchenSSHKeyPath+".pub")
	if err != nil {
		return false, fmt.Errorf("read the Kitchen's SSH key: %w", err)
	}
	public, err := kitchenSSHPublicKey(reported, plan.Machine)
	if err != nil {
		return false, err
	}
	if record.SSHKey == public {
		return false, nil
	}
	record.SSHKey = public
	c.log("authorize the Kitchen's SSH key on the machines of tenant " + plan.Tenant)
	if err := save(true); err != nil {
		return false, fmt.Errorf("authorize the Kitchen's SSH key: %w", err)
	}
	return true, nil
}

// UpdateKitchen is the Kitchen's part of `sc-adm update`: replace both
// binaries, migrate, restart the web server and the queue workers, stamp the
// version. The scheduler's next run picks the new binary up by itself. It
// returns what `kitchen secrets:leftovers` printed, for the operator to read.
func (c TenantCreator) UpdateKitchen(project, instance string, binaries KitchenBinaries) ([]string, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	psrv := server.UseProject(project)
	if _, _, err := psrv.GetInstance(instance); err != nil {
		return nil, fmt.Errorf("kitchen %s/%s: %w", project, instance, err)
	}
	// Before anything is pushed: a failure here must not leave a new binary,
	// which the next restart would run, on a database nothing migrated.
	if err := c.addKitchenFetchDeny(server, psrv, instance); err != nil {
		return nil, fmt.Errorf("kitchen %s/%s: %w", project, instance, err)
	}
	// A Kitchen deployed before Keep (#613) gets git here, before the binary
	// that runs it.
	c.log("install git on " + project + "/" + instance)
	if err := execSidecar(psrv, instance, kitchenGitScript()); err != nil {
		return nil, fmt.Errorf("install git on %s/%s: %w", project, instance, err)
	}
	c.log("push the Kitchen and sc into " + project + "/" + instance)
	for _, f := range []applianceFile{
		{KitchenBinaryPath, binaries.Kitchen, 0o755},
		{KitchenSandcastlePath, binaries.SC, 0o755},
		// A Kitchen deployed before the bake worker gets it here: without it
		// no bake the new binary queues would run.
		{"/etc/systemd/system/" + KitchenBakeUnit, []byte(kitchenBakeUnit()), 0o644},
	} {
		if err := writeApplianceFile(psrv, instance, f); err != nil {
			return nil, fmt.Errorf("push %s into %s/%s: %w", f.path, project, instance, err)
		}
	}
	c.log("migrate the Kitchen's database")
	if err := execSidecar(psrv, instance, kitchenMigrateScript()); err != nil {
		return nil, fmt.Errorf("kitchen migrate --force in %s/%s: %w", project, instance, err)
	}
	leftovers := c.kitchenSecretLeftovers(psrv, instance)
	for _, unit := range []string{KitchenWebUnit, KitchenQueueUnit, KitchenBakeUnit} {
		c.log("restart " + unit + " in " + instance)
		script := restartUnitScript(unit)
		if unit == KitchenBakeUnit {
			script = "systemctl daemon-reload && systemctl enable " + unit + " && " + script
		}
		if err := execSidecar(psrv, instance, script); err != nil {
			return leftovers, fmt.Errorf("restart %s in %s/%s: %w", unit, project, instance, err)
		}
	}
	return leftovers, stampBinaryVersion(psrv, instance, binaries.Version)
}

// KitchenStatus is what `sc-adm kitchen status` reports about one Kitchen.
type KitchenStatus struct {
	Tenant        string `json:"tenant"`
	IncusProject  string `json:"incusProject"`
	Machine       string `json:"machine"`
	State         string `json:"state"`
	Hostname      string `json:"hostname"`
	LaunchPath    string `json:"launchPath"`
	BinaryVersion string `json:"binaryVersion"`
	// SimulateGitHub is true when the Kitchen was deployed with a simulate
	// token: it then signs people in without GitHub.
	SimulateGitHub  bool              `json:"simulateGitHub"`
	Units           map[string]string `json:"units,omitempty"`
	Health          string            `json:"health,omitempty"`
	HealthError     string            `json:"healthError,omitempty"`
	TunnelHostnames []string          `json:"tunnelHostnames,omitempty"`
	// Admission is who the Kitchen lets in, read from its environment:
	// "organization" or "network". Empty when the Machine is not running.
	Admission string `json:"admission,omitempty"`
	// CredentialProjects are the Incus projects the Kitchen's certificate may
	// touch; empty when the certificate is not trusted.
	CredentialProjects []string `json:"credentialProjects"`
}

// kitchenOfTenant resolves a tenant's Kitchen from its record.
func kitchenOfTenant(server TenantCreateServer, installPrefix, tenantName string) (prefix, incusProject string, record KitchenRecord, err error) {
	_, infra, _, err := tenantV2Infra(server, installPrefix, tenantName)
	if err != nil {
		return "", "", KitchenRecord{}, err
	}
	prefix = firstNonEmpty(infra.Config[keyV2Prefix], normalizeInstallPrefix(installPrefix))
	found, err := kitchenRecordFromConfig(infra.Config)
	if err != nil {
		return "", "", KitchenRecord{}, fmt.Errorf("tenant %q: %w", tenantName, err)
	}
	if found == nil {
		return "", "", KitchenRecord{}, fmt.Errorf("tenant %s has no Kitchen", tenantName)
	}
	if incusProject, err = naming.V2ProjectName(prefix, tenantName, found.Project); err != nil {
		return "", "", KitchenRecord{}, err
	}
	return prefix, incusProject, *found, nil
}

// KitchenStatus reads a tenant's Kitchen without changing it.
func (c TenantCreator) KitchenStatus(ctx context.Context, installPrefix, tenantName string) (KitchenStatus, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return KitchenStatus{}, err
	}
	_, project, record, err := kitchenOfTenant(server, installPrefix, tenantName)
	if err != nil {
		return KitchenStatus{}, err
	}
	status := KitchenStatus{
		Tenant:             tenantName,
		IncusProject:       project,
		Machine:            record.Machine,
		State:              "missing",
		Hostname:           record.Hostname,
		LaunchPath:         record.LaunchPath,
		SimulateGitHub:     record.SimulateGitHub,
		CredentialProjects: []string{},
	}
	if status.CredentialProjects, err = c.kitchenTrust().certificateProjects(record.Fingerprint); err != nil {
		return status, err
	}
	psrv := server.UseProject(project)
	inst, _, err := psrv.GetInstance(record.Machine)
	if api.StatusErrorCheck(err, http.StatusNotFound) {
		return status, nil
	}
	if err != nil {
		return status, fmt.Errorf("kitchen %s/%s: %w", project, record.Machine, err)
	}
	status.State = inst.Status
	status.BinaryVersion = inst.Config[meta.KeyBinaryVersion]
	status.TunnelHostnames = meta.MachineTunnelHostnamesFromConfig(inst.Config)
	if inst.StatusCode != api.Running {
		return status, nil
	}
	units := []string{KitchenWebUnit, KitchenQueueUnit, KitchenBakeUnit, KitchenSchedulerTimerUnit}
	out, err := execSidecarCapture(psrv, record.Machine, "systemctl is-active "+strings.Join(units, " ")+" 2>/dev/null || true")
	if err != nil {
		return status, fmt.Errorf("read the Kitchen's units: %w", err)
	}
	states := strings.Fields(out)
	status.Units = map[string]string{}
	for i, unit := range units {
		status.Units[unit] = "unknown"
		if i < len(states) {
			status.Units[unit] = states[i]
		}
	}
	if status.Health, err = kitchenHealth(psrv, record.Machine, status.Hostname, 3); err != nil {
		status.HealthError = err.Error()
	}
	// Status reads what it can: a file it cannot read, or a line it does not
	// know, falls back to the default admission instead of failing.
	env, err := execSidecarCapture(psrv, record.Machine, "cat "+KitchenEnvPath+" 2>/dev/null || true")
	if err != nil {
		return status, fmt.Errorf("read the Kitchen's environment: %w", err)
	}
	status.Admission = orDefaultStr(kitchenEnvValues(env)[kitchenAdmissionEnv], KitchenDefaultAdmission)
	return status, nil
}

// DestroyKitchen removes a tenant's Kitchen: the trust entry of its
// certificate, its Machine, and last its record, with which its SSH key
// leaves the tenant's Machines. The Launch Project and its Boxes stay. A
// Machine that still publishes a Machine Tunnel is refused, because only the
// Auth App can release the hostname.
//
// Everything is found from the record and the record goes last, so a destroy
// that stops midway is finished by running it again. It needs no running
// Machine and reads nothing from it.
func (c TenantCreator) DestroyKitchen(ctx context.Context, installPrefix, tenantName string) error {
	server, err := c.resolveV2Server()
	if err != nil {
		return err
	}
	prefix, project, record, err := kitchenOfTenant(server, installPrefix, tenantName)
	if err != nil {
		return err
	}
	psrv := server.UseProject(project)
	inst, _, err := psrv.GetInstance(record.Machine)
	gone := api.StatusErrorCheck(err, http.StatusNotFound)
	if err != nil && !gone {
		return fmt.Errorf("kitchen %s/%s: %w", project, record.Machine, err)
	}
	if !gone {
		if names := meta.MachineTunnelHostnamesFromConfig(inst.Config); len(names) > 0 {
			commands := make([]string, 0, len(names))
			for _, name := range names {
				commands = append(commands, "`"+kitchenUnpublishCommand(record.Project, record.Machine, name)+"`")
			}
			return fmt.Errorf("the Kitchen still publishes %s; run %s first", strings.Join(names, ", "), strings.Join(commands, " and "))
		}
	}
	c.log("remove the Kitchen's certificate from the trust store")
	if _, err := c.kitchenTrust().RemoveKitchenCertificate(ctx, record.Fingerprint, KitchenCertificateName(prefix, tenantName)); err != nil {
		return err
	}
	if !gone {
		c.log("delete machine " + record.Machine)
		if err := c.MachineLifecycleV2(ctx, project, record.Machine, "delete"); err != nil {
			return err
		}
	}
	c.log("remove the Kitchen's SSH key and record from tenant " + tenantName)
	return c.storeKitchenRecord(server, prefix, tenantName, nil, true)
}

// certificateProjects returns the projects of the trust entry with this
// fingerprint, or none when it is not trusted.
func (m TrustManager) certificateProjects(fingerprint string) ([]string, error) {
	server, err := m.server()
	if err != nil {
		return nil, err
	}
	certificates, err := server.GetCertificates()
	if err != nil {
		return nil, fmt.Errorf("list Incus certificates: %w", err)
	}
	for _, cert := range certificates {
		if fingerprint != "" && strings.EqualFold(cert.Fingerprint, fingerprint) {
			projects := append([]string{}, cert.Projects...)
			sort.Strings(projects)
			return projects, nil
		}
	}
	return []string{}, nil
}

// InstallKitchenTunnel installs the connector of a Machine Tunnel the Auth App
// has provisioned, and records the hostname on the Machine as `sc tunnel
// publish` does. It works over the admin connection, because an operator has
// no restricted Sandcastle remote for the Shared Tenant.
func (c TenantCreator) InstallKitchenTunnel(ctx context.Context, project, instance, hostname, runToken string) error {
	server, err := c.resolveV2Server()
	if err != nil {
		return err
	}
	psrv := server.UseProject(project)
	record := func(pending bool) error {
		inst, _, err := psrv.GetInstance(instance)
		if err != nil {
			return fmt.Errorf("read machine %s: %w", instance, err)
		}
		names := withName(meta.MachineTunnelHostnamesFromConfig(inst.Config), hostname, true)
		pendingNames := withName(meta.ParsePublicHostnames(inst.Config[meta.KeyV2MachineTunnelPendingHostnames]), hostname, pending)
		_, err = setKitchenInstanceConfig(psrv, instance, map[string]string{
			meta.KeyV2MachineTunnelHostnames:        strings.Join(names, ","),
			meta.KeyV2MachineTunnelPendingHostnames: strings.Join(pendingNames, ","),
		})
		return err
	}
	// The pending record comes first: it is the recovery handle if the
	// connector cannot be installed, exactly as in `sc tunnel publish`.
	if err := record(true); err != nil {
		return err
	}
	unit := MachineTunnelUnitName(hostname)
	for _, f := range []applianceFile{
		{"/etc/default/" + unit, []byte("TUNNEL_TOKEN=" + runToken + "\n"), 0o600},
		{"/etc/systemd/system/" + unit + ".service", []byte(MachineTunnelUnit(hostname)), 0o644},
	} {
		if err := writeApplianceFile(psrv, instance, f); err != nil {
			return fmt.Errorf("install the Machine Tunnel connector: %w", err)
		}
	}
	if err := execSidecar(psrv, instance, MachineTunnelStartScript(hostname)); err != nil {
		return fmt.Errorf("start the Machine Tunnel connector: %w", err)
	}
	return record(false)
}

// OpenKitchenPort opens port on the Kitchen's Machine for the tenant sidecar,
// as `sc port open` does (ADR-0037 decision 5): the forwarder passes a request
// only to a port with a file in ports.d. It reports whether it opened it.
func (c TenantCreator) OpenKitchenPort(ctx context.Context, project, instance string, port int) (bool, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return false, err
	}
	out, err := execSidecarCapture(server.UseProject(project), instance, kitchenPortOpenScript(port))
	if err != nil {
		return false, fmt.Errorf("open port %d on the Kitchen's Machine: %w", port, err)
	}
	return strings.TrimSpace(out) == "opened", nil
}

func kitchenPortOpenScript(port int) string {
	dir := sidecarroute.PortsDir
	return fmt.Sprintf(`set -e
dir=%s
if [ ! -d "$dir" ]; then echo "$dir is missing: the Machine has no sidecar forwarder (sc project rerender, then restart it)" >&2; exit 1; fi
[ -e "$dir/%d" ] && exit 0
: > "$dir/%d"
chown --reference="$dir" "$dir/%d"
chmod 0644 "$dir/%d"
echo opened
`, dir, port, port, port, port)
}

func withName(names []string, name string, present bool) []string {
	out := make([]string, 0, len(names)+1)
	for _, existing := range names {
		if existing != name {
			out = append(out, existing)
		}
	}
	if present {
		out = append(out, name)
	}
	sort.Strings(out)
	return out
}

// MachineTunnelUnitName, MachineTunnelUnit and MachineTunnelStartScript are
// the connector of a Machine Tunnel inside its Machine. `sc tunnel publish`
// and the Kitchen's deploy install the same one.
func MachineTunnelUnitName(hostname string) string {
	return "sandcastle-cloudflared-" + strings.ReplaceAll(hostname, ".", "-")
}

func MachineTunnelUnit(hostname string) string {
	return "[Unit]\nDescription=Sandcastle Machine Cloudflare Tunnel (" + hostname + ")\nAfter=network-online.target\n\n[Service]\nEnvironmentFile=/etc/default/" + MachineTunnelUnitName(hostname) + "\nExecStart=/.sc/platform/sbin/cloudflared tunnel --no-autoupdate run\nRestart=on-failure\n\n[Install]\nWantedBy=multi-user.target\n"
}

func MachineTunnelStartScript(hostname string) string {
	return "set -eu; test -x /.sc/platform/sbin/cloudflared; /.sc/platform/sbin/cloudflared --version; systemctl daemon-reload; systemctl enable --now " + MachineTunnelUnitName(hostname) + ".service"
}
