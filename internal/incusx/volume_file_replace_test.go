package incusx

import (
	"errors"
	"io"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
)

// unprivilegedFS is the local filesystem without the chown to root, which a
// test process may not do.
type unprivilegedFS struct{ localReplaceFS }

func (unprivilegedFS) Chown(string, int, int) error { return nil }

// A reader that opens the target at any moment of a replace must get the
// whole old content or the whole new content.
func TestReplaceFileByRenameNeverShowsAPartialFile(t *testing.T) {
	target := filepath.Join(t.TempDir(), "dev")
	contents := [][]byte{[]byte(strings.Repeat("a", 1<<20)), []byte(strings.Repeat("b", 1<<19))}
	if err := os.WriteFile(target, contents[0], 0o644); err != nil {
		t.Fatal(err)
	}
	var stop atomic.Bool
	var readers sync.WaitGroup
	var reads, bad atomic.Int64
	for range 4 {
		readers.Add(1)
		go func() {
			defer readers.Done()
			for !stop.Load() {
				got, err := os.ReadFile(target)
				reads.Add(1)
				if err != nil || !slices.ContainsFunc(contents, func(want []byte) bool { return string(want) == string(got) }) {
					bad.Add(1)
				}
			}
		}()
	}
	for i := range 200 {
		if err := replaceFileByRename(unprivilegedFS{}, target, contents[(i+1)%2], 0o644); err != nil {
			t.Fatal(err)
		}
	}
	stop.Store(true)
	readers.Wait()
	if bad.Load() != 0 {
		t.Fatalf("%d of %d reads saw a missing or partial file", bad.Load(), reads.Load())
	}
	entries, err := os.ReadDir(filepath.Dir(target))
	if err != nil {
		t.Fatal(err)
	}
	if len(entries) != 1 {
		t.Fatalf("temporary files left behind: %v", entries)
	}
	if info, _ := os.Stat(target); info.Mode().Perm() != 0o644 {
		t.Fatalf("mode = %v, want 0644", info.Mode().Perm())
	}
}

// failingFS fails one step of a replace.
type failingFS struct {
	unprivilegedFS
	failOn string
}

func (f failingFS) step(name string) error {
	if f.failOn == name {
		return errors.New(name + " failed")
	}
	return nil
}

func (f failingFS) Create(name string) (io.WriteCloser, error) {
	if err := f.step("create"); err != nil {
		return nil, err
	}
	return f.unprivilegedFS.Create(name)
}

func (f failingFS) Chmod(name string, mode os.FileMode) error {
	if err := f.step("chmod"); err != nil {
		return err
	}
	return f.unprivilegedFS.Chmod(name, mode)
}

func (f failingFS) Chown(string, int, int) error { return f.step("chown") }

func (f failingFS) Rename(from string, to string) error {
	if err := f.step("rename"); err != nil {
		return err
	}
	return f.unprivilegedFS.Rename(from, to)
}

func TestReplaceFileByRenameKeepsTheOldFileWhenAStepFails(t *testing.T) {
	for _, step := range []string{"create", "chmod", "chown", "rename"} {
		t.Run(step, func(t *testing.T) {
			target := filepath.Join(t.TempDir(), "dev")
			if err := os.WriteFile(target, []byte("old"), 0o644); err != nil {
				t.Fatal(err)
			}
			err := replaceFileByRename(failingFS{failOn: step}, target, []byte("new"), 0o644)
			if err == nil || !strings.Contains(err.Error(), step+" failed") {
				t.Fatalf("err = %v, want the %s failure", err, step)
			}
			if got, _ := os.ReadFile(target); string(got) != "old" {
				t.Fatalf("target = %q after a failed replace, want the old content", got)
			}
			if entries, _ := os.ReadDir(filepath.Dir(target)); len(entries) != 1 {
				t.Fatalf("temporary file left behind: %v", entries)
			}
		})
	}
}
