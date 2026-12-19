// Package machineimage turns a Docker-built root filesystem into an Incus system image that boots as a
// Sandcastle Machine (#137, #472): the image metadata with the canonical cloud-init templates, and the
// normalization and inspection of the exported root filesystem.
//
// The templates are those of the stock images:ubuntu/<release>/cloud image, so a Machine from a Docker-built
// image gets its hostname, hosts file and NoCloud seed exactly as a stock Machine does. Without them Incus never
// writes the seed and cloud-init never makes the login user.
package machineimage

import (
	"archive/tar"
	"embed"
	"fmt"
	"io"
	"time"

	"gopkg.in/yaml.v2"
)

// ContractVersion names the packaging contract: the templates, their triggers and the rootfs normalization.
// A change to any of them is a new version.
const ContractVersion = 1

//go:embed templates/*.tpl
var templateFiles embed.FS

// Arch is an Incus architecture name.
type Arch string

const (
	ArchX86_64  Arch = "x86_64"
	ArchAarch64 Arch = "aarch64"
)

// ArchFromDocker maps a Docker (GOARCH) architecture to the Incus one. Only the architectures a Kitchen Box runs
// on are accepted.
func ArchFromDocker(arch string) (Arch, error) {
	switch arch {
	case "amd64":
		return ArchX86_64, nil
	case "arm64":
		return ArchAarch64, nil
	}
	return "", fmt.Errorf("unsupported Docker image architecture %q: a Machine image is amd64 or arm64", arch)
}

// Template is one entry of metadata.yaml's templates: Incus renders File to Path when an event in When happens.
type Template struct {
	Path       string
	File       string
	When       []string
	CreateOnly bool
	Properties map[string]string
}

// The trigger of every canonical template, as in the stock cloud image: rendered when the Machine is created and
// when it is copied, every time (create_only false), so a copy gets its own name and instance-id.
var canonicalWhen = []string{"create", "copy"}

const emptyCloudConfig = "#cloud-config\n{}"

// Templates are the six canonical templates: hostname, hosts and the four NoCloud seed files.
func Templates() []Template {
	seed := "/var/lib/cloud/seed/nocloud-net/"
	return []Template{
		{Path: "/etc/hostname", File: "hostname.tpl", When: canonicalWhen, Properties: map[string]string{}},
		{Path: "/etc/hosts", File: "hosts.tpl", When: canonicalWhen, Properties: map[string]string{}},
		{Path: seed + "meta-data", File: "cloud-init-meta-data.tpl", When: canonicalWhen, Properties: map[string]string{}},
		{Path: seed + "network-config", File: "cloud-init-network-config.tpl", When: canonicalWhen, Properties: map[string]string{}},
		{Path: seed + "user-data", File: "cloud-init-user-data.tpl", When: canonicalWhen, Properties: map[string]string{"default": emptyCloudConfig}},
		{Path: seed + "vendor-data", File: "cloud-init-vendor-data.tpl", When: canonicalWhen, Properties: map[string]string{"default": emptyCloudConfig}},
	}
}

// Metadata is what metadata.tar holds besides the template files.
type Metadata struct {
	Architecture Arch
	Created      time.Time
	Description  string
	OS           string
	Release      string
	Serial       string
	// Templates is Templates() for a Machine image. The empty list reproduces scripts/import-docker-image-to-incus.sh,
	// whose Machines never get a seed: the negative control of the proof.
	Templates []Template
}

type metadataTemplate struct {
	When       []string          `yaml:"when"`
	CreateOnly bool              `yaml:"create_only"`
	Template   string            `yaml:"template"`
	Properties map[string]string `yaml:"properties"`
}

type metadataYAML struct {
	Architecture string                      `yaml:"architecture"`
	CreationDate int64                       `yaml:"creation_date"`
	Properties   map[string]string           `yaml:"properties"`
	Templates    map[string]metadataTemplate `yaml:"templates"`
}

// YAML renders metadata.yaml.
func (m Metadata) YAML() ([]byte, error) {
	doc := metadataYAML{
		Architecture: string(m.Architecture),
		CreationDate: m.Created.Unix(),
		Properties: map[string]string{
			"architecture": string(m.Architecture),
			"description":  m.Description,
			"os":           m.OS,
			"release":      m.Release,
			"serial":       m.Serial,
			"type":         "container",
		},
		Templates: map[string]metadataTemplate{},
	}
	for _, t := range m.Templates {
		doc.Templates[t.Path] = metadataTemplate{When: t.When, CreateOnly: t.CreateOnly, Template: t.File, Properties: t.Properties}
	}
	return yaml.Marshal(doc)
}

// WriteMetadataTar writes the metadata tarball of a split Incus image: metadata.yaml and templates/<file> for
// every template it names.
func WriteMetadataTar(w io.Writer, m Metadata) error {
	switch m.Architecture {
	case ArchX86_64, ArchAarch64:
	default:
		return fmt.Errorf("metadata: unsupported architecture %q", m.Architecture)
	}
	doc, err := m.YAML()
	if err != nil {
		return err
	}
	tw := tar.NewWriter(w)
	file := func(name string, mode int64, body []byte) error {
		if err := tw.WriteHeader(&tar.Header{Name: name, Mode: mode, Size: int64(len(body)), ModTime: m.Created, Typeflag: tar.TypeReg, Format: tar.FormatPAX}); err != nil {
			return err
		}
		_, err := tw.Write(body)
		return err
	}
	if err := file("metadata.yaml", 0o644, doc); err != nil {
		return err
	}
	if len(m.Templates) > 0 {
		if err := tw.WriteHeader(&tar.Header{Name: "templates/", Mode: 0o755, ModTime: m.Created, Typeflag: tar.TypeDir, Format: tar.FormatPAX}); err != nil {
			return err
		}
	}
	for _, t := range m.Templates {
		body, err := templateFiles.ReadFile("templates/" + t.File)
		if err != nil {
			return fmt.Errorf("metadata: template %s: %w", t.File, err)
		}
		if err := file("templates/"+t.File, 0o644, body); err != nil {
			return err
		}
	}
	return tw.Close()
}
