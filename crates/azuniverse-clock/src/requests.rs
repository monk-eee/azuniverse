use std::borrow::Cow;

use crate::{TestClock, parse_duration, parse_instant};

/// The paths [`answer_clock_request`] answers: the state, then the four that
/// change the clock.
pub const CLOCK_PATHS: [&str; 5] = [
    "/clock",
    "/clock/set",
    "/clock/advance",
    "/clock/freeze",
    "/clock/resume",
];

/// The answer to a test clock request, for the caller to send as JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ClockReply {
    /// 200, 400, 404 or 405.
    pub status: u16,
    /// The methods the path accepts, set with 405.
    pub allow: Option<&'static str>,
    /// The clock's state, or `{"error": "..."}`.
    pub json: String,
}

/// Answers a request to one of the [`CLOCK_PATHS`], or returns `None` for any
/// other path. `query` is the part after `?`, still percent-encoded.
///
/// This checks neither who sent the request nor whether the user asked for a
/// test clock. Products call `TestClockRoutes` in `azuniverse-runtime`, which
/// does both first.
pub fn answer_clock_request(
    method: &str,
    path: &str,
    query: Option<&str>,
    clock: Option<&TestClock>,
) -> Option<ClockReply> {
    if !CLOCK_PATHS.contains(&path) {
        return None;
    }
    let Some(clock) = clock else {
        return Some(error(404, "the test clock is off"));
    };
    let (allowed, allow): (&[&str], _) = if path == "/clock" {
        (&["GET", "HEAD"], "GET, HEAD")
    } else {
        (&["POST"], "POST")
    };
    if !allowed.contains(&method) {
        return Some(ClockReply {
            allow: Some(allow),
            ..error(405, &format!("use {allow}"))
        });
    }
    let query = query.unwrap_or_default();
    let changed = match path {
        "/clock/set" => parameter(query, "at", parse_instant).map(|at| clock.set(at)),
        "/clock/advance" => parameter(query, "by", parse_duration).map(|by| clock.advance(by)),
        "/clock/freeze" => {
            clock.freeze();
            Ok(())
        }
        "/clock/resume" => {
            clock.resume();
            Ok(())
        }
        _ => Ok(()),
    };
    Some(match changed {
        Ok(()) => ClockReply {
            status: 200,
            allow: None,
            json: clock.state().to_json(),
        },
        Err(message) => error(400, &message),
    })
}

fn error(status: u16, message: &str) -> ClockReply {
    let mut json = String::from("{\"error\":\"");
    for c in message.chars() {
        match c {
            '"' | '\\' => json.extend(['\\', c]),
            c if c.is_control() => json.push(' '),
            c => json.push(c),
        }
    }
    json.push_str("\"}");
    ClockReply {
        status,
        allow: None,
        json,
    }
}

/// The value of the only parameter called `name`.
fn parameter<T, E: std::fmt::Display>(
    query: &str,
    name: &str,
    parse: impl FnOnce(&str) -> Result<T, E>,
) -> Result<T, String> {
    let mut values = query
        .split('&')
        .map(|pair| pair.split_once('=').unwrap_or((pair, "")))
        .filter(|(key, _)| decode(key).is_some_and(|key| key == name))
        .map(|(_, value)| value);
    let value = values
        .next()
        .ok_or_else(|| format!("the query needs `{name}`"))?;
    if values.next().is_some() {
        return Err(format!("`{name}` is given more than once"));
    }
    let value = decode(value).ok_or_else(|| format!("`{name}` is not valid percent-encoding"))?;
    parse(&value).map_err(|problem| format!("`{name}`: {problem}"))
}

/// Decodes a form-encoded name or value, in which `+` is a space.
fn decode(text: &str) -> Option<Cow<'_, str>> {
    if !text.contains(['%', '+']) {
        return Some(Cow::Borrowed(text));
    }
    let mut decoded = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        decoded.push(match byte {
            b'+' => b' ',
            b'%' => hex(bytes.next()?)? << 4 | hex(bytes.next()?)?,
            byte => byte,
        });
    }
    String::from_utf8(decoded).ok().map(Cow::Owned)
}

fn hex(digit: u8) -> Option<u8> {
    char::from(digit)
        .to_digit(16)
        .and_then(|value| u8::try_from(value).ok())
}

#[cfg(test)]
#[path = "requests_tests.rs"]
mod tests;
