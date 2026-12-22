//! Tie one FileREST staging file to its creating browser's response. Never
//! enumerate a directory or infer ownership from an upload-looking name.
use super::{attach_proxy_security_headers, dispatch, filtered, json_error};
use crate::{host::HostState, storage_auth};
use axum::{
    body::Body,
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse as _, Response},
};
use azuniverse_runtime::exec;
use futures_util::{StreamExt as _, stream};
use std::{sync::Arc, time::SystemTime};
use tokio::sync::oneshot;

pub(super) const HEADER: &str = "x-azuniverse-stage";

fn identity(reply: &Response) -> Option<HeaderValue> {
    let id = reply.headers().get("x-ms-file-id")?.to_str().ok()?;
    // Create File on an existing path can reuse the file ID.
    let created = reply
        .headers()
        .get("x-ms-file-creation-time")?
        .to_str()
        .ok()?;
    HeaderValue::from_str(&format!("{id}:{created}")).ok()
}

struct File {
    host: Arc<HostState>,
    tls: bool,
    authority: String,
    path: String,
}

pub(super) async fn handle(
    host: Arc<HostState>,
    tls: bool,
    authority: String,
    path: String,
    method: Method,
    action: &HeaderValue,
    headers: &HeaderMap,
) -> Response {
    let valid = path.starts_with("/devstoreaccount1/")
        && path
            .rsplit('/')
            .next()
            .and_then(|name| name.strip_prefix(".upload-"))
            .is_some_and(|suffix| {
                suffix.len() == 32 && suffix.bytes().all(|c| c.is_ascii_hexdigit())
            });
    if !valid {
        return json_error(StatusCode::BAD_REQUEST, "invalid staging file path");
    }
    let file = File {
        host,
        tls,
        authority,
        path,
    };
    if method == Method::DELETE {
        let id = action.clone();
        return exec::spawn(async move { file.cleanup(&id).await })
            .await
            .unwrap_or_else(|_| json_error(StatusCode::BAD_GATEWAY, "file cleanup interrupted"));
    }
    let Some(length) = headers
        .get("x-ms-content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|_| method == Method::PUT && action == "create")
    else {
        return json_error(StatusCode::BAD_REQUEST, "expected a staging file length");
    };
    // Finish Create even if the tab dies while waiting for its response.
    let (send, receive) = oneshot::channel();
    drop(exec::spawn(async move {
        let prior = file.request(Method::HEAD, &[]).await;
        if prior.status() != StatusCode::NOT_FOUND {
            let _ = send.send(json_error(StatusCode::CONFLICT, "staging path unavailable"));
            return;
        }
        drop(prior);
        let created = file
            .request(
                Method::PUT,
                &[
                    ("x-ms-type", "file"),
                    ("x-ms-content-length", &length.to_string()),
                ],
            )
            .await;
        if created.status() != StatusCode::CREATED {
            let _ = send.send(filtered(created));
            return;
        }
        let Some(id) = identity(&created) else {
            let _ = send.send(json_error(
                StatusCode::BAD_GATEWAY,
                "missing staging file identity",
            ));
            return;
        };
        drop(created);
        let (hold, closed) = oneshot::channel::<()>();
        let body = stream::once(async { Ok::<_, std::io::Error>("ready") })
            .chain(stream::pending())
            .map(move |chunk| {
                let _keep_open = &hold;
                chunk
            });
        let mut reply = Response::new(Body::from_stream(body));
        reply.headers_mut().insert(HEADER, id.clone());
        attach_proxy_security_headers(reply.headers_mut());
        let _ = send.send(reply);
        let _ = closed.await;
        let status = file.cleanup(&id).await.status();
        if !status.is_success() && status != StatusCode::NOT_FOUND {
            eprintln!("File upload cleanup failed ({status})");
        }
    }));
    receive
        .await
        .unwrap_or_else(|_| json_error(StatusCode::BAD_GATEWAY, "file creation interrupted"))
}

impl File {
    async fn request(&self, method: Method, values: &[(&str, &str)]) -> Response {
        let path = if values.iter().any(|(name, _)| *name == "x-ms-lease-action") {
            format!("{}?comp=lease", self.path)
        } else {
            self.path.clone()
        };
        let mut headers = values
            .iter()
            .map(|&(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let now = self
            .host
            .clock
            .as_ref()
            .map_or_else(SystemTime::now, |clock| clock.now());
        storage_auth::maybe_sign_storage_request(
            Some("files"),
            method.as_str(),
            &path,
            &mut headers,
            0,
            now,
        );
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, &self.authority)
            .header(header::CONNECTION, "close")
            .header(header::CONTENT_LENGTH, "0");
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let Ok(request) = request.body(Body::empty()) else {
            return json_error(StatusCode::BAD_REQUEST, "invalid staging request");
        };
        dispatch(&self.host, self.tls, &self.authority, request).await
    }

    async fn cleanup(&self, id: &HeaderValue) -> Response {
        let head = self.request(Method::HEAD, &[]).await;
        if head.status() == StatusCode::NOT_FOUND {
            return StatusCode::NO_CONTENT.into_response();
        }
        if !head.status().is_success() {
            return filtered(head);
        }
        if identity(&head).as_ref() != Some(id) {
            return StatusCode::CONFLICT.into_response();
        }
        // FileREST Delete accepts a lease, not If-Match. Verify the exact
        // file ID again under that lease so a replacement cannot be deleted.
        let lease = self
            .request(
                Method::PUT,
                &[
                    ("x-ms-lease-action", "acquire"),
                    ("x-ms-lease-duration", "-1"),
                ],
            )
            .await;
        let Some(key) = lease
            .headers()
            .get("x-ms-lease-id")
            .and_then(|v| v.to_str().ok())
        else {
            return filtered(lease);
        };
        let token = ("x-ms-lease-id", key);
        let locked = self.request(Method::HEAD, &[token]).await;
        let result = if locked.status().is_success() && identity(&locked).as_ref() == Some(id) {
            self.request(Method::DELETE, &[token]).await
        } else {
            StatusCode::CONFLICT.into_response()
        };
        if !result.status().is_success() {
            let _ = self
                .request(Method::PUT, &[("x-ms-lease-action", "release"), token])
                .await;
        }
        filtered(result)
    }
}
