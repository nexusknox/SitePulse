//! Helpers shared by the HTTP integration tests.
//!
//! Each file in `tests/` is compiled as its own crate; files that need these
//! helpers declare `mod common;`.

#![allow(dead_code)]

use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderValue, header};
use sitepulse::auth::AdminCredentials;

pub const ADMIN_USER: &str = "admin";
pub const ADMIN_PASSWORD: &str = "test-password";
/// `Basic base64("admin:test-password")`.
pub const ADMIN_AUTH: &str = "Basic YWRtaW46dGVzdC1wYXNzd29yZA==";

/// The admin login used by every test app.
pub fn admin() -> Arc<AdminCredentials> {
    Arc::new(AdminCredentials::new(ADMIN_USER, ADMIN_PASSWORD))
}

/// Wraps a router so every request is sent with the admin login, as a
/// signed-in browser would. Tests about authentication itself use the
/// router without this wrapper.
pub fn signed_in(router: Router) -> Router {
    router.layer(axum::middleware::map_request(
        |mut request: Request| async move {
            request
                .headers_mut()
                .entry(header::AUTHORIZATION)
                .or_insert(HeaderValue::from_static(ADMIN_AUTH));
            request
        },
    ))
}
