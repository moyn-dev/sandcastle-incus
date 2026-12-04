//! What the Kitchen knows about a Box beyond its record.

use crate::actions::sc::Machine;

/// The port T3 serves on, on a Box. kitchen-setup used the same.
pub const T3_PORT: u16 = 3773;

/// Where a browser reaches a Box's T3. Today that is the Box's private address, so the browser
/// must be on the tenant's network. A Box's own HTTPS hostname replaces it here.
pub fn t3_origin(machine: &Machine) -> Option<String> {
    machine.private_ip.as_ref().map(|ip| format!("http://{ip}:{T3_PORT}"))
}
