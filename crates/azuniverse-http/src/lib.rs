//! Ring-only outbound HTTP. Callers must validate outbound destinations; a pinned client
//! uses exactly the supplied socket, which must already have passed the caller's policy.

mod policy;
mod transport;

pub use bytesbuf::BytesView;
pub use fetch::{HttpClient, HttpError, HttpResponse};
pub use policy::{GetError, GetPolicy};
pub use seatbelt_http;
pub use templated_uri::Uri;
pub use transport::{client, pinned_client};

/// Coalesces concurrent refreshes for the same key without caching completed results.
/// Scope each merger to one trust domain and include the resource identity in the key.
pub use uniflight::Merger as Refresh;
