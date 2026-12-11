package incusx

import (
	"bytes"
	"crypto/rand"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"net/http"
	"os"
	"path"
	"path/filepath"
	"strings"

	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
	"github.com/pkg/sftp"
)

var incusStoragePoolRoot = "/var/lib/incus/storage-pools"

func createStorageVolumeFile(inner incus.InstanceServer, projectName string, pool string, volumeType string, volumeName string, filePath string, args incus.InstanceFileArgs) error {
	if handled, err := writeLocalDirStorageVolumeFileIfAvailable(projectName, pool, volumeType, volumeName, filePath, args); handled || err != nil {
		return err
	}
	err := inner.CreateStorageVolumeFile(pool, volumeType, volumeName, filePath, args)
	if err == nil {
		return nil
	}
	if !api.StatusErrorCheck(err, http.StatusNotFound) {
		return err
	}
	if fallbackErr := writeLocalDirStorageVolumeFile(projectName, pool, volumeType, volumeName, filePath, args); fallbackErr != nil {
		return err
	}
	return nil
}

// replaceStorageVolumeFile swaps one file of a custom volume for new content
// and reports whether the swap was atomic: a reader sees the old file or the
// new one, never a part. The volume-file POST that createStorageVolumeFile
// uses truncates and rewrites in place, and a Machine reading the file during
// such a write got an empty or short file (measured in #232). So the content
// goes to a temporary file next to the target and is renamed over it: through
// the volume's SFTP endpoint, or in the local pool directory when the server
// has no such endpoint and this process can reach the directory. The API
// comes first because it is what every reader uses. Without either, the file
// is written in place and the caller is told.
func replaceStorageVolumeFile(inner incus.InstanceServer, projectName string, pool string, volumeName string, filePath string, content []byte, mode int) (bool, error) {
	if inner.HasExtension("custom_volume_sftp") {
		client, err := inner.GetStoragePoolVolumeFileSFTP(pool, "custom", volumeName)
		if err != nil {
			return false, fmt.Errorf("open the SFTP endpoint of volume %s: %w", volumeName, err)
		}
		defer client.Close()
		return true, replaceFileByRename(sftpReplaceFS{client}, path.Clean("/"+filePath), content, os.FileMode(mode))
	}
	if os.Geteuid() == 0 {
		if target, err := localDirStorageVolumePath(projectName, pool, "custom", volumeName, filePath); err == nil {
			return true, replaceFileByRename(localReplaceFS{}, target, content, os.FileMode(mode))
		}
	}
	return false, createStorageVolumeFile(inner, projectName, pool, "custom", volumeName, filePath, incus.InstanceFileArgs{
		Content:   bytes.NewReader(content),
		Type:      "file",
		Mode:      mode,
		WriteMode: "overwrite",
	})
}

// removeStorageVolumeEntry deletes one entry of a custom volume and whatever
// is below it, over the same three routes as replaceStorageVolumeFile. The
// plain file API deletes a file or an empty directory only.
func removeStorageVolumeEntry(inner incus.InstanceServer, projectName string, pool string, volumeName string, filePath string) error {
	if inner.HasExtension("custom_volume_sftp") {
		client, err := inner.GetStoragePoolVolumeFileSFTP(pool, "custom", volumeName)
		if err != nil {
			return fmt.Errorf("open the SFTP endpoint of volume %s: %w", volumeName, err)
		}
		defer client.Close()
		return removeTree(sftpReplaceFS{client}, path.Clean("/"+filePath))
	}
	if os.Geteuid() == 0 {
		if target, err := localDirStorageVolumePath(projectName, pool, "custom", volumeName, filePath); err == nil {
			return os.RemoveAll(target)
		}
	}
	if err := inner.DeleteStorageVolumeFile(pool, "custom", volumeName, filePath); err != nil && !api.StatusErrorCheck(err, http.StatusNotFound) {
		return err
	}
	return nil
}

// replaceFS is the part of a filesystem an atomic replace and a recursive
// delete need. Rename must replace an existing target in one step. Remove
// deletes a file, a symlink (not its target) or an empty directory.
type replaceFS interface {
	Create(name string) (io.WriteCloser, error)
	Chmod(name string, mode os.FileMode) error
	Chown(name string, uid int, gid int) error
	Rename(from string, to string) error
	Remove(name string) error
	ReadDir(name string) ([]string, error)
}

// removeTree deletes name and everything below it. Remove comes first and a
// directory is listed only when that failed, so a symlink is unlinked and
// never followed.
func removeTree(fsys replaceFS, name string) error {
	removeErr := fsys.Remove(name)
	if removeErr == nil || errors.Is(removeErr, fs.ErrNotExist) {
		return nil
	}
	children, err := fsys.ReadDir(name)
	if err != nil {
		return removeErr
	}
	for _, child := range children {
		if err := removeTree(fsys, name+"/"+child); err != nil {
			return err
		}
	}
	return fsys.Remove(name)
}

// replaceAttempts bounds the retries of replaceFileByRename.
const replaceAttempts = 3

// replaceFileByRename writes content to a temporary file in the target's
// directory and renames it over the target. The temporary name is random, so
// two publishers never write the same temporary file, and it starts with a
// dot, which no login user name does.
//
// A publisher deletes every entry of the volume it did not write, and that
// can be the temporary file of a second publisher at work. The second one
// then finds its file gone at chmod, chown or rename, and writes it again.
// The target is safe either way: a rename puts a fully written file in place
// or fails and leaves the target as it was.
func replaceFileByRename(fsys replaceFS, target string, content []byte, mode os.FileMode) error {
	var err error
	for range replaceAttempts {
		if err = replaceFileByRenameOnce(fsys, target, content, mode); !errors.Is(err, fs.ErrNotExist) {
			return err
		}
	}
	return err
}

func replaceFileByRenameOnce(fsys replaceFS, target string, content []byte, mode os.FileMode) (err error) {
	suffix := make([]byte, 6)
	if _, err := rand.Read(suffix); err != nil {
		return err
	}
	dir, base := path.Split(filepath.ToSlash(target))
	temp := dir + "." + base + "." + hex.EncodeToString(suffix) + ".tmp"
	defer func() {
		if err != nil {
			_ = fsys.Remove(temp)
		}
	}()
	file, err := fsys.Create(temp)
	if err != nil {
		return fmt.Errorf("create %s: %w", temp, err)
	}
	if _, err := file.Write(content); err != nil {
		_ = file.Close()
		return fmt.Errorf("write %s: %w", temp, err)
	}
	if err := file.Close(); err != nil {
		return fmt.Errorf("close %s: %w", temp, err)
	}
	// Mode and owner are set before the rename: sshd's StrictModes refuses a
	// key file that is group- or world-writable or owned by a third user.
	if err := fsys.Chmod(temp, mode); err != nil {
		return fmt.Errorf("chmod %s: %w", temp, err)
	}
	if err := fsys.Chown(temp, 0, 0); err != nil {
		return fmt.Errorf("chown %s: %w", temp, err)
	}
	if err := fsys.Rename(temp, target); err != nil {
		return fmt.Errorf("rename %s over %s: %w", temp, target, err)
	}
	return nil
}

type sftpReplaceFS struct{ client *sftp.Client }

func (f sftpReplaceFS) Create(name string) (io.WriteCloser, error) {
	return f.client.OpenFile(name, os.O_WRONLY|os.O_CREATE|os.O_EXCL)
}
func (f sftpReplaceFS) Chmod(name string, mode os.FileMode) error { return f.client.Chmod(name, mode) }
func (f sftpReplaceFS) Chown(name string, uid int, gid int) error {
	return f.client.Chown(name, uid, gid)
}
func (f sftpReplaceFS) Rename(from string, to string) error { return f.client.PosixRename(from, to) }
func (f sftpReplaceFS) Remove(name string) error            { return f.client.Remove(name) }
func (f sftpReplaceFS) ReadDir(name string) ([]string, error) {
	infos, err := f.client.ReadDir(name)
	names := make([]string, 0, len(infos))
	for _, info := range infos {
		names = append(names, info.Name())
	}
	return names, err
}

type localReplaceFS struct{}

func (localReplaceFS) Create(name string) (io.WriteCloser, error) {
	return os.OpenFile(name, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
}
func (localReplaceFS) Chmod(name string, mode os.FileMode) error { return os.Chmod(name, mode) }
func (localReplaceFS) Chown(name string, uid int, gid int) error { return os.Chown(name, uid, gid) }
func (localReplaceFS) Rename(from string, to string) error       { return os.Rename(from, to) }
func (localReplaceFS) Remove(name string) error                  { return os.Remove(name) }
func (localReplaceFS) ReadDir(name string) ([]string, error) {
	entries, err := os.ReadDir(name)
	names := make([]string, 0, len(entries))
	for _, entry := range entries {
		names = append(names, entry.Name())
	}
	return names, err
}

func writeLocalDirStorageVolumeFileIfAvailable(projectName string, pool string, volumeType string, volumeName string, filePath string, args incus.InstanceFileArgs) (bool, error) {
	if os.Geteuid() != 0 {
		return false, nil
	}
	if _, err := localDirStorageVolumePath(projectName, pool, volumeType, volumeName, filePath); err != nil {
		return false, nil
	}
	return true, writeLocalDirStorageVolumeFile(projectName, pool, volumeType, volumeName, filePath, args)
}

func getStorageVolumeFile(inner incus.InstanceServer, projectName string, pool string, volumeType string, volumeName string, filePath string) (io.ReadCloser, *incus.InstanceFileResponse, error) {
	content, response, err := inner.GetStorageVolumeFile(pool, volumeType, volumeName, filePath)
	if err == nil || !api.StatusErrorCheck(err, http.StatusNotFound) {
		return content, response, err
	}
	return readLocalDirStorageVolumeFile(projectName, pool, volumeType, volumeName, filePath)
}

func writeLocalDirStorageVolumeFile(projectName string, pool string, volumeType string, volumeName string, filePath string, args incus.InstanceFileArgs) error {
	target, err := localDirStorageVolumePath(projectName, pool, volumeType, volumeName, filePath)
	if err != nil {
		return err
	}
	if args.Type == "directory" {
		mode := os.FileMode(args.Mode)
		if mode == 0 {
			mode = 0o755
		}
		if err := os.MkdirAll(target, mode); err != nil {
			return err
		}
		_ = os.Chown(target, int(args.UID), int(args.GID))
		return os.Chmod(target, mode)
	}
	if args.Content == nil {
		return fmt.Errorf("storage volume file %s content is nil", filePath)
	}
	if err := os.MkdirAll(filepath.Dir(target), 0o755); err != nil {
		return err
	}
	if _, err := args.Content.Seek(0, io.SeekStart); err != nil {
		return err
	}
	flag := os.O_CREATE | os.O_WRONLY
	if args.WriteMode == "append" {
		flag |= os.O_APPEND
	} else {
		flag |= os.O_TRUNC
	}
	mode := os.FileMode(args.Mode)
	if mode == 0 {
		mode = 0o644
	}
	file, err := os.OpenFile(target, flag, mode)
	if err != nil {
		return err
	}
	if _, err := io.Copy(file, args.Content); err != nil {
		_ = file.Close()
		return err
	}
	if err := file.Close(); err != nil {
		return err
	}
	_ = os.Chown(target, int(args.UID), int(args.GID))
	return os.Chmod(target, mode)
}

func readLocalDirStorageVolumeFile(projectName string, pool string, volumeType string, volumeName string, filePath string) (io.ReadCloser, *incus.InstanceFileResponse, error) {
	target, err := localDirStorageVolumePath(projectName, pool, volumeType, volumeName, filePath)
	if err != nil {
		return nil, nil, err
	}
	file, err := os.Open(target)
	if err != nil {
		return nil, nil, err
	}
	info, err := file.Stat()
	if err != nil {
		_ = file.Close()
		return nil, nil, err
	}
	return file, &incus.InstanceFileResponse{
		Mode: int(info.Mode().Perm()),
		Type: "file",
	}, nil
}

func localDirStorageVolumePath(projectName string, pool string, volumeType string, volumeName string, filePath string) (string, error) {
	if volumeType != "custom" {
		return "", fmt.Errorf("local storage volume file fallback only supports custom volumes, got %q", volumeType)
	}
	for _, part := range strings.Split(filePath, "/") {
		if part == ".." {
			return "", fmt.Errorf("invalid storage volume file path %q", filePath)
		}
	}
	rel := strings.TrimPrefix(path.Clean("/"+filePath), "/")
	if rel == "." || rel == "" || strings.HasPrefix(rel, "../") {
		return "", fmt.Errorf("invalid storage volume file path %q", filePath)
	}
	volumeDir := filepath.Join(incusStoragePoolRoot, pool, "custom", projectName+"_"+volumeName)
	if info, err := os.Stat(volumeDir); err != nil || !info.IsDir() {
		if err == nil {
			err = fmt.Errorf("%s is not a directory", volumeDir)
		}
		return "", err
	}
	return filepath.Join(volumeDir, filepath.FromSlash(rel)), nil
}
