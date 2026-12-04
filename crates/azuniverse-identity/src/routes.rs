use std::sync::Arc;

use axum::Form;
use axum::Router;
use axum::extract::rejection::{FormRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::issuer::{ClientPolicy, LocalIssuer, MintRequest};

/// Path of the experimental managed-identity endpoint (`IDENTITY_ENDPOINT`).
pub const MANAGED_IDENTITY_PATH: &str = "/metadata/identity/oauth2/token";
/// The only managed-identity `api-version` served.
pub const MANAGED_IDENTITY_API_VERSION: &str = "2019-08-01";
const MAX_FORM_BYTES: usize = 64 * 1024;

impl LocalIssuer {
    /// The issuer's HTTP routes:
    ///
    /// - `GET /.well-known/openid-configuration` and
    ///   `GET /{tenant}/v2.0/.well-known/openid-configuration`
    /// - `GET /jwks`
    /// - `POST /oauth2/v2.0/token` and `POST /{tenant}/oauth2/v2.0/token`
    ///   (`client_credentials` only)
    /// - `GET /metadata/identity/oauth2/token` when a managed identity is
    ///   configured (experimental)
    ///
    /// Serve it on a loopback listener unless the operator opts in otherwise.
    pub fn router(self: Arc<Self>) -> Router {
        let router = Router::new()
            .route("/.well-known/openid-configuration", get(openid))
            .route(
                "/{tenant}/v2.0/.well-known/openid-configuration",
                get(tenant_openid),
            )
            .route("/jwks", get(jwks))
            .route("/oauth2/v2.0/token", post(token))
            .route("/{tenant}/oauth2/v2.0/token", post(tenant_token));
        let router = if self.config.managed_identity.is_some() {
            router.route(MANAGED_IDENTITY_PATH, get(managed_identity))
        } else {
            router
        };
        router
            .layer(DefaultBodyLimit::max(MAX_FORM_BYTES))
            .with_state(self)
    }
}

fn json_response(status: StatusCode, body: &Value) -> Response {
    (
        status,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        body.to_string(),
    )
        .into_response()
}

fn oauth_error(status: StatusCode, code: &str, description: &str) -> Response {
    json_response(
        status,
        &json!({ "error": code, "error_description": description }),
    )
}

async fn openid(State(issuer): State<Arc<LocalIssuer>>) -> Response {
    json_response(StatusCode::OK, &issuer.openid_configuration())
}

async fn tenant_openid(
    State(issuer): State<Arc<LocalIssuer>>,
    Path(tenant): Path<String>,
) -> Response {
    if tenant != issuer.config.tenant {
        return oauth_error(StatusCode::NOT_FOUND, "invalid_tenant", "unknown tenant");
    }
    openid(State(issuer)).await
}

async fn jwks(State(issuer): State<Arc<LocalIssuer>>) -> Response {
    json_response(StatusCode::OK, &issuer.jwks())
}

#[derive(Deserialize)]
struct TokenForm {
    grant_type: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
    scope: Option<String>,
}

async fn tenant_token(
    State(issuer): State<Arc<LocalIssuer>>,
    Path(tenant): Path<String>,
    form: Result<Form<TokenForm>, FormRejection>,
) -> Response {
    if tenant != issuer.config.tenant {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_tenant", "unknown tenant");
    }
    token(State(issuer), form).await
}

async fn token(
    State(issuer): State<Arc<LocalIssuer>>,
    form: Result<Form<TokenForm>, FormRejection>,
) -> Response {
    let form = match form {
        Ok(Form(form)) => form,
        Err(rejection) if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return oauth_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "invalid_request",
                "the request body is too large",
            );
        }
        Err(_) => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "the body must be application/x-www-form-urlencoded",
            );
        }
    };
    if form.grant_type.as_deref() != Some("client_credentials") {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "only client_credentials is supported",
        );
    }
    let (Some(client_id), Some(secret)) = (form.client_id, form.client_secret) else {
        return oauth_error(
            StatusCode::UNAUTHORIZED,
            "invalid_client",
            "client_id and client_secret are required",
        );
    };
    let roles = match &issuer.config.clients {
        ClientPolicy::AnyClient => Vec::new(),
        ClientPolicy::Registered(clients) => {
            let found = clients
                .iter()
                .find(|client| client.client_id == client_id && client.secret.matches(&secret));
            let Some(client) = found else {
                return oauth_error(
                    StatusCode::UNAUTHORIZED,
                    "invalid_client",
                    "client authentication failed",
                );
            };
            client.roles.clone()
        }
    };
    let Some(audience) = form
        .scope
        .as_deref()
        .and_then(|scope| {
            scope
                .split_whitespace()
                .find_map(|item| item.strip_suffix("/.default"))
        })
        .filter(|audience| !audience.is_empty())
    else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_scope",
            "scope must name a resource ending in /.default",
        );
    };
    let request = MintRequest {
        audience: audience.to_owned(),
        object_id: client_id.clone(),
        app_id: Some(client_id),
        roles,
        ..MintRequest::default()
    };
    match issuer.mint(&request) {
        Ok(minted) => json_response(
            StatusCode::OK,
            &json!({
                "token_type": "Bearer",
                "expires_in": minted.expires_in,
                "ext_expires_in": minted.expires_in,
                "access_token": minted.access_token,
            }),
        ),
        Err(_) => oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "could not sign the token",
        ),
    }
}

#[derive(Deserialize)]
struct IdentityQuery {
    resource: Option<String>,
    #[serde(rename = "api-version")]
    api_version: Option<String>,
}

async fn managed_identity(
    State(issuer): State<Arc<LocalIssuer>>,
    headers: HeaderMap,
    query: Result<Query<IdentityQuery>, QueryRejection>,
) -> Response {
    let Some(identity) = &issuer.config.managed_identity else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(presented) = headers.get("x-identity-header") else {
        return oauth_error(
            StatusCode::UNAUTHORIZED,
            "invalid_request",
            "X-IDENTITY-HEADER is required",
        );
    };
    if !presented
        .to_str()
        .is_ok_and(|value| identity.header_secret.matches(value))
    {
        return oauth_error(
            StatusCode::FORBIDDEN,
            "invalid_request",
            "X-IDENTITY-HEADER does not match",
        );
    }
    let Ok(Query(query)) = query else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "the query string is invalid",
        );
    };
    if query.api_version.as_deref() != Some(MANAGED_IDENTITY_API_VERSION) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "api-version must be 2019-08-01",
        );
    }
    let Some(resource) = query.resource.filter(|resource| !resource.is_empty()) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "resource is required",
        );
    };
    let request = MintRequest {
        audience: resource.trim_end_matches("/.default").to_owned(),
        object_id: identity.object_id.clone(),
        app_id: Some(identity.client_id.clone()),
        roles: identity.roles.clone(),
        ..MintRequest::default()
    };
    match issuer.mint(&request) {
        Ok(minted) => json_response(
            StatusCode::OK,
            &json!({
                "access_token": minted.access_token,
                "expires_on": minted.expires_on.to_string(),
                "resource": resource,
                "token_type": "Bearer",
                "client_id": identity.client_id,
            }),
        ),
        Err(_) => oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "could not sign the token",
        ),
    }
}
