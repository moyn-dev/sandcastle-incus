package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"strings"
	"testing"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/tenant"
)

const (
	fingerprintOld = "1111111111111111111111111111111111111111111111111111111111111111"
	fingerprintNew = "2222222222222222222222222222222222222222222222222222222222222222"
)

type imageAliasServer struct {
	incusx.TenantCreateServer
	store *imageAliasStore
}

func (s imageAliasServer) UseProject(name string) incusx.TenantResourceServer {
	s.store.project = name
	return s.store
}

// imageAliasStore is an image store of one project: images by fingerprint,
// aliases by name. It records whether an alias was ever deleted, which a move
// must never do.
type imageAliasStore struct {
	incusx.TenantResourceServer
	project       string
	images        map[string]bool
	aliases       map[string]api.ImageAliasesEntry
	deletedAlias  bool
	updatedWithET string
	deletedImage  bool
}

func (s *imageAliasStore) GetImageAliases() ([]api.ImageAliasesEntry, error) {
	entries := []api.ImageAliasesEntry{}
	for _, entry := range s.aliases {
		entries = append(entries, entry)
	}
	return entries, nil
}

func (s *imageAliasStore) GetImageAlias(name string) (*api.ImageAliasesEntry, string, error) {
	entry, ok := s.aliases[name]
	if !ok {
		return nil, "", api.StatusErrorf(http.StatusNotFound, "not found")
	}
	return &entry, "etag-" + name, nil
}

func (s *imageAliasStore) GetImage(ref string) (*api.Image, string, error) {
	if !s.images[ref] {
		return nil, "", api.StatusErrorf(http.StatusNotFound, "not found")
	}
	return &api.Image{Fingerprint: ref}, "", nil
}

func (s *imageAliasStore) CreateImageAlias(post api.ImageAliasesPost) error {
	if _, exists := s.aliases[post.Name]; exists {
		return api.StatusErrorf(http.StatusConflict, "exists")
	}
	s.aliases[post.Name] = post.ImageAliasesEntry
	return nil
}

func (s *imageAliasStore) UpdateImageAlias(name string, put api.ImageAliasesEntryPut, etag string) error {
	s.updatedWithET = etag
	s.aliases[name] = api.ImageAliasesEntry{Name: name, ImageAliasesEntryPut: put}
	return nil
}

func (s *imageAliasStore) DeleteImageAlias(name string) error {
	s.deletedAlias = true
	delete(s.aliases, name)
	return nil
}

func (s *imageAliasStore) DeleteImage(string) (incus.Operation, error) {
	s.deletedImage = true
	return nil, nil
}

func newImageAliasStore() *imageAliasStore {
	return &imageAliasStore{
		images: map[string]bool{fingerprintOld: true, fingerprintNew: true},
		aliases: map[string]api.ImageAliasesEntry{
			"kitchen-repo-acme-foo":                 {Name: "kitchen-repo-acme-foo", ImageAliasesEntryPut: api.ImageAliasesEntryPut{Target: fingerprintOld, Description: "kitchen-repo-image build=kitchen-repo-acme-foo-20261214-101500"}},
			"kitchen-repo-acme-foo-20261214-101500": {Name: "kitchen-repo-acme-foo-20261214-101500", ImageAliasesEntryPut: api.ImageAliasesEntryPut{Target: fingerprintOld}},
			"kitchen-repo-acme-foo-20261215-101500": {Name: "kitchen-repo-acme-foo-20261215-101500", ImageAliasesEntryPut: api.ImageAliasesEntryPut{Target: fingerprintNew}},
		},
	}
}

func runImageAlias(t *testing.T, store *imageAliasStore, args ...string) (string, error) {
	t.Helper()
	useLoginHomeForTest(t)
	var stdout, stderr bytes.Buffer
	root := NewRootCommand(commandConfig{
		stdout:        &stdout,
		stderr:        &stderr,
		adminConfig:   scconfig.Admin{Remote: "obelix", Tenant: "acme", Project: "default"},
		tenantStore:   tenant.MemoryStore{Projects: v2TenantProjects("acme", "10.61.0.0/24", "default", "kitchen")},
		tenantCreator: incusx.TenantCreator{Server: imageAliasServer{store: store}},
	})
	root.SetArgs(args)
	err := root.ExecuteContext(context.Background())
	return stdout.String(), err
}

func TestImageAliasListPrintsEveryAliasWithItsFullFingerprintAndDescription(t *testing.T) {
	store := newImageAliasStore()
	out, err := runImageAlias(t, store, "image", "alias", "list", "--project", "kitchen", "--json")
	if err != nil {
		t.Fatal(err)
	}
	var aliases []map[string]string
	if err := json.Unmarshal([]byte(out), &aliases); err != nil {
		t.Fatalf("not JSON: %v\n%s", err, out)
	}
	want := []map[string]string{
		{"name": "kitchen-repo-acme-foo", "fingerprint": fingerprintOld, "description": "kitchen-repo-image build=kitchen-repo-acme-foo-20261214-101500"},
		{"name": "kitchen-repo-acme-foo-20261214-101500", "fingerprint": fingerprintOld, "description": ""},
		{"name": "kitchen-repo-acme-foo-20261215-101500", "fingerprint": fingerprintNew, "description": ""},
	}
	if len(aliases) != len(want) {
		t.Fatalf("aliases = %v, want %v", aliases, want)
	}
	for i := range want {
		for key, value := range want[i] {
			if aliases[i][key] != value {
				t.Fatalf("alias %d %s = %q, want %q (all: %v)", i, key, aliases[i][key], value, aliases)
			}
		}
	}
	if store.project != "sc2-acme-kitchen" {
		t.Fatalf("listed project %q, want the kitchen app project", store.project)
	}

	text, err := runImageAlias(t, store, "image", "alias", "list", "--project", "kitchen")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(text, fingerprintNew) {
		t.Fatalf("text output does not carry the full fingerprint:\n%s", text)
	}
}

func TestImageAliasSetMovesAnAliasInOneUpdate(t *testing.T) {
	store := newImageAliasStore()
	description := "kitchen-repo-image build=kitchen-repo-acme-foo-20261215-101500"
	if _, err := runImageAlias(t, store, "image", "alias", "set", "kitchen-repo-acme-foo", "kitchen-repo-acme-foo-20261215-101500", "--description", description, "--project", "kitchen"); err != nil {
		t.Fatal(err)
	}
	got := store.aliases["kitchen-repo-acme-foo"]
	if got.Target != fingerprintNew || got.Description != description {
		t.Fatalf("alias = %+v, want target %s and description %q", got, fingerprintNew, description)
	}
	if store.deletedAlias {
		t.Fatal("the move deleted an alias, so a reader could have seen none")
	}
	if store.updatedWithET != "etag-kitchen-repo-acme-foo" {
		t.Fatalf("update ETag = %q, want the alias's own", store.updatedWithET)
	}
}

func TestImageAliasSetWithoutDescriptionKeepsAMovedAliassDescription(t *testing.T) {
	store := newImageAliasStore()
	before := store.aliases["kitchen-repo-acme-foo"].Description
	if _, err := runImageAlias(t, store, "image", "alias", "set", "kitchen-repo-acme-foo", fingerprintNew, "--project", "kitchen"); err != nil {
		t.Fatal(err)
	}
	if got := store.aliases["kitchen-repo-acme-foo"]; got.Target != fingerprintNew || got.Description != before {
		t.Fatalf("alias = %+v, want target %s and the old description", got, fingerprintNew)
	}
}

func TestImageAliasSetCreatesAMissingAliasFromAFingerprint(t *testing.T) {
	store := newImageAliasStore()
	out, err := runImageAlias(t, store, "image", "alias", "set", "kitchen-repo-acme-bar", fingerprintNew, "--description", "d", "--project", "kitchen", "--json")
	if err != nil {
		t.Fatal(err)
	}
	if got := store.aliases["kitchen-repo-acme-bar"]; got.Target != fingerprintNew || got.Description != "d" {
		t.Fatalf("alias = %+v", got)
	}
	var printed incusx.ImageAlias
	if err := json.Unmarshal([]byte(out), &printed); err != nil || printed.Fingerprint != fingerprintNew {
		t.Fatalf("printed %q (%v)", out, err)
	}
}

func TestImageAliasSetRefusesAnImageThatDoesNotExist(t *testing.T) {
	store := newImageAliasStore()
	_, err := runImageAlias(t, store, "image", "alias", "set", "kitchen-repo-acme-foo", "kitchen-repo-acme-foo-19990101-000000", "--project", "kitchen")
	if err == nil || !strings.Contains(err.Error(), "not found") {
		t.Fatalf("err = %v, want not found", err)
	}
	if store.aliases["kitchen-repo-acme-foo"].Target != fingerprintOld {
		t.Fatal("a failed set moved the alias")
	}
}

func TestImageAliasRmRemovesTheAliasAndKeepsItsImageAndOtherAliases(t *testing.T) {
	store := newImageAliasStore()
	out, err := runImageAlias(t, store, "image", "alias", "rm", "kitchen-repo-acme-foo-20261214-101500", "--project", "kitchen", "--json")
	if err != nil {
		t.Fatal(err)
	}
	if _, ok := store.aliases["kitchen-repo-acme-foo-20261214-101500"]; ok {
		t.Fatal("the alias is still there")
	}
	if store.deletedImage {
		t.Fatal("rm of an alias deleted its image")
	}
	if got := store.aliases["kitchen-repo-acme-foo"]; got.Target != fingerprintOld {
		t.Fatalf("the image's other alias = %+v, want it kept", got)
	}
	if store.project != "sc2-acme-kitchen" {
		t.Fatalf("removed in project %q, want the kitchen app project", store.project)
	}
	if !strings.Contains(out, `"removed": "kitchen-repo-acme-foo-20261214-101500"`) {
		t.Fatalf("printed %q", out)
	}
}

func TestImageAliasRmRefusesAnAliasThatDoesNotExist(t *testing.T) {
	store := newImageAliasStore()
	_, err := runImageAlias(t, store, "image", "alias", "rm", "kitchen-dockerfile-candidate-0000", "--project", "kitchen")
	if err == nil || !strings.Contains(err.Error(), "not found") {
		t.Fatalf("err = %v, want not found", err)
	}
	if store.deletedAlias {
		t.Fatal("a missing alias was deleted")
	}
}

// GetImages lists the store's images with the aliases that name them.
func (s *imageAliasStore) GetImages() ([]api.Image, error) {
	images := []api.Image{}
	for fingerprint := range s.images {
		image := api.Image{Fingerprint: fingerprint, ImagePut: api.ImagePut{Properties: map[string]string{"description": "d-" + fingerprint[:4]}}}
		for _, entry := range s.aliases {
			if entry.Target == fingerprint {
				image.Aliases = append(image.Aliases, api.ImageAlias{Name: entry.Name})
			}
		}
		images = append(images, image)
	}
	return images, nil
}

func TestImageListAllListsAnImageWithoutAnAliasToo(t *testing.T) {
	const unaliased = "3333333333333333333333333333333333333333333333333333333333333333"
	store := newImageAliasStore()
	store.images[unaliased] = true

	out, err := runImageAlias(t, store, "image", "list", "--project", "kitchen", "--json")
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(out, unaliased) {
		t.Fatalf("plain list shows the unaliased image:\n%s", out)
	}

	out, err = runImageAlias(t, store, "image", "list", "--all", "--project", "kitchen", "--json")
	if err != nil {
		t.Fatal(err)
	}
	var images []incusx.SavedImage
	if err := json.Unmarshal([]byte(out), &images); err != nil {
		t.Fatalf("not JSON: %v\n%s", err, out)
	}
	if len(images) != 3 {
		t.Fatalf("images = %+v, want all three", images)
	}
	if images[0].Name != "" || images[0].Fingerprint != unaliased || images[0].Description != "d-3333" {
		t.Fatalf("first image = %+v, want the unaliased one with its description", images[0])
	}
}

func TestImageRemoveTakesAFullFingerprintButNoPrefix(t *testing.T) {
	store := newImageAliasStore()
	if _, err := runImageAlias(t, store, "image", "rm", fingerprintNew[:12], "--project", "kitchen"); err == nil || store.deletedImage {
		t.Fatalf("a fingerprint prefix removed an image (err %v)", err)
	}
	if _, err := runImageAlias(t, store, "image", "rm", strings.Repeat("4", 64), "--project", "kitchen"); err == nil || store.deletedImage {
		t.Fatalf("an unknown fingerprint removed an image (err %v)", err)
	}
	if _, err := runImageAlias(t, store, "image", "rm", fingerprintNew, "--project", "kitchen"); err != nil {
		t.Fatal(err)
	}
	if !store.deletedImage {
		t.Fatal("the image of the full fingerprint was not removed")
	}
}
