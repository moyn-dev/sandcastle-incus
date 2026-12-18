package cli

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"context"
	"crypto/sha256"
	"fmt"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	"github.com/moyn-dev/sandcastle-incus/internal/incusx"
	"github.com/moyn-dev/sandcastle-incus/internal/update"
)

type testDeployment struct {
	rows      []incusx.ComponentVersion
	calls     []string
	unhealthy string
}

func (d *testDeployment) ListInstallBinaryVersions(prefix string) ([]incusx.ComponentVersion, error) {
	if prefix != "blue" {
		return nil, fmt.Errorf("wrong prefix %s", prefix)
	}
	return d.rows, nil
}
func (d *testDeployment) UpdateApplianceBinary(project, instance string, binary []byte, version string, units ...string) error {
	d.calls = append(d.calls, instance+" "+string(binary)+" "+version+" "+strings.Join(units, ","))
	return nil
}
func (d *testDeployment) UpdateKitchen(project, instance string, binaries incusx.KitchenBinaries) ([]string, error) {
	d.calls = append(d.calls, instance+" "+string(binaries.Kitchen)+" "+string(binaries.SC)+" "+binaries.Version)
	return []string{"leftover"}, nil
}
func (d *testDeployment) SetKitchenAdmission(prefix, tenant, admission string) (incusx.KitchenAdmissionChange, error) {
	d.calls = append(d.calls, prefix+"-"+tenant+" admission "+admission)
	return incusx.KitchenAdmissionChange{Tenant: tenant, Admission: admission, Changed: true}, nil
}
func (d *testDeployment) UpdateTenantSidecar(prefix, tenant string, binary []byte, version string) (incusx.ComponentVersion, error) {
	d.calls = append(d.calls, prefix+"-"+tenant+" "+string(binary)+" "+version)
	return incusx.ComponentVersion{}, nil
}
func (d *testDeployment) CheckUpdateHealth(ctx context.Context, prefix string, c incusx.ComponentVersion) error {
	if c.Instance == d.unhealthy {
		return fmt.Errorf("unavailable")
	}
	return nil
}

func delegatedRelease(t *testing.T, corrupt bool) update.Checker {
	t.Helper()
	mux := http.NewServeMux()
	const base = "/" + update.Repo + "/releases/"
	mux.HandleFunc(base+"latest", func(w http.ResponseWriter, r *http.Request) { http.Redirect(w, r, base+"tag/v1.2.3", http.StatusFound) })
	mux.HandleFunc(base+"tag/v1.2.3", func(w http.ResponseWriter, r *http.Request) { w.WriteHeader(http.StatusOK) })
	const download = base + "download/v1.2.3/"
	var sums strings.Builder
	for _, name := range []string{"sandcastle", "kitchen"} {
		var buf bytes.Buffer
		gz := gzip.NewWriter(&buf)
		tw := tar.NewWriter(gz)
		if err := tw.WriteHeader(&tar.Header{Name: name, Size: int64(len(name))}); err != nil {
			t.Fatal(err)
		}
		if _, err := tw.Write([]byte(name)); err != nil {
			t.Fatal(err)
		}
		if err := tw.Close(); err != nil {
			t.Fatal(err)
		}
		if err := gz.Close(); err != nil {
			t.Fatal(err)
		}
		asset := name + "-linux-amd64.tar.gz"
		fmt.Fprintf(&sums, "%x  %s\n", sha256.Sum256(buf.Bytes()), asset)
		if corrupt && name == "kitchen" {
			buf.WriteString("corrupted")
		}
		mux.HandleFunc(download+asset, func(w http.ResponseWriter, r *http.Request) { w.Write(buf.Bytes()) })
	}
	mux.HandleFunc(download+"checksums.txt", func(w http.ResponseWriter, r *http.Request) { fmt.Fprint(w, sums.String()) })
	server := httptest.NewServer(mux)
	t.Cleanup(server.Close)
	return update.Checker{WebBaseURL: server.URL, APIBaseURL: server.URL}
}

func TestDelegatedEngine(t *testing.T) {
	rows := []incusx.ComponentVersion{
		{Kind: "auth-app", Project: "blue-infra", Instance: "blue-auth-app"},
		{Kind: "broker", Project: "blue-broker", Instance: "blue-broker"},
		{Kind: "kitchen", Project: "blue-dev-services", Instance: "kitchen"},
		{Kind: "sidecar", Project: "blue-dev", Instance: "sidecar", Tenant: "dev"},
	}
	for i := range rows {
		rows[i].Status = "Running"
		rows[i].Architecture = "amd64"
		rows[i].BinaryVersion = "v1.0.0"
	}
	checker := delegatedRelease(t, false)
	want := []string{"blue-broker sandcastle v1.2.3 sandcastle-broker.service", "kitchen kitchen sandcastle v1.2.3", "blue-dev sandcastle v1.2.3", "blue-auth-app sandcastle v1.2.3 sandcastle-auth-app.service"}
	for _, tt := range []struct {
		name      string
		all       bool
		unhealthy string
		corrupt   bool
		wantCalls []string
		wantError string
	}{
		{"all", true, "", false, want, ""},
		{"default", false, "", false, []string{want[0], want[1], want[3]}, ""},
		{"bad Kitchen checksum", true, "", true, nil, "checksum mismatch"},
		{"health failure", true, "kitchen", false, want[:2], "health check blue-dev-services/kitchen"},
	} {
		t.Run(tt.name, func(t *testing.T) {
			d := &testDeployment{rows: rows, unhealthy: tt.unhealthy}
			engine := delegatedEngine{creator: d, prefix: "blue", checker: checker}
			if tt.corrupt {
				engine.checker = delegatedRelease(t, true)
			}
			status, err := engine.Check(t.Context())
			if err != nil || status.Latest != "v1.2.3" || len(status.Components) != 4 || status.Components[0].Version != "v1.0.0" || len(d.calls) != 0 {
				t.Fatalf("check = %+v, %v, writes = %v", status, err, d.calls)
			}
			job := &authapp.UpdateJob{Version: "v1.2.3", AllTenants: tt.all}
			err = engine.Apply(t.Context(), job, func(string) {})
			if !tt.corrupt && !strings.Contains(job.Warning, "secrets:leftovers") {
				t.Fatalf("missing migration warning: %+v", job)
			}
			if (tt.wantError == "") != (err == nil) || err != nil && !strings.Contains(err.Error(), tt.wantError) {
				t.Fatalf("apply = %v, want %q", err, tt.wantError)
			}
			if !slices.Equal(d.calls, tt.wantCalls) {
				t.Fatalf("writes = %v, want %v", d.calls, tt.wantCalls)
			}
		})
	}
	t.Run("incomplete inventory", func(t *testing.T) {
		d := &testDeployment{rows: rows[:1]}
		engine := delegatedEngine{creator: d, prefix: "blue", checker: checker}
		if _, err := engine.Check(t.Context()); err == nil || !strings.Contains(err.Error(), "Broker") {
			t.Fatalf("missing Broker: %v", err)
		}
		engine.ingress = incusx.IngressCloudflare
		if _, err := engine.Check(t.Context()); err != nil {
			t.Fatalf("tunnel-only deployment: %v", err)
		}
		d.rows = rows[1:]
		if _, err := engine.Check(t.Context()); err == nil || !strings.Contains(err.Error(), "Auth App") {
			t.Fatalf("missing Auth App: %v", err)
		}
	})
}

func TestDelegatedDowngrade(t *testing.T) {
	old := version
	version = "1.2.3"
	defer func() { version = old }()
	err := (delegatedEngine{}).Apply(t.Context(), &authapp.UpdateJob{Version: "v1.2.2"}, func(string) {})
	if err == nil || !strings.Contains(err.Error(), "rollback") {
		t.Fatalf("downgrade = %v", err)
	}
}

func TestDelegatedKitchenAdmissionPicksTheKitchen(t *testing.T) {
	kitchen := func(tenant string) incusx.ComponentVersion {
		return incusx.ComponentVersion{Kind: "kitchen", Project: "blue-" + tenant + "-services", Instance: "kitchen", Tenant: tenant}
	}
	base := []incusx.ComponentVersion{{Kind: "auth-app", Instance: "blue-auth-app"}, {Kind: "broker", Instance: "blue-broker"}}
	for _, tt := range []struct {
		name, tenant string
		kitchens     []string
		want, err    string
	}{
		{"the one Kitchen", "", []string{"moyn"}, "blue-moyn admission network", ""},
		{"a named Kitchen", "dev", []string{"moyn", "dev"}, "blue-dev admission network", ""},
		{"two Kitchens, none named", "", []string{"moyn", "dev"}, "", "name the Kitchen's tenant with --tenant (Kitchens: moyn, dev)"},
		{"no Kitchen", "", nil, "", "(Kitchens: none)"},
		{"a tenant without one", "acme", []string{"moyn"}, "", "tenant acme has no Kitchen"},
	} {
		t.Run(tt.name, func(t *testing.T) {
			rows := slices.Clone(base)
			for _, tenant := range tt.kitchens {
				rows = append(rows, kitchen(tenant))
			}
			d := &testDeployment{rows: rows}
			result, err := delegatedEngine{creator: d, prefix: "blue"}.SetKitchenAdmission(authapp.KitchenAdmissionRequest{Tenant: tt.tenant, Admission: "network"})
			if tt.err != "" {
				if err == nil || !strings.Contains(err.Error(), tt.err) || len(d.calls) != 0 {
					t.Fatalf("err = %v, calls = %v, want %q", err, d.calls, tt.err)
				}
				return
			}
			if err != nil || !result.Changed || !slices.Equal(d.calls, []string{tt.want}) {
				t.Fatalf("result = %+v, err = %v, calls = %v", result, err, d.calls)
			}
		})
	}
}
