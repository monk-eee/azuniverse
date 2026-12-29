//! The test clock routes every product and the host answer alike (ADR-0020).

use azuniverse_clock::{ClockReply, TestClock, answer_clock_request};
use hyper::header::{ALLOW, CONTENT_TYPE, HeaderMap, HeaderValue};
use hyper::{Method, Response, StatusCode, Uri};

use crate::{AdminAccess, AdminAuth, TestClockSetting};

/// `GET /clock` and `POST /clock/set`, `/clock/advance`, `/clock/freeze` and
/// `/clock/resume` for an admin listener.
///
/// Each request is checked in this order: whether another website sent it (403),
/// whether it has the admin token (401), whether the user turned on
/// `--test-clock` (404), and only then what it asks
/// for. A product that keeps its own handler for one of these paths calls
/// [`Self::answer`] from it, because `axum` doesn't accept a path twice.
///
/// `--test-clock` itself still needs a loopback listener, see
/// [`validate_bind_safety`](crate::validate_bind_safety).
#[derive(Clone, Debug)]
pub struct TestClockRoutes {
    setting: TestClockSetting,
    clock: Option<TestClock>,
    access: AdminAccess,
    auth: AdminAuth,
}

impl TestClockRoutes {
    /// Routes for `clock`, which `setting` turns on. Pass the setting even if the
    /// product always has a clock internally. `access` is the listener's own
    /// policy, with the names from `--allow-admin-host`, and `auth` checks the
    /// admin token.
    pub fn new(
        setting: TestClockSetting,
        clock: Option<TestClock>,
        access: AdminAccess,
        auth: AdminAuth,
    ) -> Self {
        Self {
            setting,
            clock,
            access,
            auth,
        }
    }

    /// The answer to a request, or `None` if its path isn't a clock route.
    ///
    /// The body is ignored. A server that hasn't read it passes it to
    /// [`discard_body`](crate::discard_body) before replying.
    pub fn answer(
        &self,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
    ) -> Option<Response<String>> {
        if !azuniverse_clock::CLOCK_PATHS.contains(&uri.path()) {
            return None;
        }
        if let Err(refusal) = self.access.check(uri, headers) {
            return Some(respond(StatusCode::FORBIDDEN, refusal.to_json()));
        }
        if let Err(refusal) = self.auth.check(uri.path(), headers) {
            return Some(refusal.into_response());
        }
        let clock = self.clock.as_ref().filter(|_| self.setting.is_enabled());
        let reply = answer_clock_request(method.as_str(), uri.path(), uri.query(), clock)?;
        let ClockReply {
            status,
            allow,
            json,
            ..
        } = reply;
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut response = respond(status, json);
        if let Some(allow) = allow {
            let allow = HeaderValue::from_static(allow);
            response.headers_mut().insert(ALLOW, allow);
        }
        Some(response)
    }

    /// The five routes, for [`Admin::with_routes`](crate::Admin::with_routes).
    #[cfg(feature = "axum")]
    pub fn into_router(self) -> axum::Router {
        let routes = std::sync::Arc::new(self);
        azuniverse_clock::CLOCK_PATHS
            .into_iter()
            .fold(axum::Router::new(), |router, path| {
                router.route(path, axum::routing::any(handle))
            })
            .with_state(routes)
    }
}

#[cfg(feature = "axum")]
async fn handle(
    axum::extract::State(routes): axum::extract::State<std::sync::Arc<TestClockRoutes>>,
    request: axum::extract::Request,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;

    let reply = routes.answer(request.method(), request.uri(), request.headers());
    crate::discard_body(request.into_body()).await;
    reply.map_or_else(
        || StatusCode::NOT_FOUND.into_response(),
        |r| r.into_response(),
    )
}

fn respond(status: StatusCode, json: String) -> Response<String> {
    let mut response = Response::new(json);
    *response.status_mut() = status;
    let json = HeaderValue::from_static("application/json");
    response.headers_mut().insert(CONTENT_TYPE, json);
    response
}

#[cfg(test)]
#[path = "clock_routes_tests.rs"]
mod tests;
