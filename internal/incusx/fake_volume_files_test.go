package incusx

import (
	"bytes"
	"errors"
	"io"
	"net/http"
	"strings"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
)

type fakeStoredFile struct {
	content []byte
	mode    int
	uid     int64
	// kind is the entry's type as Incus reports it; "" is a regular file.
	kind string
}

// fakeVolumeFiles is one project's custom volumes and the files on them. A
// file is keyed by "<volume><path>", as in "sc-keys/dev".
type fakeVolumeFiles struct {
	volumes map[string]api.StorageVolumesPost
	files   map[string]fakeStoredFile
	// replaced lists every ReplaceStorageVolumeFile target, in order.
	replaced []string
	// inPlace makes a replace report that it could not rename.
	inPlace    bool
	replaceErr error
	// onReplace runs after a file was replaced.
	onReplace func()
	// removed lists every RemoveStorageVolumeEntry target, in order.
	removed   []string
	removeErr error
	// listErr fails the listing of a volume's root.
	listErr error
}

func newFakeVolumeFiles() *fakeVolumeFiles {
	return &fakeVolumeFiles{volumes: map[string]api.StorageVolumesPost{}, files: map[string]fakeStoredFile{}}
}

func (f *fakeVolumeFiles) getVolume(name string) (*api.StorageVolume, string, error) {
	post, ok := f.volumes[name]
	if !ok {
		return nil, "", api.StatusErrorf(http.StatusNotFound, "Storage volume not found")
	}
	return &api.StorageVolume{Name: name, Type: post.Type, StorageVolumePut: post.StorageVolumePut}, "etag", nil
}

func (f *fakeVolumeFiles) createVolume(post api.StorageVolumesPost) error {
	f.volumes[post.Name] = post
	return nil
}

func (f *fakeVolumeFiles) getFile(volume string, path string) (io.ReadCloser, *incus.InstanceFileResponse, error) {
	_, volumeExists := f.volumes[volume]
	if path == "/" && volumeExists {
		if f.listErr != nil {
			return nil, nil, f.listErr
		}
		entries := []string{}
		for key := range f.files {
			if name, ok := strings.CutPrefix(key, volume+"/"); ok {
				entries = append(entries, name)
			}
		}
		return nil, &incus.InstanceFileResponse{Mode: 0o755, Type: "directory", Entries: entries}, nil
	}
	file, ok := f.files[volume+path]
	if !ok || !volumeExists {
		return nil, nil, api.StatusErrorf(http.StatusNotFound, "file not found")
	}
	if file.kind != "" {
		return nil, &incus.InstanceFileResponse{Mode: file.mode, UID: file.uid, Type: file.kind}, nil
	}
	return io.NopCloser(bytes.NewReader(file.content)), &incus.InstanceFileResponse{Mode: file.mode, UID: file.uid, Type: "file"}, nil
}

func (f *fakeVolumeFiles) removeEntry(volume string, path string) error {
	if f.removeErr != nil {
		return f.removeErr
	}
	f.removed = append(f.removed, volume+path)
	delete(f.files, volume+path)
	return nil
}

func (f *fakeVolumeFiles) createFile(volume string, path string, args incus.InstanceFileArgs) error {
	if args.Type == "directory" {
		return nil
	}
	content, err := io.ReadAll(args.Content)
	if err != nil {
		return err
	}
	f.files[volume+path] = fakeStoredFile{content: content, mode: args.Mode}
	return nil
}

func (f *fakeVolumeFiles) replaceFile(volume string, path string, content []byte, mode int) (bool, error) {
	if f.replaceErr != nil {
		return false, f.replaceErr
	}
	if _, ok := f.volumes[volume]; !ok {
		return false, api.StatusErrorf(http.StatusNotFound, "Storage volume not found")
	}
	if f.files[volume+path].kind == "directory" {
		return false, errors.New("rename over a directory: is a directory")
	}
	f.replaced = append(f.replaced, volume+path)
	f.files[volume+path] = fakeStoredFile{content: bytes.Clone(content), mode: mode}
	if f.onReplace != nil {
		f.onReplace()
	}
	return !f.inPlace, nil
}
