package incusx

import (
	"bytes"
	"io"
	"net/http"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
)

type fakeStoredFile struct {
	content []byte
	mode    int
	uid     int64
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
	file, ok := f.files[volume+path]
	if _, volumeExists := f.volumes[volume]; !ok || !volumeExists {
		return nil, nil, api.StatusErrorf(http.StatusNotFound, "file not found")
	}
	return io.NopCloser(bytes.NewReader(file.content)), &incus.InstanceFileResponse{Mode: file.mode, UID: file.uid, Type: "file"}, nil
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
	f.replaced = append(f.replaced, volume+path)
	f.files[volume+path] = fakeStoredFile{content: bytes.Clone(content), mode: mode}
	return !f.inPlace, nil
}
