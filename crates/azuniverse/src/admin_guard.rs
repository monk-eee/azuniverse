//! Restrict the browser authority on the whole listener, including non-UI routes.

use axum::{
    extract::{Request, State},
    http::{StatusCode, header, uri::Authority},
    middleware::Next,
    response::Response,
};
use azuniverse_ui::is_loopback_host;

pub fn extra_host(value: &str) -> Result<String, &'static str> {
    if value.len() > 253
        || !value.split('.').all(|part| {
            (1..=63).contains(&part.len())
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return Err("use an exact host name without a scheme, wildcard, port or path");
    }
    Ok(value.to_owned())
}

#[derive(Clone)]
pub struct Policy {
    pub port: u16,
    pub extra_hosts: Vec<String>,
}

impl Policy {
    fn accepts(&self, request: &Request) -> bool {
        let mut hosts = request.headers().get_all(header::HOST).iter();
        let Some(host) = hosts.next().and_then(|value| value.to_str().ok()) else {
            return false;
        };
        let Ok(authority) = host.parse::<Authority>() else {
            return false;
        };
        let name = authority.host();
        if hosts.next().is_some()
            || (!is_loopback_host(name)
                && !self
                    .extra_hosts
                    .iter()
                    .any(|h| h.eq_ignore_ascii_case(name)))
            || !(host.eq_ignore_ascii_case(&format!("{name}:{}", self.port))
                || self.port == 80 && host.eq_ignore_ascii_case(name))
        {
            return false;
        }
        let mut origins = request.headers().get_all(header::ORIGIN).iter();
        let Some(origin) = origins.next() else {
            return true;
        };
        origins.next().is_none()
            && origin.to_str().ok().is_some_and(|value| {
                value.eq_ignore_ascii_case(&format!("http://{host}"))
                    || self.port == 80 && value.eq_ignore_ascii_case(&format!("http://{name}"))
            })
    }
}

pub async fn guard(
    State(policy): State<Policy>,
    request: Request,
    next: Next,
) -> Result<Response, (StatusCode, String)> {
    if !policy.accepts(&request) {
        return Err((
            StatusCode::FORBIDDEN,
            format!(
                "Use http://127.0.0.1:{} with a single Host and a matching Origin if present.",
                policy.port
            ),
        ));
    }
    Ok(next.run(request).await)
}
