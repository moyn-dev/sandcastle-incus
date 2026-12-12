package authapp

import (
	"context"
	"testing"
	"time"

	"github.com/lxc/incus/v6/shared/api"

	"github.com/moyn-dev/sandcastle-incus/internal/meta"
	"github.com/moyn-dev/sandcastle-incus/internal/svclog"
)

// A default-port change reaches Incus as instance-updated, an action the DNS
// loop's lifecycle trigger leaves out. The pass that moves the route must
// still start within seconds, and the instance-updated events of the
// reconciler's own stamps must start none.
func TestDNSLoopDefaultPortChangeStartsAPass(t *testing.T) {
	cache, server := seededCache(t)
	box := api.InstanceFull{Instance: api.Instance{Project: "acme", Name: "box", InstancePut: api.InstancePut{Config: api.ConfigMap{}}}}
	server.project("acme").instances = []api.InstanceFull{box}
	handleResourceCacheEvent(cache, server, lifecycleEvent(api.EventLifecycleInstanceCreated, "acme"), nil)

	passes := make(chan struct{}, 16)
	runner := HTTPRunner{
		DNSReconcile:     func(context.Context) error { passes <- struct{}{}; return nil },
		DNSProjectEvents: func(ctx context.Context, _ func(string)) { <-ctx.Done() },
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	go runner.runDNSReconcileLoop(ctx, svclog.New("auth-app", nil, nil), nil, cache)
	select {
	case <-passes:
	case <-time.After(5 * time.Second):
		t.Fatal("the loop's first pass did not run")
	}

	update := func(config api.ConfigMap) {
		updated := box
		updated.Config = config
		server.project("acme").instances = []api.InstanceFull{updated}
		handleResourceCacheEvent(cache, server, lifecycleEvent(api.EventLifecycleInstanceUpdated, "acme"), nil)
	}

	update(api.ConfigMap{
		meta.KeyV2PublicHostnames: "box.acme.example",
		meta.KeyV2CertState:       "project",
		meta.KeyV2CertNotAfter:    "2027-01-01T00:00:00Z",
	})
	select {
	case <-passes:
		t.Fatal("an instance-updated event that left the default port alone started a pass")
	case <-time.After(300 * time.Millisecond):
	}

	update(api.ConfigMap{meta.KeyV2DefaultPort: "3773"})
	select {
	case <-passes:
	case <-time.After(2 * time.Second):
		t.Fatal("a default-port change started no pass within 2s")
	}
}
