package incusx

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
)

// ImportedImage is what `sc image import` did: the image's full fingerprint, the alias that now points at it, and
// whether the project already held the image, so nothing was uploaded.
type ImportedImage struct {
	Fingerprint string `json:"fingerprint"`
	Alias       string `json:"alias"`
	Reused      bool   `json:"reused"`
}

// SplitImageFingerprint is the fingerprint Incus gives a split image: the SHA-256 of the metadata tarball followed
// by the rootfs.
func SplitImageFingerprint(metadataPath, rootfsPath string) (string, error) {
	h := sha256.New()
	for _, p := range []string{metadataPath, rootfsPath} {
		f, err := os.Open(p)
		if err != nil {
			return "", err
		}
		_, err = io.Copy(h, f)
		f.Close()
		if err != nil {
			return "", fmt.Errorf("read %s: %w", p, err)
		}
	}
	return hex.EncodeToString(h.Sum(nil)), nil
}

// ImportSplitImageV2 imports a split image (metadata tarball and rootfs) privately into the given app project
// and points alias at it, with the caller's own project credential. It converges: an image the project already
// holds under the same fingerprint is reused, not uploaded again, and an existing alias moves to it in one update.
// A nil description keeps a moved alias's description.
func (c TenantCreator) ImportSplitImageV2(incusProject, metadataPath, rootfsPath, alias string, description *string) (ImportedImage, error) {
	server, err := c.resolveV2Server()
	if err != nil {
		return ImportedImage{}, err
	}
	project := server.UseProject(incusProject)
	fingerprint, err := SplitImageFingerprint(metadataPath, rootfsPath)
	if err != nil {
		return ImportedImage{}, err
	}
	out := ImportedImage{Fingerprint: fingerprint, Alias: alias}
	_, _, err = project.GetImage(fingerprint)
	switch {
	case err == nil:
		out.Reused = true
	case api.StatusErrorCheck(err, http.StatusNotFound):
		c.log("uploading image " + fingerprint[:12] + " to " + incusProject)
		if err := uploadSplitImage(project, metadataPath, rootfsPath, description); err != nil {
			// Another import of the same files won the race: the image is there all the same.
			if _, _, gerr := project.GetImage(fingerprint); gerr != nil {
				return ImportedImage{}, fmt.Errorf("import image: %w", err)
			}
			out.Reused = true
		}
	default:
		return ImportedImage{}, fmt.Errorf("look up image %s: %w", fingerprint, err)
	}
	if _, err := setImageAlias(project, alias, fingerprint, description); err != nil {
		return ImportedImage{}, err
	}
	return out, nil
}

func uploadSplitImage(project TenantResourceServer, metadataPath, rootfsPath string, description *string) error {
	meta, err := os.Open(metadataPath)
	if err != nil {
		return err
	}
	defer meta.Close()
	rootfs, err := os.Open(rootfsPath)
	if err != nil {
		return err
	}
	defer rootfs.Close()
	post := api.ImagesPost{ImagePut: api.ImagePut{Public: false}}
	if description != nil && *description != "" {
		post.Properties = map[string]string{"description": *description}
	}
	op, err := project.CreateImage(post, &incus.ImageCreateArgs{
		MetaFile: meta, MetaName: filepath.Base(metadataPath),
		RootfsFile: rootfs, RootfsName: filepath.Base(rootfsPath),
		Type: "container",
	})
	if err != nil {
		return err
	}
	return op.Wait()
}
