package kitchenbase

import "sort"

// LoadRecord is what one registry holds of the Kitchen base, as `sc-adm image kitchen-base load` left it: every
// version loaded, oldest first, with the digests the build controller pins.
type LoadRecord struct {
	Registry   string          `json:"registry"`
	Repository string          `json:"repository"`
	Versions   []LoadedVersion `json:"versions"`
}

// LoadedVersion is one version in the registry: its index under Repository:<version>, and each platform's image.
type LoadedVersion struct {
	Version         string           `json:"version"`
	IndexDigest     string           `json:"index_digest"`
	ApprovalsSerial int              `json:"approvals_serial"`
	ContractVersion int              `json:"contract_version"`
	Platforms       []PlatformDigest `json:"platforms"`
}

// PlatformDigest is one platform's image manifest.
type PlatformDigest struct {
	Platform       string `json:"platform"`
	ManifestDigest string `json:"manifest_digest"`
}

// With is the record after the load res. A load into another registry or repository starts the record afresh,
// since that registry holds none of the versions before. A version loaded again replaces its entry: its digest
// is the same, as a version's tag is never moved, and the approval serial is the newest that approved it.
func (r LoadRecord) With(res LoadResult) LoadRecord {
	if r.Registry != res.Registry || r.Repository != res.Repository {
		r = LoadRecord{Registry: res.Registry, Repository: res.Repository}
	}
	v := LoadedVersion{Version: res.Version, IndexDigest: res.IndexDigest, ApprovalsSerial: res.ApprovalsSerial, ContractVersion: res.ContractVersion}
	for _, p := range res.Platforms {
		v.Platforms = append(v.Platforms, PlatformDigest{Platform: p.Platform, ManifestDigest: p.ManifestDigest})
	}
	versions := []LoadedVersion{v}
	for _, old := range r.Versions {
		if old.Version != v.Version {
			versions = append(versions, old)
		}
	}
	sort.Slice(versions, func(i, j int) bool { return versionLess(versions[i].Version, versions[j].Version) })
	r.Versions = versions
	return r
}
