// Command testdriver packages a `docker export` stream as a split Incus image for the #472 proof
// (scripts/kitchen-e2e/steps/41-machine-image.sh). It is a test driver, not part of sc: the build service of a
// later PR calls internal/machineimage itself.
//
//	docker export <container> | go run ./internal/machineimage/testdriver -arch amd64 -out DIR [-no-templates] [-require PATH]...
//	go run ./internal/machineimage/testdriver -arch amd64 -out DIR -no-templates -metadata-only
//
// It writes DIR/metadata.tar and DIR/rootfs.tar, then lists what the rootfs holds that it must not, and which
// required paths it lacks. Either list non-empty is exit 1; the files stay for inspection.
// -inspect reads a tarball (a rootfs or one Docker layer) instead and only checks for forbidden content.
package main

import (
	"bufio"
	"compress/gzip"
	"flag"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/machineimage"
)

type list []string

func (l *list) String() string     { return strings.Join(*l, ",") }
func (l *list) Set(v string) error { *l = append(*l, v); return nil }

func main() {
	arch := flag.String("arch", "", "Docker architecture of the image: amd64 or arm64")
	out := flag.String("out", "", "directory for metadata.tar and rootfs.tar")
	noTemplates := flag.Bool("no-templates", false, "write templates: {} as scripts/import-docker-image-to-incus.sh does (the negative control)")
	description := flag.String("description", "Sandcastle Machine image (proof)", "image description")
	inspect := flag.String("inspect", "", "a tarball to check for forbidden content; nothing is written")
	metadataOnly := flag.Bool("metadata-only", false, "write only DIR/metadata.tar; stdin is not read")
	var require list
	flag.Var(&require, "require", "a path the rootfs must hold besides the Kitchen base's (repeatable)")
	flag.Parse()

	if *inspect != "" {
		f, err := os.Open(*inspect)
		check(err)
		defer f.Close()
		// A layer of `docker save` is gzip-compressed with the containerd image store.
		r := bufio.NewReader(f)
		var layer io.Reader = r
		if magic, _ := r.Peek(2); len(magic) == 2 && magic[0] == 0x1f && magic[1] == 0x8b {
			gz, err := gzip.NewReader(r)
			check(err)
			layer = gz
		}
		inv, err := machineimage.Read(layer)
		check(err)
		os.Exit(report(inv.Forbidden(), nil))
	}

	incusArch, err := machineimage.ArchFromDocker(*arch)
	check(err)
	if *out == "" {
		check(fmt.Errorf("-out is required"))
	}
	check(os.MkdirAll(*out, 0o755))

	now := time.Now().UTC()
	m := machineimage.Metadata{Architecture: incusArch, Created: now, Description: *description, OS: "ubuntu", Release: "resolute", Serial: now.Format("20060102_150405")}
	if !*noTemplates {
		m.Templates = machineimage.Templates()
	}
	meta, err := os.Create(filepath.Join(*out, "metadata.tar"))
	check(err)
	check(machineimage.WriteMetadataTar(meta, m))
	check(meta.Close())
	if *metadataOnly {
		return
	}

	rootfs, err := os.Create(filepath.Join(*out, "rootfs.tar"))
	check(err)
	inv, err := machineimage.Normalize(os.Stdin, rootfs)
	check(err)
	check(rootfs.Close())

	os.Exit(report(inv.Forbidden(), inv.Missing(append(append([]string{}, machineimage.BaseRequired...), require...))))
}

func report(forbidden, missing []machineimage.Finding) int {
	for _, f := range forbidden {
		fmt.Println("forbidden " + f.String())
	}
	for _, f := range missing {
		fmt.Println("missing " + f.String())
	}
	if len(forbidden)+len(missing) > 0 {
		return 1
	}
	fmt.Println("clean: nothing forbidden, nothing missing")
	return 0
}

func check(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, "testdriver:", err)
		os.Exit(2)
	}
}
