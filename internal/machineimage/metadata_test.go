package machineimage

import (
	"archive/tar"
	"bytes"
	"errors"
	"io"
	"strings"
	"testing"
	"time"

	"gopkg.in/yaml.v2"
)

func readTar(t *testing.T, b []byte) map[string]string {
	t.Helper()
	out := map[string]string{}
	tr := tar.NewReader(bytes.NewReader(b))
	for {
		hdr, err := tr.Next()
		if errors.Is(err, io.EOF) {
			return out
		}
		if err != nil {
			t.Fatal(err)
		}
		body, _ := io.ReadAll(tr)
		out[hdr.Name] = string(body)
	}
}

func machineMetadata(arch Arch) Metadata {
	return Metadata{Architecture: arch, Created: time.Unix(1797580368, 0), Description: "proof", OS: "ubuntu", Release: "resolute", Serial: "1", Templates: Templates()}
}

// The stock images:ubuntu/26.04/cloud metadata.yaml, templates section, as Incus reads it.
type stockTemplate struct {
	When       []string          `yaml:"when"`
	CreateOnly bool              `yaml:"create_only"`
	Template   string            `yaml:"template"`
	Properties map[string]string `yaml:"properties"`
}

func TestMetadataTarCarriesTheStockTemplatesAndTriggers(t *testing.T) {
	var buf bytes.Buffer
	if err := WriteMetadataTar(&buf, machineMetadata(ArchX86_64)); err != nil {
		t.Fatal(err)
	}
	files := readTar(t, buf.Bytes())
	var doc struct {
		Architecture string                   `yaml:"architecture"`
		CreationDate int64                    `yaml:"creation_date"`
		Properties   map[string]string        `yaml:"properties"`
		Templates    map[string]stockTemplate `yaml:"templates"`
	}
	if err := yaml.Unmarshal([]byte(files["metadata.yaml"]), &doc); err != nil {
		t.Fatalf("metadata.yaml: %v\n%s", err, files["metadata.yaml"])
	}
	if doc.Architecture != "x86_64" || doc.Properties["architecture"] != "x86_64" || doc.CreationDate != 1797580368 {
		t.Fatalf("architecture/date: %+v", doc)
	}
	seed := "/var/lib/cloud/seed/nocloud-net/"
	want := map[string]stockTemplate{
		"/etc/hostname":         {When: []string{"create", "copy"}, Template: "hostname.tpl", Properties: map[string]string{}},
		"/etc/hosts":            {When: []string{"create", "copy"}, Template: "hosts.tpl", Properties: map[string]string{}},
		seed + "meta-data":      {When: []string{"create", "copy"}, Template: "cloud-init-meta-data.tpl", Properties: map[string]string{}},
		seed + "network-config": {When: []string{"create", "copy"}, Template: "cloud-init-network-config.tpl", Properties: map[string]string{}},
		seed + "user-data":      {When: []string{"create", "copy"}, Template: "cloud-init-user-data.tpl", Properties: map[string]string{"default": "#cloud-config\n{}"}},
		seed + "vendor-data":    {When: []string{"create", "copy"}, Template: "cloud-init-vendor-data.tpl", Properties: map[string]string{"default": "#cloud-config\n{}"}},
	}
	if len(doc.Templates) != len(want) {
		t.Fatalf("templates: got %d, want %d: %v", len(doc.Templates), len(want), doc.Templates)
	}
	for p, w := range want {
		g, ok := doc.Templates[p]
		if !ok {
			t.Fatalf("template for %s missing", p)
		}
		if strings.Join(g.When, ",") != "create,copy" || g.CreateOnly || g.Template != w.Template || len(g.Properties) != len(w.Properties) || g.Properties["default"] != w.Properties["default"] {
			t.Errorf("%s: got %+v, want %+v", p, g, w)
		}
		if strings.TrimSpace(files["templates/"+w.Template]) == "" {
			t.Errorf("templates/%s is not in the tarball", w.Template)
		}
	}
}

// The template bodies are what makes a Machine provisioned: its instance-id and hostname come from the instance
// name, and the user-data from the profile's cloud-init.user-data.
func TestTemplateBodiesRenderTheInstanceAndItsCloudInit(t *testing.T) {
	var buf bytes.Buffer
	if err := WriteMetadataTar(&buf, machineMetadata(ArchAarch64)); err != nil {
		t.Fatal(err)
	}
	files := readTar(t, buf.Bytes())
	for file, needles := range map[string][]string{
		"templates/hostname.tpl":                  {"{{ container.name }}"},
		"templates/hosts.tpl":                     {"127.0.1.1\t{{ container.name }}", "127.0.0.1\tlocalhost"},
		"templates/cloud-init-meta-data.tpl":      {"instance-id: {{ container.name }}", "local-hostname: {{ container.name }}"},
		"templates/cloud-init-user-data.tpl":      {`config_get("cloud-init.user-data", properties.default)`, `config_get("user.user-data", properties.default)`},
		"templates/cloud-init-vendor-data.tpl":    {`config_get("cloud-init.vendor-data", properties.default)`},
		"templates/cloud-init-network-config.tpl": {`config_get("cloud-init.network-config", "")`, "eth0", "type: dhcp"},
	} {
		for _, n := range needles {
			if !strings.Contains(files[file], n) {
				t.Errorf("%s lacks %q:\n%s", file, n, files[file])
			}
		}
	}
}

func TestEmptyTemplatesIsTheNegativeControl(t *testing.T) {
	m := machineMetadata(ArchX86_64)
	m.Templates = nil
	var buf bytes.Buffer
	if err := WriteMetadataTar(&buf, m); err != nil {
		t.Fatal(err)
	}
	files := readTar(t, buf.Bytes())
	if len(files) != 1 || !strings.Contains(files["metadata.yaml"], "templates: {}") {
		t.Fatalf("want only metadata.yaml with templates: {}, got %v", files)
	}
}

func TestArchitectureMapping(t *testing.T) {
	for docker, want := range map[string]Arch{"amd64": ArchX86_64, "arm64": ArchAarch64} {
		got, err := ArchFromDocker(docker)
		if err != nil || got != want {
			t.Errorf("%s: got %q, %v; want %q", docker, got, err, want)
		}
	}
	for _, docker := range []string{"arm", "386", "riscv64", "x86_64", ""} {
		if _, err := ArchFromDocker(docker); err == nil {
			t.Errorf("%s: want an error", docker)
		}
	}
	if err := WriteMetadataTar(io.Discard, Metadata{Architecture: "amd64"}); err == nil {
		t.Error("metadata with Docker's name for the architecture: want an error")
	}
}
