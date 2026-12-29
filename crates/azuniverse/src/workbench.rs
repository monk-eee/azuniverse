//! A container port forwards only the routes the browser uses, not the admin API.

use axum::{extract::Request, http::StatusCode, middleware::Next, response::Response};
use azuniverse_ui::paths;

pub async fn guard(request: Request, next: Next) -> Result<Response, StatusCode> {
    let path = request.uri().path();
    if !matches!(
        path,
        "/healthz"
            | "/readyz"
            | "/ui"
            | paths::STATUS
            | paths::REQUESTS
            | paths::SERVICES
            | paths::CLOCK
            | paths::CLOCK_SET
            | paths::CLOCK_ADVANCE
            | paths::CLOCK_FREEZE
            | paths::CLOCK_RESUME
            | paths::FAULTS
            | paths::CHECKPOINTS
    ) && !path.starts_with("/ui/")
        && !path.starts_with("/faults/")
        && !path.starts_with("/checkpoints/")
    {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(next.run(request).await)
}
