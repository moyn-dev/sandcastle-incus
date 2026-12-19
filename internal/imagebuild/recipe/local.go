package recipe

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"strings"
)

// IgnoreFiles are where Docker looks for a build's ignore rules, in its order: the Dockerfile's own
// <name>.dockerignore, then the context's .dockerignore. The first that exists applies.
func IgnoreFiles(recipe string) [2]string {
	return [2]string{recipe + ".dockerignore", ".dockerignore"}
}

// LocalSpec makes the Spec Kitchen would submit, from a checkout on disk instead of a Git tree: dockerfile is
// the recipe's path from repo, files the selection ([image] files) from the Dockerfile's directory. It does what
// Kitchen does, in the same order: check the names, read the ignore rules, filter, then read only the kept
// files. No directory is walked; a symlink anywhere on a path, or anything but a regular file, is refused.
func LocalSpec(repo, dockerfile string, files []string, platform string) (Spec, FilterResult, error) {
	s := Spec{DockerfilePath: dockerfile, Platform: platform}
	var fr FilterResult
	if fault := PathFault(dockerfile); fault != "" {
		return s, fr, invalid("dockerfile %q %s", dockerfile, fault)
	}
	context := path.Dir(dockerfile)
	at := func(p string) string {
		if context == "." {
			return p
		}
		return context + "/" + p
	}
	recipe := path.Base(dockerfile)
	paths := append([]string{recipe}, files...)
	rules := ""
	for _, name := range IgnoreFiles(recipe) {
		body, _, err := readRegular(repo, at(name), MaxRecipeBytes)
		if errors.Is(err, fs.ErrNotExist) {
			continue
		}
		if err != nil {
			return s, fr, err
		}
		rules = string(body)
		break
	}
	fr, err := Filter(FilterInput{Recipe: recipe, Paths: paths, Rules: rules})
	if err != nil {
		return s, fr, err
	}
	if s.Recipe, _, err = readRegular(repo, dockerfile, MaxRecipeBytes); err != nil {
		return s, fr, err
	}
	s.RecipeVisibleToCopy = fr.RecipeVisibleToCopy
	for _, p := range fr.Kept {
		body, mode, err := readRegular(repo, at(p), MaxContextBytes)
		if err != nil {
			return s, fr, err
		}
		s.Files = append(s.Files, File{Path: p, Mode: mode, Size: int64(len(body)), Bytes: body})
	}
	return s, fr, nil
}

// readRegular reads dir/p when every component is a directory or, last, a regular file: no symlink is followed.
func readRegular(dir, p string, limit int64) ([]byte, string, error) {
	at := dir
	parts := strings.Split(p, "/")
	for i, part := range parts {
		at = filepath.Join(at, part)
		info, err := os.Lstat(at)
		if err != nil {
			return nil, "", err
		}
		last := i == len(parts)-1
		switch {
		case info.Mode()&fs.ModeSymlink != 0:
			return nil, "", invalid("%s goes through the symlink %s", p, strings.Join(parts[:i+1], "/"))
		case !last && !info.IsDir():
			return nil, "", invalid("%s goes through %s, which is not a directory", p, strings.Join(parts[:i+1], "/"))
		case last && !info.Mode().IsRegular():
			return nil, "", invalid("%s is not a regular file", p)
		case last && info.Size() > limit:
			return nil, "", invalid("%s is %d bytes; at most %d are allowed", p, info.Size(), limit)
		case last:
			body, err := os.ReadFile(at)
			if err != nil {
				return nil, "", err
			}
			mode := ModeRegular
			if info.Mode().Perm()&0o100 != 0 {
				mode = ModeExecutable
			}
			return body, mode, nil
		}
	}
	return nil, "", fmt.Errorf("%s: empty path", p)
}
