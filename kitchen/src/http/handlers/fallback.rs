use laravel::prelude::*;

use crate::actions::owners;

/// The web routes' fallback, after the files in `public/`. `/<owner>/<repo>/<n>`, the older form
/// of an issue's path, goes on to `/<owner>/<repo>/issues/<n>` for an owner the Kitchen launches
/// for; everything else is not found. It is not a route of its own because a three-segment route
/// would hide `public/build/assets/..`.
pub async fn show(request: Request) -> laravel::Result<Response> {
    let path = request.path();
    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();

    if let [owner, repo, number] = segments.as_slice()
        && owners::admits(owner)
        && number.parse::<u64>().is_ok_and(|number| number > 0)
        && number.chars().all(|c| c.is_ascii_digit())
        && format!("{owner}/{repo}")
            .parse::<crate::actions::github::Repository>()
            .is_ok()
    {
        return Ok(Redirect::to(format!("/{owner}/{repo}/issues/{number}"))
            .status(308)
            .into_response());
    }

    Err(laravel::abort(404))
}
