package incusx

import (
	"net"
	"strings"
	"testing"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/worker"
)

func TestTheWorkersEgressRejectsEveryPrivateTailnetAndHostDestination(t *testing.T) {
	rules, err := ImageBuildACLRules([]string{"203.0.113.7/32"})
	if err != nil {
		t.Fatal(err)
	}
	var denied []*net.IPNet
	for _, r := range rules {
		if r.Action != "reject" || r.State != "enabled" {
			t.Fatalf("rule %+v is not an enabled reject", r)
		}
		for _, cidr := range strings.Split(r.Destination, ",") {
			_, n, err := net.ParseCIDR(cidr)
			if err != nil {
				t.Fatal(err)
			}
			denied = append(denied, n)
		}
	}
	reached := func(ip string) bool {
		for _, n := range denied {
			if n.Contains(net.ParseIP(ip)) {
				return false
			}
		}
		return true
	}
	for _, ip := range []string{
		"10.61.0.1",       // a tenant network and its gateway (Incus API, sidecar)
		"172.17.0.1",      // a Docker bridge on the host
		"192.168.1.1",     // a LAN
		"100.100.100.100", // Tailscale's DNS
		"100.64.0.5",      // a tailnet address
		"169.254.169.254", // metadata
		"127.0.0.1",
		"fd7a:115c:a1e0::1", // a tailnet IPv6 address
		"fe80::1",
		"203.0.113.7", // the operator's --deny
	} {
		if reached(ip) {
			t.Errorf("a worker reaches %s", ip)
		}
	}
	for _, ip := range []string{"1.1.1.1", "140.82.112.3", "2606:4700:4700::1111"} {
		if !reached(ip) {
			t.Errorf("a worker does not reach the internet address %s", ip)
		}
	}
	if _, err := ImageBuildACLRules([]string{"not-a-cidr"}); err == nil {
		t.Fatal("a malformed --deny was accepted")
	}
}

func TestTheBuildNetworkLetsNothingInAndOnlyAllowedTrafficOut(t *testing.T) {
	c := ImageBuildNetworkConfig("ibn-x-egress", "")
	if c["security.acls"] != "ibn-x-egress" || c["security.acls.default.ingress.action"] != "reject" ||
		c["security.acls.default.egress.action"] != "allow" || c["ipv6.address"] != "none" || c["ipv4.address"] != "auto" {
		t.Fatalf("network config %v", c)
	}
}

func TestTheBuildProjectAllowsOnlyUnprivilegedWorkersOnTheBuildNetwork(t *testing.T) {
	c := ImageBuildProjectConfig("ibn-x")
	for key, want := range map[string]string{
		"restricted": "true", "restricted.networks.access": "ibn-x", "restricted.containers.privilege": "unprivileged",
		"restricted.containers.lowlevel": "block", "restricted.virtual-machines.lowlevel": "block", "restricted.devices.disk": "managed",
		"restricted.devices.proxy": "block", "restricted.devices.unix-char": "block", "restricted.devices.gpu": "block",
		"restricted.snapshots": "block", "features.images": "true", "features.profiles": "true", "limits.instances": "3",
	} {
		if c[key] != want {
			t.Errorf("%s = %q, want %q", key, c[key], want)
		}
	}
}

func TestTheBuildProjectsNameIsOutsideTheTenantsProjects(t *testing.T) {
	project, network, acl := ImageBuildNames("sc", "acme")
	if project != "imagebuild-sc-acme" || strings.HasPrefix(project, "sc-") {
		t.Fatalf("project %q", project)
	}
	if len(network) > 15 || !strings.HasPrefix(acl, network) {
		t.Fatalf("network %q, acl %q", network, acl)
	}
	long, _, _ := ImageBuildNames("sc", strings.Repeat("t", 60))
	if len(long) > 63 {
		t.Fatalf("project name %q is longer than Incus allows", long)
	}
}

func TestAWorkerIsBoundedUnprivilegedAndOnlyOnTheBuildNetwork(t *testing.T) {
	post := ImageBuildWorkerPost(worker.Spec{Name: "ibw-1", Image: "image-build-worker", Type: "container", Network: "ibn-x",
		CPUs: 2, MemoryMiB: 4096, Processes: 4000, Labels: map[string]string{"job": "job_1"}})
	c := post.Config
	for key, want := range map[string]string{
		"limits.cpu": "2", "limits.memory": "4096MiB", "limits.processes": "4000", "security.privileged": "false",
		"security.nesting": "true", "user.sandcastle.image-build.job": "job_1",
	} {
		if c[key] != want {
			t.Errorf("%s = %q, want %q", key, c[key], want)
		}
	}
	if len(post.Devices) != 1 || post.Devices["eth0"]["network"] != "ibn-x" || strings.Join(post.Profiles, ",") != "default" {
		t.Fatalf("devices %v, profiles %v", post.Devices, post.Profiles)
	}
	for key := range c {
		if strings.HasPrefix(key, "raw.") || strings.HasPrefix(key, "environment.") {
			t.Fatalf("a worker carries %s", key)
		}
	}
	vm := ImageBuildWorkerPost(worker.Spec{Name: "ibw-2", Type: "virtual-machine", Network: "ibn-x", CPUs: 1, MemoryMiB: 1024})
	if vm.Type != "virtual-machine" || vm.Config["security.nesting"] != "" {
		t.Fatalf("vm %+v", vm)
	}
}

func TestTheKitchenSettingIsADropInForEveryKitchenService(t *testing.T) {
	units := kitchenImageBuildUnits()
	if len(units) != 4 || units[0] != KitchenWebUnit {
		t.Fatalf("units %v", units)
	}
	if !strings.Contains(imageBuildUnit(), "User="+ImageBuildUser) || !strings.Contains(imageBuildUnit(), "ProtectSystem=strict") {
		t.Fatal("the controller does not run as its own user in a read-only system")
	}
}
