package sidecarroute

import (
	"strconv"
	"strings"
)

// Decision is where the proxy sends one request.
type Decision struct {
	Machine string
	Address string
	Port    int
}

// Reason says why a request has no Decision. The empty Reason means it has one.
type Reason string

const (
	ReasonBadHost         Reason = "the Host header is not a hostname"
	ReasonUnknownName     Reason = "no route for this name"
	ReasonBadPortName     Reason = "the port in the port name is not a port"
	ReasonPortNameURLPort Reason = "a port name cannot be combined with a URL port"
	ReasonURLPortRefused  Reason = "this URL port is not routed"
)

// ParsePortName reads a port name's first label, <port>-<machine>: the port
// is 1 to 65535 without a leading zero, and the label is at most 63
// characters. It does not say whether the Machine exists.
func ParsePortName(label string) (port int, machine string, ok bool) {
	digits, machine, shaped := cutPortName(label)
	if !shaped || len(label) > 63 || strings.HasPrefix(digits, "0") {
		return 0, "", false
	}
	port, _ = strconv.Atoi(digits)
	if port < 1 || port > 65535 {
		return 0, "", false
	}
	return port, machine, true
}

// cutPortName splits a label shaped like a port name, one to five digits, a
// hyphen and a rest, without judging the port.
func cutPortName(label string) (digits, machine string, ok bool) {
	digits, machine, found := strings.Cut(label, "-")
	if !found || machine == "" || len(digits) < 1 || len(digits) > 5 || strings.Trim(digits, "0123456789") != "" {
		return "", "", false
	}
	return digits, machine, true
}

// Routes is a Route Table indexed by name.
type Routes struct {
	version string
	byName  map[string]Route
}

// NewRoutes indexes a parsed Route Table.
func NewRoutes(t Table) Routes {
	byName := make(map[string]Route, len(t.Routes))
	for _, r := range t.Routes {
		byName[r.Name] = r
	}
	return Routes{version: t.Version, byName: byName}
}

// Decide maps a request's Host header to a Machine and a port.
func (rs Routes) Decide(host string) (Decision, Reason) {
	name, urlPort, ok := splitHost(host)
	if !ok {
		return Decision{}, ReasonBadHost
	}
	route, portName, reason := rs.match(name)
	if reason != "" {
		return Decision{}, reason
	}
	d := Decision{Machine: route.Machine, Address: route.Address, Port: route.Port}
	if portName != 0 {
		if urlPort != 0 {
			return Decision{}, ReasonPortNameURLPort
		}
		d.Port = portName
		return d, ""
	}
	if urlPort != 0 {
		if !urlPortRouted(urlPort) {
			return Decision{}, ReasonURLPortRefused
		}
		d.Port = urlPort
	}
	return d, ""
}

// match finds the route for a name. portName is the port of a port name, or 0.
func (rs Routes) match(name string) (route Route, portName int, reason Reason) {
	if strings.Contains(name, "*") {
		return Route{}, 0, ReasonUnknownName
	}
	if r, ok := rs.byName[name]; ok {
		return r, 0, ""
	}
	label, parent, ok := strings.Cut(name, ".")
	if !ok || label == "" {
		return Route{}, 0, ReasonUnknownName
	}
	if _, machine, shaped := cutPortName(label); shaped {
		if r, ok := rs.byName[machine+"."+parent]; ok && r.Derived {
			port, _, ok := ParsePortName(label)
			if !ok {
				return Route{}, 0, ReasonBadPortName
			}
			return r, port, ""
		}
	}
	if r, ok := rs.byName["*."+parent]; ok {
		return r, 0, ""
	}
	return Route{}, 0, ReasonUnknownName
}

func urlPortRouted(port int) bool {
	if port < URLPortMin || port > URLPortMax {
		return false
	}
	for _, own := range SidecarOwnPorts {
		if port == own {
			return false
		}
	}
	return true
}

// splitHost reads a Host header: the lowercase name without a trailing dot,
// and the URL port, which is 0 when the header names none or names 443.
func splitHost(host string) (name string, urlPort int, ok bool) {
	port := ""
	switch {
	case strings.HasPrefix(host, "["):
		end := strings.Index(host, "]")
		if end < 0 {
			return "", 0, false
		}
		name = host[1:end]
		rest := host[end+1:]
		if rest != "" {
			if !strings.HasPrefix(rest, ":") {
				return "", 0, false
			}
			port = rest[1:]
			if port == "" {
				return "", 0, false
			}
		}
	case strings.Count(host, ":") == 1:
		name, port, _ = strings.Cut(host, ":")
		if port == "" {
			return "", 0, false
		}
	case strings.Contains(host, ":"):
		return "", 0, false
	default:
		name = host
	}
	name = strings.TrimSuffix(strings.ToLower(name), ".")
	if name == "" {
		return "", 0, false
	}
	if port != "" {
		if len(port) > 5 || strings.Trim(port, "0123456789") != "" {
			return "", 0, false
		}
		urlPort, _ = strconv.Atoi(port)
		if urlPort < 1 || urlPort > 65535 {
			return "", 0, false
		}
		if urlPort == 443 {
			urlPort = 0
		}
	}
	return name, urlPort, true
}
