package tenant

import (
	"fmt"
	"strings"
)

// UnfilteredNIC is one NIC on the tenant bridge that lacks
// security.ipv4_filtering or security.mac_filtering. It sits either on a
// project's default profile, which every new Machine takes, or on one
// Machine.
type UnfilteredNIC struct {
	// Project is the short project name, IncusProject its Incus project.
	Project      string `json:"project"`
	IncusProject string `json:"incusProject"`
	// Machine is "" for a NIC of the default profile.
	Machine string `json:"machine,omitempty"`
	// Local reports a Machine NIC set on the Machine itself and not
	// inherited from a profile.
	Local  bool   `json:"local,omitempty"`
	Device string `json:"device"`
}

func (n UnfilteredNIC) String() string {
	if n.Machine == "" {
		return fmt.Sprintf("device %s of profile default in project %s (%s)", n.Device, n.Project, n.IncusProject)
	}
	return fmt.Sprintf("device %s of machine %s in project %s (%s)", n.Device, n.Machine, n.Project, n.IncusProject)
}

// Fix is the Incus command that filters the NIC.
func (n UnfilteredNIC) Fix() string {
	keys := "security.ipv4_filtering=true security.mac_filtering=true --project " + n.IncusProject
	switch {
	case n.Machine == "":
		return "incus profile device set default " + n.Device + " " + keys
	case n.Local:
		return "incus config device set " + n.Machine + " " + n.Device + " " + keys
	}
	return "incus config device override " + n.Machine + " " + n.Device + " " + keys
}

// MachineNICFilters is the result of bringing one tenant's Machine NICs to
// ADR-0037 decision 7. Every project of a tenant shares one bridge, and the
// filters limit what the sending NIC may claim, so the plain-HTTP leg of any
// sidecar-routed project is only safe when Unfiltered is empty for the whole
// tenant.
type MachineNICFilters struct {
	Tenant string `json:"tenant"`
	// Rendered lists the projects whose profiles were re-rendered, by short
	// name: those whose default profile had an unfiltered NIC. It is empty
	// when no profile needed a render. It is set when the pass fails too,
	// and then names every project the render was started for.
	Rendered []string `json:"rendered,omitempty"`
	// Unfiltered lists the NICs the pass could not filter: a default
	// profile Sandcastle did not render, or a NIC a Machine does not take
	// from its default profile.
	Unfiltered []UnfilteredNIC `json:"unfiltered,omitempty"`
}

// Err is nil when every Machine NIC of the tenant is filtered.
func (f MachineNICFilters) Err() error {
	if len(f.Unfiltered) == 0 {
		return nil
	}
	return &UnfilteredMachineNICsError{Tenant: f.Tenant, NICs: f.Unfiltered}
}

// UnfilteredMachineNICsError refuses sidecar routing for a tenant that still
// has an unfiltered NIC on its bridge.
type UnfilteredMachineNICsError struct {
	Tenant string
	NICs   []UnfilteredNIC
	// Exposed lists the projects of the tenant that route through the
	// sidecar although the NICs are unfiltered. The refusal changes no
	// routing, so they stay that way. The caller that knows the routing
	// sets it.
	Exposed []string
}

func (e *UnfilteredMachineNICsError) Error() string {
	var nics, fixes []string
	for _, nic := range e.NICs {
		nics = append(nics, nic.String())
		fixes = append(fixes, "`"+nic.Fix()+"`")
	}
	message := fmt.Sprintf("tenant %s has NICs on its bridge without security.ipv4_filtering and security.mac_filtering, and such a NIC can pose as the sidecar or as another Machine and read sidecar-routed traffic: %s. Sandcastle does not render these, so filter them by hand (%s) and set the routing again",
		e.Tenant, strings.Join(nics, "; "), strings.Join(fixes, ", "))
	if len(e.Exposed) > 0 {
		message += ". This refusal changes no routing, so these projects still route through the sidecar and stay exposed to these NICs until they are filtered: " + strings.Join(e.Exposed, ", ")
	}
	return message
}
