// Command releasetool is the Go half of scripts/kitchen-base.sh, which runs it with go run: the parts of a Kitchen
// base release that read or write OCI layouts and the release formats, so that they have one implementation with
// the loader in sc-adm. It never talks to a registry and holds no credential.
//
//	releasetool input-key -dir images/kitchen-base -platform linux/amd64
//	releasetool upstream -dir images/kitchen-base -platform linux/amd64
//	releasetool pack -version 1 -platform linux/amd64 -dir images/kitchen-base -upstream-diffids FILE -out DIR < docker-save.tar
//	releasetool check -release DIR/<name>.json
//	releasetool approve [-prev LIST] -out LIST RELEASE.json...
package main

import (
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"path/filepath"

	"github.com/moyn-dev/sandcastle-incus/internal/kitchenbase"
	"github.com/moyn-dev/sandcastle-incus/internal/machineimage"
)

func main() {
	if len(os.Args) < 2 {
		die(errors.New("usage: releasetool input-key|upstream|pack|check|approve ..."))
	}
	fs := flag.NewFlagSet(os.Args[1], flag.ExitOnError)
	dir := fs.String("dir", "", "images/kitchen-base")
	platform := fs.String("platform", "", "linux/amd64 or linux/arm64")
	version := fs.String("version", "", "the release version, a positive integer")
	diffIDs := fs.String("upstream-diffids", "", "a JSON array: the upstream image's layer diff IDs")
	out := fs.String("out", "", "output directory (pack) or file (approve)")
	release := fs.String("release", "", "a release JSON")
	prev := fs.String("prev", "", "the approval list before this one")
	check(fs.Parse(os.Args[2:]))

	switch os.Args[1] {
	case "input-key":
		key, err := kitchenbase.InputKey(*dir, parsePlatform(*platform))
		check(err)
		fmt.Println(key)
	case "upstream":
		ref, err := kitchenbase.Upstream(*dir, parsePlatform(*platform))
		check(err)
		fmt.Println(ref)
	case "pack":
		pack(*version, parsePlatform(*platform), *dir, *diffIDs, *out)
	case "check":
		checkRelease(*release)
	case "approve":
		approve(*prev, *out, fs.Args())
	default:
		die(fmt.Errorf("unknown command %q", os.Args[1]))
	}
}

// pack turns `docker save` of the built base on stdin into DIR/<name>.oci.tar and DIR/<name>.json, after the
// content checks. Only a release that passed them reaches DIR, the artifact before its JSON.
func pack(version string, p kitchenbase.Platform, dir, diffIDsFile, out string) {
	key, err := kitchenbase.InputKey(dir, p)
	check(err)
	upstream, err := kitchenbase.Upstream(dir, p)
	check(err)
	var upstreamIDs []string
	body, err := os.ReadFile(diffIDsFile)
	check(err)
	check(json.Unmarshal(body, &upstreamIDs))
	if len(upstreamIDs) == 0 {
		die(errors.New("the upstream image has no layers"))
	}
	tmp, err := os.MkdirTemp("", "kitchen-base-pack.")
	check(err)
	defer os.RemoveAll(tmp)
	layout, err := kitchenbase.ExtractLayout(os.Stdin, filepath.Join(tmp, "layout"), nil)
	check(err)
	findings, err := layout.Check(p, upstreamIDs)
	check(err)
	for _, f := range findings {
		fmt.Fprintln(os.Stderr, "refused: "+f)
	}
	if len(findings) > 0 {
		os.Exit(1)
	}
	r := kitchenbase.Release{
		Schema: kitchenbase.ReleaseSchema, Version: version, Platform: p, ContractVersion: machineimage.ContractVersion,
		InputKey: key, Upstream: upstream,
		ManifestDigest: layout.ManifestDigest, ManifestMediaType: layout.Manifest.MediaType, ManifestSize: int64(len(layout.ManifestBytes)),
		ConfigDigest: layout.Manifest.Config.Digest,
	}
	if r.ManifestMediaType == "" {
		r.ManifestMediaType = "application/vnd.oci.image.manifest.v1+json"
	}
	r.Artifact = r.Name() + ".oci.tar"
	check(os.MkdirAll(out, 0o755))
	part := filepath.Join(tmp, r.Artifact)
	f, err := os.Create(part)
	check(err)
	check(layout.WriteArtifact(f, version))
	check(f.Close())
	r.ArtifactSHA256, r.ArtifactSize, err = kitchenbase.FileDigest(part)
	check(err)
	check(r.Validate())
	check(move(part, filepath.Join(out, r.Artifact)))
	js, err := json.MarshalIndent(r, "", "  ")
	check(err)
	check(os.WriteFile(filepath.Join(out, r.Name()+".json"), append(js, '\n'), 0o644))
	fmt.Printf("pack: %s, image %s, artifact %s (%d bytes)\n", r.Artifact, r.ManifestDigest, r.ArtifactSHA256, r.ArtifactSize)
}

// checkRelease reads the artifact beside a release JSON: its digest and size, and the image it holds.
func checkRelease(path string) {
	r := readRelease(path)
	digest, size, err := kitchenbase.FileDigest(filepath.Join(filepath.Dir(path), r.Artifact))
	check(err)
	if digest != r.ArtifactSHA256 || size != r.ArtifactSize {
		die(fmt.Errorf("%s is %s (%d bytes), the release says %s (%d bytes)", r.Artifact, digest, size, r.ArtifactSHA256, r.ArtifactSize))
	}
	f, err := os.Open(filepath.Join(filepath.Dir(path), r.Artifact))
	check(err)
	defer f.Close()
	tmp, err := os.MkdirTemp("", "kitchen-base-check.")
	check(err)
	defer os.RemoveAll(tmp)
	p := r.Platform
	l, err := kitchenbase.ExtractLayout(f, tmp, &p)
	check(err)
	if l.ManifestDigest != r.ManifestDigest || l.Platform() != r.Platform {
		die(fmt.Errorf("%s holds %s for %s, the release says %s for %s", r.Artifact, l.ManifestDigest, l.Platform(), r.ManifestDigest, r.Platform))
	}
	fmt.Printf("check: %s, image %s\n", r.Name(), r.ManifestDigest)
}

func approve(prevPath, out string, releases []string) {
	var prev *kitchenbase.Approvals
	if prevPath != "" {
		a, err := kitchenbase.ReadApprovals(prevPath)
		check(err)
		prev = &a
	}
	var add []kitchenbase.Release
	for _, p := range releases {
		add = append(add, readRelease(p))
	}
	next, err := kitchenbase.Approve(prev, add)
	check(err)
	js, err := json.MarshalIndent(next, "", "  ")
	check(err)
	check(os.WriteFile(out, append(js, '\n'), 0o644))
	fmt.Printf("approve: serial %d, %d releases\n", next.Serial, len(next.Releases))
}

func readRelease(path string) kitchenbase.Release {
	var r kitchenbase.Release
	body, err := os.ReadFile(path)
	check(err)
	check(json.Unmarshal(body, &r))
	check(r.Validate())
	return r
}

func parsePlatform(s string) kitchenbase.Platform {
	p, err := kitchenbase.ParsePlatform(s)
	check(err)
	return p
}

// move puts a finished file in place: a rename, or a copy to a temporary name renamed in place across devices.
func move(from, to string) error {
	if err := os.Rename(from, to); err == nil {
		return nil
	}
	src, err := os.Open(from)
	if err != nil {
		return err
	}
	defer src.Close()
	part := to + ".part"
	dst, err := os.Create(part)
	if err != nil {
		return err
	}
	if _, err := io.Copy(dst, src); err != nil {
		dst.Close()
		return err
	}
	if err := dst.Close(); err != nil {
		return err
	}
	return os.Rename(part, to)
}

func check(err error) {
	if err != nil {
		die(err)
	}
}

func die(err error) {
	fmt.Fprintln(os.Stderr, "releasetool:", err)
	os.Exit(2)
}
