package workstation

import (
	"net/url"
	"sort"
	"strings"
	"time"
)

// RenewBefore is how long before a link's end the service renews it (ADR-0009, decision 13).
const RenewBefore = 7 * 24 * time.Hour

// LinkLifetime is how long T3 keeps a link (T3 0.1.17), used when T3 lists no end for one.
const LinkLifetime = 30 * 24 * time.Hour

// T3Link is one environment the machine's T3 links to, as `t3 environment list --json` lists it.
type T3Link struct {
	EnvironmentID string     `json:"environmentId"`
	URLs          []string   `json:"urls"`
	Access        string     `json:"access"`
	ExpiresAt     *time.Time `json:"expiresAt"`
}

// leadsTo reports whether one of the link's URLs has the origin of target.
func (l T3Link) leadsTo(target string) bool {
	for _, u := range l.URLs {
		if sameOrigin(u, target) {
			return true
		}
	}
	return false
}

func origin(raw string) string {
	u, err := url.Parse(strings.TrimSpace(raw))
	if err != nil || u.Host == "" {
		return strings.TrimRight(strings.ToLower(strings.TrimSpace(raw)), "/")
	}
	return strings.ToLower(u.Scheme + "://" + u.Host)
}

func sameOrigin(a, b string) bool { return origin(a) == origin(b) }

// ActionKind is what the service does for one Box.
type ActionKind string

const (
	// ActLink links a Box the machine has not linked (pairing with renew false).
	ActLink ActionKind = "link"
	// ActRenew links a linked Box again (renew true): its access changed, or it ends soon.
	ActRenew ActionKind = "renew"
	// ActUnlink runs `t3 environment unlink` on a link of a Box that left the list.
	ActUnlink ActionKind = "unlink"
	// ActForget drops a link of a Box that left the list and that T3 no longer lists.
	ActForget ActionKind = "forget"
	// ActForeign is a Box on the list whose URL T3 already links by a link this service did
	// not make. The service leaves it alone and says so.
	ActForeign ActionKind = "foreign"
)

// Action is one step of a converge, for one Box.
type Action struct {
	Kind ActionKind
	// Box is the Box on the list (link, renew, foreign); for unlink and forget only Box.Box is set.
	Box ListedBox
	// Access is the list's access, for link and renew.
	Access string
	// Link is the link state.json holds, for renew, unlink and forget.
	Link Link
	// Why says why a renew or a foreign skip.
	Why string
}

// Converge is the pure step: from the Kitchen's list, state.json, the machine's T3 links and
// the time, what to do. Applying its actions and running it again yields nothing.
//
// The service touches only environments state.json holds. A running Box on the list without
// a live link is linked; a linked one is renewed when its access differs or it ends within
// RenewBefore; a stopped Box keeps its link and waits; a link whose Box left the list is
// unlinked, or forgotten when T3 lists it no more.
func Converge(list BoxList, state State, links []T3Link, now time.Time) []Action {
	byID := map[string]T3Link{}
	for _, link := range links {
		byID[link.EnvironmentID] = link
	}
	var actions []Action
	listed := map[string]bool{}
	for _, box := range list.Boxes {
		listed[box.Box] = true
		ours, held := state.Links[box.Box]
		live, present := byID[ours.EnvironmentID]
		if held && present {
			if why := renewal(box, list.Access, ours, live, now); why != "" && box.Running && box.URL != "" {
				actions = append(actions, Action{Kind: ActRenew, Box: box, Access: list.Access, Link: ours, Why: why})
			}
			continue
		}
		if !box.Running || box.URL == "" {
			continue
		}
		if foreign, ok := linkedBy(links, box.URL, state); ok {
			actions = append(actions, Action{Kind: ActForeign, Box: box, Why: "T3 links " + box.URL + " already, as environment " + foreign + ", which this service did not make"})
			continue
		}
		actions = append(actions, Action{Kind: ActLink, Box: box, Access: list.Access})
	}
	for id, ours := range state.Links {
		if listed[id] {
			continue
		}
		kind := ActForget
		if _, present := byID[ours.EnvironmentID]; present {
			kind = ActUnlink
		}
		actions = append(actions, Action{Kind: kind, Box: ListedBox{Box: id}, Link: ours})
	}
	sort.SliceStable(actions, func(i, j int) bool { return actions[i].Box.Box < actions[j].Box.Box })
	return actions
}

// renewal says why a live link of ours needs a new one, or "" when it does not.
func renewal(box ListedBox, access string, ours Link, live T3Link, now time.Time) string {
	linked := ours.Access
	if live.Access != "" {
		linked = live.Access
	}
	if access != "" && linked != access {
		return "access " + linked + " -> " + access
	}
	if box.URL != "" && !sameOrigin(ours.URL, box.URL) {
		return "address " + ours.URL + " -> " + box.URL
	}
	until := ours.LinkUntil
	if live.ExpiresAt != nil {
		until = *live.ExpiresAt
	}
	if !until.IsZero() && until.Sub(now) < RenewBefore {
		return "ends " + until.UTC().Format(time.RFC3339)
	}
	return ""
}

// linkedBy names the environment that links url when state.json does not hold it.
func linkedBy(links []T3Link, target string, state State) (string, bool) {
	ours := map[string]bool{}
	for _, link := range state.Links {
		ours[link.EnvironmentID] = true
	}
	for _, link := range links {
		if !ours[link.EnvironmentID] && link.leadsTo(target) {
			return link.EnvironmentID, true
		}
	}
	return "", false
}
