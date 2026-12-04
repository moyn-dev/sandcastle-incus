//! What the Kitchen knows about a Box beyond its record.

use crate::actions::sc::Machine;

/// The port T3 serves on, on a Box. kitchen-setup used the same.
pub const T3_PORT: u16 = 3773;

/// The Box's own HTTPS hostname: its derived Machine Public Hostname `<box>.<Project Domain>`,
/// which it has when the Launch Project has a Project Domain. A wildcard name is for the Box's
/// ports, not for T3.
pub fn public_hostname(machine: &Machine) -> Option<&str> {
    machine.public_hostnames.iter().map(String::as_str).find(|hostname| {
        hostname
            .strip_prefix(machine.name.as_str())
            .is_some_and(|domain| domain.starts_with('.'))
    })
}

/// The line `box.sh` prints when its router answers (`images/box/README.md`, "The Box's HTTPS
/// names"). Without it nothing serves the Box's hostname.
pub const ROUTER_READY: &str = "Router: T3 at the Box's HTTPS names";

/// Where a browser reaches a Box's T3: its HTTPS hostname when the Box's router answers, else its
/// private address. Either way the browser must be on the tenant's network.
pub fn t3_origin(machine: &Machine, router_ready: bool) -> Option<String> {
    match public_hostname(machine).filter(|_| router_ready) {
        Some(hostname) => Some(format!("https://{hostname}")),
        None => machine.private_ip.as_ref().map(|ip| format!("http://{ip}:{T3_PORT}")),
    }
}
