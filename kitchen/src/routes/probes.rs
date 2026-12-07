use laravel::prelude::*;

use crate::http::handlers::healthz;

// Outside the `web` group, so a probe starts no session.
pub fn routes(route: &mut Router) {
    route.get("/healthz", healthz::show);
}
