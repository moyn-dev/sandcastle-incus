package store

import (
	"fmt"
	"sort"
)

// State is a BuildJob's position in its lifecycle.
type State string

const (
	Queued     State = "queued"
	Building   State = "building"
	Exporting  State = "exporting"
	Importing  State = "importing"
	Verifying  State = "verifying"
	Ready      State = "ready"
	Failed     State = "failed"
	Cancelling State = "cancelling"
	Cancelled  State = "cancelled"
)

// AllStates lists every state, in lifecycle order.
var AllStates = []State{Queued, Building, Exporting, Importing, Verifying, Ready, Failed, Cancelling, Cancelled}

// transitions is the whole job state machine. Every state change goes
// through it in Go, and schema.go compiles the same table into a trigger so
// that no writer, raw SQL included, can make an illegal move.
//
// Forward phases run queued -> building -> exporting -> importing ->
// verifying -> ready. Any active phase can fail or start cancelling.
// An owned phase whose owner lapses goes back to queued (recovery), and a
// queued job with no worker to stop cancels outright.
var transitions = map[State][]State{
	Queued:     {Building, Failed, Cancelling, Cancelled},
	Building:   {Exporting, Failed, Cancelling, Queued},
	Exporting:  {Importing, Failed, Cancelling, Queued},
	Importing:  {Verifying, Failed, Cancelling, Queued},
	Verifying:  {Ready, Failed, Cancelling, Queued},
	Cancelling: {Cancelled},
	Ready:      nil,
	Failed:     nil,
	Cancelled:  nil,
}

// CanTransition reports whether the state machine allows from -> to.
func CanTransition(from, to State) bool {
	for _, s := range transitions[from] {
		if s == to {
			return true
		}
	}
	return false
}

// Terminal reports whether s ends the job. Terminal jobs never change.
func (s State) Terminal() bool { return s == Ready || s == Failed || s == Cancelled }

// Owned reports whether a worker holds the job in s.
func (s State) Owned() bool {
	return s == Building || s == Exporting || s == Importing || s == Verifying || s == Cancelling
}

func checkTransition(from, to State) error {
	if !CanTransition(from, to) {
		return fmt.Errorf("%w: %s -> %s", ErrIllegalTransition, from, to)
	}
	return nil
}

// transitionPairs renders the table as sorted "from>to" strings for SQL.
func transitionPairs() []string {
	var pairs []string
	for from, tos := range transitions {
		for _, to := range tos {
			pairs = append(pairs, string(from)+">"+string(to))
		}
	}
	sort.Strings(pairs)
	return pairs
}

// SubscriptionState is a subscriber's view of the job it follows.
type SubscriptionState string

const (
	SubActive    SubscriptionState = "active"
	SubDelivered SubscriptionState = "delivered"
	SubFailed    SubscriptionState = "failed"
	SubCancelled SubscriptionState = "cancelled"
)

// subscriptionOutcome maps a terminal job state to what its remaining
// active subscribers become.
var subscriptionOutcome = map[State]SubscriptionState{
	Ready:     SubDelivered,
	Failed:    SubFailed,
	Cancelled: SubCancelled,
}
