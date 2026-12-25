package workstation

import (
	"testing"
	"time"
)

var now = time.Date(2026, 12, 25, 12, 0, 0, 0, time.UTC)

func at(d time.Duration) *time.Time { t := now.Add(d); return &t }

func listOf(access string, boxes ...ListedBox) BoxList {
	return BoxList{Version: "v1", Access: access, Boxes: boxes}
}

func running(id, url string) ListedBox {
	return ListedBox{Box: id, Name: "alice-" + id, URL: url, Running: true}
}

// apply is what the service does to state and T3 for each action, without a Kitchen.
func apply(t *testing.T, actions []Action, state State, links []T3Link) (State, []T3Link) {
	t.Helper()
	next := State{Links: map[string]Link{}}
	for k, v := range state.Links {
		next.Links[k] = v
	}
	for _, action := range actions {
		switch action.Kind {
		case ActLink, ActRenew:
			env := "env-" + action.Box.Box
			kept := links[:0:0]
			for _, l := range links {
				if !l.leadsTo(action.Box.URL) {
					kept = append(kept, l)
				}
			}
			links = append(kept, T3Link{EnvironmentID: env, URLs: []string{action.Box.URL}, Access: action.Access, ExpiresAt: at(LinkLifetime)})
			next.Links[action.Box.Box] = Link{EnvironmentID: env, URL: action.Box.URL, Access: action.Access, LinkUntil: *at(LinkLifetime)}
		case ActUnlink, ActForget:
			kept := links[:0:0]
			for _, l := range links {
				if l.EnvironmentID != action.Link.EnvironmentID {
					kept = append(kept, l)
				}
			}
			links = kept
			delete(next.Links, action.Box.Box)
		}
	}
	return next, links
}

func kinds(actions []Action) []string {
	var out []string
	for _, a := range actions {
		out = append(out, string(a.Kind)+" "+a.Box.Box)
	}
	return out
}

func wantKinds(t *testing.T, actions []Action, want ...string) {
	t.Helper()
	got := kinds(actions)
	if len(got) != len(want) {
		t.Fatalf("actions %v, want %v", got, want)
	}
	for i := range want {
		if got[i] != want[i] {
			t.Fatalf("actions %v, want %v", got, want)
		}
	}
}

func TestWorkstationConvergeLinksARunningBoxAndWaitsForAStoppedOne(t *testing.T) {
	stopped := running("B-2", "https://alice-b.example.ts.net")
	stopped.Running = false
	noURL := running("B-3", "")
	actions := Converge(listOf("auto", running("B-1", "https://alice-a.example.ts.net"), stopped, noURL), State{Links: map[string]Link{}}, nil, now)
	wantKinds(t, actions, "link B-1")
	if actions[0].Access != "auto" {
		t.Fatalf("link at %q, want the list's access", actions[0].Access)
	}
}

func TestWorkstationConvergeRenewsByExpiryAndByAccess(t *testing.T) {
	a, b := running("B-1", "https://a.example.ts.net"), running("B-2", "https://b.example.ts.net")
	state := State{Links: map[string]Link{
		"B-1": {EnvironmentID: "e1", URL: a.URL, Access: "auto", LinkUntil: *at(6 * 24 * time.Hour)},
		"B-2": {EnvironmentID: "e2", URL: b.URL, Access: "auto", LinkUntil: *at(20 * 24 * time.Hour)},
	}}
	links := []T3Link{
		{EnvironmentID: "e1", URLs: []string{a.URL}, Access: "auto", ExpiresAt: at(6 * 24 * time.Hour)},
		{EnvironmentID: "e2", URLs: []string{b.URL}, Access: "auto", ExpiresAt: at(20 * 24 * time.Hour)},
	}
	wantKinds(t, Converge(listOf("auto", a, b), state, links, now), "renew B-1")

	actions := Converge(listOf("read-only", a, b), state, links, now)
	wantKinds(t, actions, "renew B-1", "renew B-2")
	if actions[1].Access != "read-only" || actions[1].Link.EnvironmentID != "e2" {
		t.Fatalf("renewal by access: %+v", actions[1])
	}
}

func TestWorkstationConvergeRenewsNothingOnAStoppedBox(t *testing.T) {
	a := running("B-1", "https://a.example.ts.net")
	a.Running = false
	state := State{Links: map[string]Link{"B-1": {EnvironmentID: "e1", URL: a.URL, Access: "auto", LinkUntil: *at(time.Hour)}}}
	links := []T3Link{{EnvironmentID: "e1", URLs: []string{a.URL}, Access: "auto", ExpiresAt: at(time.Hour)}}
	wantKinds(t, Converge(listOf("full-access", a), state, links, now))
}

func TestWorkstationConvergeUnlinksABoxThatLeftAndForgetsAVanishedLink(t *testing.T) {
	state := State{Links: map[string]Link{
		"B-1": {EnvironmentID: "e1", URL: "https://a.example.ts.net", Access: "auto"},
		"B-2": {EnvironmentID: "e2", URL: "https://b.example.ts.net", Access: "auto"},
	}}
	links := []T3Link{{EnvironmentID: "e1", URLs: []string{"https://a.example.ts.net"}}}
	actions := Converge(listOf("auto"), state, links, now)
	wantKinds(t, actions, "unlink B-1", "forget B-2")
	if actions[0].Link.EnvironmentID != "e1" {
		t.Fatalf("unlinks %q", actions[0].Link.EnvironmentID)
	}
}

func TestWorkstationConvergeNeverTouchesAForeignEnvironment(t *testing.T) {
	a := running("B-1", "https://a.example.ts.net")
	links := []T3Link{
		{EnvironmentID: "by-hand", URLs: []string{"https://elsewhere.example.ts.net"}},
		{EnvironmentID: "also-by-hand", URLs: []string{"https://A.example.ts.net/"}},
	}
	actions := Converge(listOf("auto", a), State{Links: map[string]Link{}}, links, now)
	wantKinds(t, actions, "foreign B-1")
	for _, action := range Converge(listOf("auto"), State{Links: map[string]Link{}}, links, now) {
		t.Fatalf("an empty list touched %+v", action)
	}
}

func TestWorkstationConvergeRelinksABoxWhoseLinkVanished(t *testing.T) {
	a := running("B-1", "https://a.example.ts.net")
	state := State{Links: map[string]Link{"B-1": {EnvironmentID: "gone", URL: a.URL, Access: "auto"}}}
	wantKinds(t, Converge(listOf("auto", a), state, nil, now), "link B-1")
}

func TestWorkstationConvergeIsIdempotent(t *testing.T) {
	list := listOf("auto",
		running("B-1", "https://a.example.ts.net"),
		running("B-2", "https://b.example.ts.net"),
		running("B-4", "https://d.example.ts.net"))
	state := State{Links: map[string]Link{
		"B-2": {EnvironmentID: "e2", URL: "https://b.example.ts.net", Access: "read-only", LinkUntil: *at(20 * 24 * time.Hour)},
		"B-3": {EnvironmentID: "e3", URL: "https://c.example.ts.net", Access: "auto", LinkUntil: *at(20 * 24 * time.Hour)},
		"B-4": {EnvironmentID: "e4", URL: "https://d.example.ts.net", Access: "auto", LinkUntil: *at(24 * time.Hour)},
	}}
	links := []T3Link{
		{EnvironmentID: "e2", URLs: []string{"https://b.example.ts.net"}, Access: "read-only"},
		{EnvironmentID: "e3", URLs: []string{"https://c.example.ts.net"}, Access: "auto"},
		{EnvironmentID: "e4", URLs: []string{"https://d.example.ts.net"}, Access: "auto", ExpiresAt: at(24 * time.Hour)},
		{EnvironmentID: "mine-by-hand", URLs: []string{"https://z.example.ts.net"}},
	}
	first := Converge(list, state, links, now)
	wantKinds(t, first, "link B-1", "renew B-2", "unlink B-3", "renew B-4")
	state, links = apply(t, first, state, links)
	wantKinds(t, Converge(list, state, links, now))
	foreign := false
	for _, l := range links {
		foreign = foreign || l.EnvironmentID == "mine-by-hand"
	}
	if !foreign {
		t.Fatal("the link made by hand is gone")
	}
}
