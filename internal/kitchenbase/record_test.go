package kitchenbase

import (
	"reflect"
	"testing"
)

func loaded(registry, version, index string, serial int) LoadResult {
	return LoadResult{Registry: registry, Repository: Repository, Version: version, IndexDigest: index, ApprovalsSerial: serial, ContractVersion: 1,
		Platforms: []LoadedPlatform{{Platform: "linux/amd64", ManifestDigest: "sha256:m" + version, BlobsUploaded: 3}}}
}

// The record keeps every version loaded into one registry, oldest first by number, and a version loaded again
// under a newer approval list keeps one entry with that serial.
func TestLoadRecordKeepsEachVersionOnce(t *testing.T) {
	var r LoadRecord
	r = r.With(loaded("reg.example", "10", "sha256:i10", 3))
	r = r.With(loaded("reg.example", "2", "sha256:i2", 1))
	r = r.With(loaded("reg.example", "2", "sha256:i2", 4))

	want := LoadRecord{Registry: "reg.example", Repository: Repository, Versions: []LoadedVersion{
		{Version: "2", IndexDigest: "sha256:i2", ApprovalsSerial: 4, ContractVersion: 1, Platforms: []PlatformDigest{{"linux/amd64", "sha256:m2"}}},
		{Version: "10", IndexDigest: "sha256:i10", ApprovalsSerial: 3, ContractVersion: 1, Platforms: []PlatformDigest{{"linux/amd64", "sha256:m10"}}},
	}}
	if !reflect.DeepEqual(r, want) {
		t.Fatalf("record:\n got %+v\nwant %+v", r, want)
	}
}

// Another registry holds none of the versions recorded for the old one.
func TestLoadRecordStartsAfreshForAnotherRegistry(t *testing.T) {
	r := LoadRecord{}.With(loaded("old.example", "1", "sha256:i1", 1)).With(loaded("new.example", "2", "sha256:i2", 2))
	if r.Registry != "new.example" || len(r.Versions) != 1 || r.Versions[0].Version != "2" {
		t.Fatalf("record %+v keeps versions of old.example", r)
	}
}
