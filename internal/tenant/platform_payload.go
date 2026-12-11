package tenant

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"maps"
)

// The per-tenant /.sc shared-scripts volume (spec #127) presents two layers to
// every machine: a platform-managed base and a tenant-owned overlay. Machines
// carry only stable shims at the fixed OS paths; the shims source the payload
// from these mount points, platform first, local second.
const (
	SCPlatformPath = "/.sc/platform"
	SCLocalPath    = "/.sc/local"
)

// SCKeysPath is where every Machine mounts the Tenant Authorized Keys volume.
// It holds one key file named after the login user (ADR-0034).
const SCKeysPath = "/.sc/keys"

// PlatformPayloadFile is one file of the /.sc/platform payload. Path is
// relative to SCPlatformPath.
type PlatformPayloadFile struct {
	Path    string `json:"path"`
	Mode    int    `json:"mode"`
	Content string `json:"content"`
}

// PlatformPayloadVersionFile is the payload's version marker: a file inside
// /.sc/platform whose content is the payload version, so any machine (and the
// central updater) can tell which payload a tenant is running.
const PlatformPayloadVersionFile = "VERSION"

// Payload script paths (relative to SCPlatformPath). These are the exact paths
// the baked shims source — the shim↔payload contract test keeps the two sides
// in agreement, so a shim can never point at a script the payload doesn't ship.
const (
	SCPayloadSSHRCPath      = "ssh/sshrc"
	SCPayloadShellRCPath    = "shell/rc.sh"
	SCPayloadGeneralizePath = "sbin/machine-generalize"
	SCPayloadCaddySetupPath = "sbin/caddy-setup"
	// SCPayloadCaddyPath is the Caddy execution launcher used by the Machine
	// service and by caddy-setup validation/reloads.
	SCPayloadCaddyPath = "sbin/caddy"
	// SCPayloadCloudflaredPath is the Machine Tunnel connector launcher.  Its
	// stable path lets systemd units follow centrally-synced platform behavior
	// rather than carrying a private /usr/local binary per Machine.
	SCPayloadCloudflaredPath = "sbin/cloudflared"
	// SCPayloadInstallAgenticPath is the user-facing `install-agentic.sh`:
	// installs mise for the calling user and, through it, herdr, claude and
	// codex, plus herdr's config and agent integrations. Lives under bin/
	// (on every machine's PATH via the shell rc).
	SCPayloadInstallAgenticPath = "bin/install-agentic.sh"
	// SCPayloadHerdrConfigPath is the default herdr config install-agentic.sh
	// copies to ~/.config/herdr/config.toml when the user has none.
	SCPayloadHerdrConfigPath = "etc/herdr/config.toml"
)

// PlatformPayload returns the versioned /.sc/platform payload: every platform
// script as a file set plus the payload version. The content comes from the
// same shared constants the agent-forwarding work established (one source of
// truth), so the payload, the profile-era scripts, and the `sc fix` backfill
// can never drift apart.
//
// The version is derived from the file contents, so it is stable for a given
// payload and changes exactly when the payload does. The VERSION marker file
// is part of the returned set.
func PlatformPayload() ([]PlatformPayloadFile, string) {
	files := []PlatformPayloadFile{
		{Path: SCPayloadSSHRCPath, Mode: 0o755, Content: sshAgentRepublishScript},
		{Path: SCPayloadShellRCPath, Mode: 0o644, Content: sshAgentConsumeSnippet + scratchCacheSnippet},
		{Path: SCPayloadGeneralizePath, Mode: 0o755, Content: machineGeneralizeScript},
		{Path: SCPayloadCaddySetupPath, Mode: 0o755, Content: caddyIngressSetupScript},
		{Path: SCPayloadCaddyPath, Mode: 0o755, Content: caddyPlatformLauncher},
		{Path: SCPayloadCloudflaredPath, Mode: 0o755, Content: cloudflaredPlatformLauncher},
		{Path: SCPayloadInstallAgenticPath, Mode: 0o755, Content: installAgenticScript},
		{Path: SCPayloadHerdrConfigPath, Mode: 0o644, Content: herdrConfigTOML},
		{Path: SCPayloadForwarderSetupPath, Mode: 0o755, Content: forwarderSetupScript},
		{Path: SCPayloadForwarderCaddyfilePath, Mode: 0o644, Content: forwarderCaddyfileContent},
		{Path: SCPayloadForwarderUnitPath, Mode: 0o644, Content: forwarderUnit},
		{Path: SCPayloadSCPortPath, Mode: 0o755, Content: scPortScript},
		{Path: SCPayloadPublishPortSkillPath, Mode: 0o644, Content: publishPortSkill},
	}
	version := platformPayloadVersion(files)
	files = append(files, PlatformPayloadFile{Path: PlatformPayloadVersionFile, Mode: 0o644, Content: version + "\n"})
	return files, version
}

// platformPayloadVersion hashes the payload's (path, mode, content) tuples in
// order. Content-derived: two binaries shipping identical scripts agree on the
// version; any script change (or an older binary re-run for rollback) yields
// its own version, making drift detectable and rollback a plain re-sync.
func platformPayloadVersion(files []PlatformPayloadFile) string {
	h := sha256.New()
	for _, f := range files {
		fmt.Fprintf(h, "%s\x00%o\x00%s\x00", f.Path, f.Mode, f.Content)
	}
	return "sc-payload-" + hex.EncodeToString(h.Sum(nil))[:16]
}

// PlatformPayloadVersion returns the version of the payload built into this
// binary — what a central sync would write.
func PlatformPayloadVersion() string {
	_, version := PlatformPayload()
	return version
}

// SCShimMarker is the grep sentinel identifying an installed /.sc shim — the
// profile, the `sc fix` backfill/check scripts, and the fleet script share it,
// so idempotent installs can detect an already-shimmed rc file.
const SCShimMarker = "Sandcastle /.sc shim"

// scShimSourceLines renders the load-bearing shim body for one payload script:
// source the platform layer first, then the tenant's local overlay, each
// guarded with `[ -r … ] &&` so an unmounted /.sc or missing payload is a
// clean no-op — the feature is simply absent, never a shell/SSH lockout.
func scShimSourceLines(relPath string) string {
	platform := SCPlatformPath + "/" + relPath
	local := SCLocalPath + "/" + relPath
	return "[ -r " + platform + " ] && . " + platform + "\n" +
		"[ -r " + local + " ] && . " + local + "\n" +
		"true\n"
}

// SCSSHRCShim is the stable /etc/ssh/sshrc baked into every machine. sshd runs
// it at session start; the agent-forwarding republish logic it used to carry
// inline now lives in the platform payload on /.sc, so a payload update
// reaches every machine without touching cloud-init or the machine itself.
// Content-stable: payload changes never require re-baking this file.
var SCSSHRCShim = "#!/bin/sh\n" +
	"# " + SCShimMarker + " (stable) — the logic lives on the /.sc volume (ADR-0022).\n" +
	scShimSourceLines(SCPayloadSSHRCPath)

// SCShellRCShim is the stable block appended to /etc/zsh/zshrc and
// /etc/bash.bashrc (both interactive-startup files, so a herdr/tmux pane picks
// it up whichever shell it runs).
var SCShellRCShim = "# " + SCShimMarker + " (stable) — shell setup lives on the /.sc volume (ADR-0022).\n" +
	scShimSourceLines(SCPayloadShellRCPath)

// scBootShim renders the stable shim for a boot-time payload consumer (a
// cloud-init runcmd target under /usr/local/sbin). Unlike the shell-rc shims,
// boot consumers can race the volume mount — a VM's virtiofs share comes up
// via the incus agent and may lag early cloud-init — so the shim waits briefly
// for the payload before the usual fail-safe no-op. Only the platform layer is
// sourced: boot scripts are platform-managed; tenant customization belongs in
// the shell/rc overlay, not machine bring-up.
func scBootShim(relPath string) string {
	platform := SCPlatformPath + "/" + relPath
	return "#!/bin/sh\n" +
		"# " + SCShimMarker + " (stable) — the logic lives on the /.sc volume (ADR-0022).\n" +
		"# Boot-time consumer: wait briefly for the volume mount, then fail safe.\n" +
		"i=0\n" +
		"while [ ! -r " + platform + " ] && [ \"$i\" -lt 30 ]; do i=$((i+1)); sleep 1; done\n" +
		"[ -r " + platform + " ] && . " + platform + "\n" +
		"true\n"
}

// SCGeneralizeShim / SCCaddySetupShim are the stable bodies baked at
// /usr/local/sbin/sandcastle-generalize and /usr/local/sbin/sandcastle-caddy-setup
// (the cloud-init runcmd targets). The scripts they used to carry inline now
// ship as platform-payload entries, so fixing machine bring-up no longer means
// re-baking cloud-init.
var (
	SCGeneralizeShim = scBootShim(SCPayloadGeneralizePath)
	SCCaddySetupShim = scBootShim(SCPayloadCaddySetupPath)
)

// SCVolume describes one layer of the /.sc shared-scripts volume as plan data:
// the custom volume, the default-profile disk device attaching it, its
// in-machine mount path, and whether machines mount it read-only (the platform
// layer) or read-write (the tenant-owned local layer).
type SCVolume struct {
	Volume     string `json:"volume"`
	DeviceName string `json:"deviceName"`
	Path       string `json:"path"`
	ReadOnly   bool   `json:"readOnly"`
	// CreateArgs is what Incus is told when the volume is first created. It
	// stays out of plan JSON: nothing reads it back off a plan.
	CreateArgs SCVolumeCreateArgs `json:"-"`
	// Creator is who may create the volume when it is missing and attach its
	// device.
	Creator SCVolumeCreator `json:"-"`
}

// SCVolumeCreator names who creates a missing /.sc volume and attaches its
// device. A project delete removes the volumes its own release knows, and
// Incus refuses to delete a project that still holds one. A tenant's CLI can
// be newer than the Auth App that deletes its projects, so a volume that is
// newer than some Auth App in use must not be created from that CLI.
type SCVolumeCreator string

const (
	// SCVolumeAnyCertificate: every path that reaches the app project, the
	// tenant's restricted certificate included (`sc fix`, `sc payload-sync`,
	// `sc update`).
	SCVolumeAnyCertificate SCVolumeCreator = "any-certificate"
	// SCVolumeFactHolder: only the admin CLI and the Auth App, in the profile
	// render and the key publication. Both delete the volume, and the Auth
	// App that creates it is the one that later deletes the project.
	SCVolumeFactHolder SCVolumeCreator = "fact-holder"
)

// V2SCVolumesFor is the part of V2SCVolumes the creator may create and
// attach. A fact holder gets every volume.
func V2SCVolumesFor(creator SCVolumeCreator) []SCVolume {
	var volumes []SCVolume
	for _, v := range V2SCVolumes() {
		if creator == SCVolumeFactHolder || v.Creator == creator {
			volumes = append(volumes, v)
		}
	}
	return volumes
}

// SCVolumeCreateArgs is the description and the host-independent config a
// /.sc volume is created with. Incus applies initial.* only at creation, so an
// existing volume keeps whatever it was created with.
type SCVolumeCreateArgs struct {
	Description string
	Config      map[string]string
}

// CreateConfig is the volume's create config on a host. security.shifted is
// a fact of the host (kernel idmapped-mount support), not of the volume, so
// the caller passes it.
func (v SCVolume) CreateConfig(shifted bool) map[string]string {
	config := maps.Clone(v.CreateArgs.Config)
	if config == nil {
		config = map[string]string{}
	}
	if shifted {
		config["security.shifted"] = "true"
	}
	return config
}

// V2SCVolumes is the /.sc volume set every v2 app project carries. The
// external contract is the paths and their writability: /.sc/platform
// read-only to the tenant's machines and /.sc/local read-write (spec #127),
// /.sc/keys read-only (ADR-0034) — for containers and virtual machines alike.
// RO/RW is enforced where machines mount the layer (the disk device),
// matching how /workspace is shared.
func V2SCVolumes() []SCVolume {
	return []SCVolume{
		{
			Volume: V2SCPlatformVolumeName, DeviceName: "sc-platform", Path: SCPlatformPath, ReadOnly: true,
			Creator: SCVolumeAnyCertificate,
			// Incus's default custom-volume root is 0711 (traversable, not
			// listable): `ls /.sc/platform` failed for the login user while
			// sourcing and PATH lookups worked. Make it a plain 0755 tree.
			CreateArgs: SCVolumeCreateArgs{
				Description: "Shared /.sc/platform scripts (Sandcastle v2)",
				Config:      map[string]string{"initial.mode": "0755"},
			},
		},
		{
			Volume: V2SCLocalVolumeName, DeviceName: "sc-local", Path: SCLocalPath, ReadOnly: false,
			Creator: SCVolumeAnyCertificate,
			// Tenant-writable from machines, like /workspace: owned by the
			// UID-2000 login user.
			CreateArgs: SCVolumeCreateArgs{
				Description: "Shared /.sc/local scripts (Sandcastle v2)",
				Config:      map[string]string{"initial.uid": "2000", "initial.gid": "2000", "initial.mode": "0775"},
			},
		},
		{
			Volume: V2SCKeysVolumeName, DeviceName: "sc-keys", Path: SCKeysPath, ReadOnly: true,
			Creator: SCVolumeFactHolder,
			// Root-owned and not group- or world-writable, the whole way up:
			// sshd's StrictModes checks the key file and every parent
			// directory (ADR-0034).
			CreateArgs: SCVolumeCreateArgs{
				Description: "Tenant Authorized Keys at /.sc/keys (Sandcastle v2)",
				Config:      map[string]string{"initial.mode": "0755"},
			},
		},
	}
}

// V2DurableVolumes is every custom volume an app project carries for its
// lifetime: /home, /workspace and the /.sc layers. A project delete must
// remove each one, or Incus refuses with "Only empty projects can be removed".
func V2DurableVolumes() []string {
	names := []string{V2HomeVolumeName, V2WorkspaceVolumeName}
	for _, v := range V2SCVolumes() {
		names = append(names, v.Volume)
	}
	return names
}

// Device renders the layer's Incus disk-device descriptor for a storage pool —
// the one shape both the profile renderer and the legacy onboarding attach.
func (v SCVolume) Device(pool string) map[string]string {
	device := map[string]string{"type": "disk", "pool": pool, "source": v.Volume, "path": v.Path}
	if v.ReadOnly {
		device["readonly"] = "true"
	}
	return device
}
