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

/// Where a browser reaches a Box's T3: its HTTPS hostname, served by the Box's Caddy and router
/// (`images/box/README.md`, "The Box's HTTPS names"), or else its private address, so the browser
/// must be on the tenant's network.
pub fn t3_origin(machine: &Machine) -> Option<String> {
    match public_hostname(machine) {
        Some(hostname) => Some(format!("https://{hostname}")),
        None => machine.private_ip.as_ref().map(|ip| format!("http://{ip}:{T3_PORT}")),
    }
}
