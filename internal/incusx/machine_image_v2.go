package incusx

import (
	"context"
	"fmt"
	"net/http"
	"sort"
	"time"

	"github.com/lxc/incus/v6/shared/api"
)

// v2SaveSnapshotName is the transient instance snapshot `sc image save` creates
// so it can publish a running machine without stopping it. It is deleted as soon
// as the image is published.
const v2SaveSnapshotName = "sc-save"

// SavedImage describes a reusable base image a tenant published from one of its
// machines with `sc image save`.
type SavedImage struct {
	Name        string    `json:"name"`
	Fingerprint string    `json:"fingerprint"`
	Size        int64     `json:"size"`
	CreatedAt   time.Time `json:"createdAt"`
	Source      string    `json:"source,omitempty"`
	Description string    `json:"description,omitempty"`
}

// SaveMachineImageV2 snapshots a running v2 machine and publishes the snapshot as
// a reusable local image aliased baseName in the tenant's app project. The
// machine keeps running (we publish a transient snapshot, not the live rootfs),
// and the tenant's shared /home and /workspace custom volumes are excluded — they
// are attached devices, not part of the instance rootfs, so the image is purely
// the installed-software layer. Re-saving the same name replaces the prior image.
func (c TenantCreator) SaveMachineImageV2(ctx context.Context, incusProject, machine, baseName string) (SavedImage, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return SavedImage{}, err
	}
	project := server.UseProject(incusProject)
	if _, _, err := project.GetInstance(machine); err != nil {
		if api.StatusErrorCheck(err, http.StatusNotFound) {
			return SavedImage{}, fmt.Errorf("machine %q not found in project %s", machine, incusProject)
		}
		return SavedImage{}, fmt.Errorf("get machine %s: %w", machine, err)
	}

	// Reuse: drop an existing alias + its image so re-saving a name is idempotent.
	if err := deleteImageByAlias(project, baseName); err != nil {
		return SavedImage{}, err
	}

	c.log("snapshotting " + machine + " for image " + baseName)
	if err := replaceInstanceSnapshot(project, machine, v2SaveSnapshotName); err != nil {
		return SavedImage{}, err
	}
	defer func() {
		if op, derr := project.DeleteInstanceSnapshot(machine, v2SaveSnapshotName); derr == nil {
			_ = op.Wait()
		}
	}()

	c.log("publishing image " + baseName + " from " + machine + "/" + v2SaveSnapshotName)
	op, err := project.CreateImage(api.ImagesPost{
		Filename: baseName,
		Source: &api.ImagesPostSource{
			Type: "snapshot",
			Name: machine + "/" + v2SaveSnapshotName,
		},
		ImagePut: api.ImagePut{
			Public:   false,
			Profiles: []string{"default"},
			Properties: map[string]string{
				"sandcastle.base":   baseName,
				"sandcastle.source": machine,
				"description":       "Sandcastle base image " + baseName + " (from " + machine + ")",
			},
		},
		Aliases: []api.ImageAlias{{Name: baseName}},
	}, nil)
	if err != nil {
		return SavedImage{}, fmt.Errorf("publish image %s: %w", baseName, err)
	}
	if err := op.Wait(); err != nil {
		return SavedImage{}, fmt.Errorf("wait for image %s publish: %w", baseName, err)
	}

	saved := SavedImage{Name: baseName, Source: machine}
	if alias, _, err := project.GetImageAlias(baseName); err == nil {
		saved.Fingerprint = alias.Target
		if img, _, err := project.GetImage(alias.Target); err == nil {
			saved.Size = img.Size
			saved.CreatedAt = img.CreatedAt
			saved.Description = img.Properties["description"]
		}
	}
	return saved, nil
}

// ListImagesV2 returns the tenant's saved base images in the given app project.
// Only aliased images (the ones `sc image save` creates) are surfaced.
func (c TenantCreator) ListImagesV2(incusProject string) ([]SavedImage, error) {
	return c.listImagesV2(incusProject, false)
}

// ListAllImagesV2 returns every image of the given app project, an image without
// an alias too (its Name is empty), so an owner such as the Kitchen can find the
// images it imported by their description and remove those nothing names (#472).
func (c TenantCreator) ListAllImagesV2(incusProject string) ([]SavedImage, error) {
	return c.listImagesV2(incusProject, true)
}

func (c TenantCreator) listImagesV2(incusProject string, unaliased bool) ([]SavedImage, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	project := server.UseProject(incusProject)
	images, err := project.GetImages()
	if err != nil {
		return nil, fmt.Errorf("list images in %s: %w", incusProject, err)
	}
	saved := make([]SavedImage, 0, len(images))
	for _, img := range images {
		if len(img.Aliases) == 0 && !unaliased {
			continue
		}
		name := ""
		if len(img.Aliases) > 0 {
			name = img.Aliases[0].Name
		}
		saved = append(saved, SavedImage{
			Name:        name,
			Fingerprint: img.Fingerprint,
			Size:        img.Size,
			CreatedAt:   img.CreatedAt,
			Source:      img.Properties["sandcastle.source"],
			Description: img.Properties["description"],
		})
	}
	sort.Slice(saved, func(i, j int) bool {
		if saved[i].Name != saved[j].Name {
			return saved[i].Name < saved[j].Name
		}
		return saved[i].Fingerprint < saved[j].Fingerprint
	})
	return saved, nil
}

// DeleteImageV2 removes a saved base image (alias + underlying image) from the
// tenant's app project. A name that is no alias but an image's full fingerprint
// removes that image, with any alias it has.
func (c TenantCreator) DeleteImageV2(incusProject, baseName string) error {
	server, err := c.resolveV2Server()
	if err != nil {
		return err
	}
	project := server.UseProject(incusProject)
	target := ""
	alias, _, err := project.GetImageAlias(baseName)
	switch {
	case err == nil:
		target = alias.Target
		_ = project.DeleteImageAlias(baseName)
	case !api.StatusErrorCheck(err, http.StatusNotFound):
		return fmt.Errorf("look up image %s: %w", baseName, err)
	case isFullFingerprint(baseName):
		if _, _, err := project.GetImage(baseName); err != nil {
			if api.StatusErrorCheck(err, http.StatusNotFound) {
				return fmt.Errorf("image %q not found in project %s", baseName, incusProject)
			}
			return fmt.Errorf("look up image %s: %w", baseName, err)
		}
		target = baseName
	default:
		return fmt.Errorf("image %q not found in project %s", baseName, incusProject)
	}
	op, err := project.DeleteImage(target)
	if err != nil {
		return fmt.Errorf("delete image %s: %w", baseName, err)
	}
	if op == nil {
		return nil
	}
	if err := op.Wait(); err != nil {
		return fmt.Errorf("wait for image %s deletion: %w", baseName, err)
	}
	return nil
}

// isFullFingerprint reports whether name is a whole image fingerprint: 64
// lower-case hex digits, never a prefix that could name another image.
func isFullFingerprint(name string) bool {
	if len(name) != 64 {
		return false
	}
	for _, r := range name {
		if !(r >= '0' && r <= '9' || r >= 'a' && r <= 'f') {
			return false
		}
	}
	return true
}

// ImageAlias is one alias of a project's image store: the image it points at
// and the alias's own description.
type ImageAlias struct {
	Name        string `json:"name"`
	Fingerprint string `json:"fingerprint"`
	Description string `json:"description"`
}

// ListImageAliasesV2 returns every alias in the given app project, sorted by
// name. An image with several aliases appears once per alias.
func (c TenantCreator) ListImageAliasesV2(incusProject string) ([]ImageAlias, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return nil, err
	}
	entries, err := server.UseProject(incusProject).GetImageAliases()
	if err != nil {
		return nil, fmt.Errorf("list image aliases in %s: %w", incusProject, err)
	}
	aliases := make([]ImageAlias, 0, len(entries))
	for _, entry := range entries {
		aliases = append(aliases, ImageAlias{Name: entry.Name, Fingerprint: entry.Target, Description: entry.Description})
	}
	sort.Slice(aliases, func(i, j int) bool { return aliases[i].Name < aliases[j].Name })
	return aliases, nil
}

// DeleteImageAliasV2 removes one alias from the given app project and leaves
// its image and the image's other aliases as they are.
func (c TenantCreator) DeleteImageAliasV2(incusProject, alias string) error {
	server, err := c.resolveV2Server()
	if err != nil {
		return err
	}
	project := server.UseProject(incusProject)
	if _, _, err := project.GetImageAlias(alias); err != nil {
		if api.StatusErrorCheck(err, http.StatusNotFound) {
			return fmt.Errorf("image alias %q not found in project %s", alias, incusProject)
		}
		return fmt.Errorf("look up image alias %s: %w", alias, err)
	}
	if err := project.DeleteImageAlias(alias); err != nil {
		return fmt.Errorf("delete image alias %s: %w", alias, err)
	}
	return nil
}

// SetImageAliasV2 points alias at image in the given app project, creating the
// alias or moving it in one update, so a reader sees the old or the new target
// and never no alias. image is an existing alias name or a fingerprint. A nil
// description keeps a moved alias's description (and leaves a new one empty).
func (c TenantCreator) SetImageAliasV2(incusProject, alias, image string, description *string) (ImageAlias, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return ImageAlias{}, err
	}
	project := server.UseProject(incusProject)
	target, err := resolveImageFingerprint(project, incusProject, image)
	if err != nil {
		return ImageAlias{}, err
	}
	return setImageAlias(project, alias, target, description)
}

// setImageAlias creates alias at target or moves it there in one update; a nil description keeps a moved
// alias's own.
func setImageAlias(project TenantResourceServer, alias, target string, description *string) (ImageAlias, error) {
	current, etag, err := project.GetImageAlias(alias)
	switch {
	case err == nil:
		put := api.ImageAliasesEntryPut{Target: target, Description: current.Description}
		if description != nil {
			put.Description = *description
		}
		if err := project.UpdateImageAlias(alias, put, etag); err != nil {
			return ImageAlias{}, fmt.Errorf("move image alias %s: %w", alias, err)
		}
		return ImageAlias{Name: alias, Fingerprint: target, Description: put.Description}, nil
	case api.StatusErrorCheck(err, http.StatusNotFound):
		entry := api.ImageAliasesEntry{Name: alias, ImageAliasesEntryPut: api.ImageAliasesEntryPut{Target: target}}
		if description != nil {
			entry.Description = *description
		}
		if err := project.CreateImageAlias(api.ImageAliasesPost{ImageAliasesEntry: entry}); err != nil {
			return ImageAlias{}, fmt.Errorf("create image alias %s: %w", alias, err)
		}
		return ImageAlias{Name: alias, Fingerprint: target, Description: entry.Description}, nil
	default:
		return ImageAlias{}, fmt.Errorf("look up image alias %s: %w", alias, err)
	}
}

// resolveImageFingerprint turns an alias name or a fingerprint into the full
// fingerprint of an image in the project. An alias wins over a fingerprint.
func resolveImageFingerprint(project TenantResourceServer, incusProject, image string) (string, error) {
	alias, _, err := project.GetImageAlias(image)
	if err == nil {
		return alias.Target, nil
	}
	if !api.StatusErrorCheck(err, http.StatusNotFound) {
		return "", fmt.Errorf("look up image %s: %w", image, err)
	}
	found, _, err := project.GetImage(image)
	if err != nil {
		if api.StatusErrorCheck(err, http.StatusNotFound) {
			return "", fmt.Errorf("image %q not found in project %s (give an alias name or a fingerprint)", image, incusProject)
		}
		return "", fmt.Errorf("look up image %s: %w", image, err)
	}
	return found.Fingerprint, nil
}

// deleteImageByAlias removes an alias and its image if present; absent is fine.
func deleteImageByAlias(project TenantResourceServer, name string) error {
	alias, _, err := project.GetImageAlias(name)
	if err != nil {
		if api.StatusErrorCheck(err, http.StatusNotFound) {
			return nil
		}
		return fmt.Errorf("look up image %s: %w", name, err)
	}
	_ = project.DeleteImageAlias(name)
	if op, err := project.DeleteImage(alias.Target); err == nil {
		_ = op.Wait()
	}
	return nil
}

// replaceInstanceSnapshot creates a fresh snapshot, deleting any stale one of the
// same name first (a prior save that failed before cleanup).
func replaceInstanceSnapshot(project TenantResourceServer, machine, snapshot string) error {
	if op, err := project.DeleteInstanceSnapshot(machine, snapshot); err == nil {
		_ = op.Wait()
	}
	op, err := project.CreateInstanceSnapshot(machine, api.InstanceSnapshotsPost{Name: snapshot, Stateful: false})
	if err != nil {
		return fmt.Errorf("snapshot %s: %w", machine, err)
	}
	if err := op.Wait(); err != nil {
		return fmt.Errorf("wait for snapshot %s: %w", machine, err)
	}
	return nil
}
