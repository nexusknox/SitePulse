//! Access control for the admin interface.
//!
//! Every page in SitePulse is part of the admin interface: it lists the
//! monitored URLs and can add, change or delete them. All pages therefore
//! require the administrator's username and password, sent with HTTP Basic
//! authentication. Browsers show their own login prompt and resend the
//! credentials with every request, so no session handling is needed.
//!
//! Basic authentication sends the password with every request, so outside
//! a trusted network SitePulse must be served over HTTPS (see the README's
//! deployment section).
//!
//! Because the browser attaches the credentials automatically, a malicious
//! website could try to make a logged-in browser submit SitePulse's forms
//! (cross-site request forgery). [`reject_cross_site`] refuses such
//! requests.

use std::fmt;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use subtle::ConstantTimeEq;

use crate::handlers::error_page;

/// The administrator's login. `Debug` never prints the password.
#[derive(Clone)]
pub struct AdminCredentials {
    username: String,
    password: String,
}

impl AdminCredentials {
    pub fn new(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            password: password.into(),
        }
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    /// Whether an `Authorization` header carries these credentials.
    ///
    /// The comparison runs in constant time (`subtle::ConstantTimeEq`), so
    /// response timing doesn't reveal how many leading characters of a
    /// guess were right. Both fields are always compared, and the results
    /// combined with `&` rather than `&&`, for the same reason.
    pub fn matches(&self, authorization: Option<&HeaderValue>) -> bool {
        let Some((username, password)) = authorization.and_then(parse_basic) else {
            return false;
        };
        let user_ok = username.as_bytes().ct_eq(self.username.as_bytes());
        let pass_ok = password.as_bytes().ct_eq(self.password.as_bytes());
        bool::from(user_ok & pass_ok)
    }
}

impl fmt::Debug for AdminCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdminCredentials")
            .field("username", &self.username)
            .field("password", &"[redacted]")
            .finish()
    }
}

/// Decodes `Basic <base64(username:password)>`.
fn parse_basic(value: &HeaderValue) -> Option<(String, String)> {
    let value = value.to_str().ok()?;
    let (scheme, encoded) = value.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let decoded = STANDARD.decode(encoded.trim()).ok()?;
    let decoded = String::from_utf8(decoded).ok()?;
    let (username, password) = decoded.split_once(':')?;
    Some((username.to_owned(), password.to_owned()))
}

/// Middleware: lets the request through only with valid admin credentials.
///
/// Without them the response is `401 Unauthorized` with a
/// `WWW-Authenticate` header, which makes the browser ask for a login.
pub async fn require_admin(
    State(admin): State<Arc<AdminCredentials>>,
    request: Request,
    next: Next,
) -> Response {
    let authorization = request.headers().get(header::AUTHORIZATION);
    if admin.matches(authorization) {
        return next.run(request).await;
    }
    // A request without credentials is normally just the browser's first
    // attempt before showing the login prompt; only wrong ones are logged.
    if authorization.is_some() {
        tracing::warn!(path = %request.uri().path(), "rejected invalid admin credentials");
    }
    let mut response = error_page(
        StatusCode::UNAUTHORIZED,
        "Sign in with the SitePulse administrator username and password.",
    );
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static(r#"Basic realm="SitePulse", charset="UTF-8""#),
    );
    response
}

/// Middleware: refuses state-changing requests sent by other websites.
///
/// Browsers label every request with where it came from. `Sec-Fetch-Site`
/// (all current browsers) says whether it was same-origin; older browsers
/// send an `Origin` header on POSTs, which must match the `Host` the
/// request was sent to. Requests with neither header don't come from a
/// browser page (e.g. `curl`) and are allowed; they can't carry a
/// victim's credentials. GET requests never change anything, so they are
/// not checked.
pub async fn reject_cross_site(request: Request, next: Next) -> Response {
    let safe_method = matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    if safe_method || is_same_origin(request.headers()) {
        return next.run(request).await;
    }
    tracing::warn!(
        method = %request.method(),
        path = %request.uri().path(),
        "rejected cross-site request"
    );
    error_page(
        StatusCode::FORBIDDEN,
        "This request came from another website and was blocked. \
         Open SitePulse directly and try again.",
    )
}

fn is_same_origin(headers: &HeaderMap) -> bool {
    if let Some(site) = headers.get("sec-fetch-site") {
        // "none" means the user typed the URL or used a bookmark.
        return matches!(site.as_bytes(), b"same-origin" | b"none");
    }
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let (Ok(origin), Some(Ok(host))) = (
        origin.to_str(),
        headers.get(header::HOST).map(HeaderValue::to_str),
    ) else {
        return false;
    };
    // `Origin` is `scheme://host[:port]`; compare the authority part with
    // the `Host` header. "null" (sandboxed or privacy-sensitive contexts)
    // has no authority and is refused.
    origin
        .split_once("://")
        .is_some_and(|(_, authority)| authority.eq_ignore_ascii_case(host))
}

/// Middleware: adds headers that limit what browsers allow the pages to do.
///
/// - `Content-Security-Policy`: only SitePulse's own scripts, styles and
///   images may load, forms may only submit to SitePulse, and no other
///   site may embed the pages in a frame (clickjacking).
/// - `X-Frame-Options`: the same frame rule for older browsers.
/// - `X-Content-Type-Options`: browsers must not guess content types.
/// - `Referrer-Policy`: monitored URLs in page addresses are not leaked to
///   other sites.
pub async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data:; object-src 'none'; \
             base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
        ),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn basic(raw: &str) -> HeaderValue {
        HeaderValue::from_str(&format!("Basic {}", STANDARD.encode(raw))).unwrap()
    }

    #[test]
    fn accepts_only_exact_credentials() {
        let admin = AdminCredentials::new("admin", "correct horse");
        assert!(admin.matches(Some(&basic("admin:correct horse"))));
        assert!(!admin.matches(Some(&basic("admin:correct hors"))));
        assert!(!admin.matches(Some(&basic("admin:correct horse!"))));
        assert!(!admin.matches(Some(&basic("Admin:correct horse"))));
        assert!(!admin.matches(Some(&basic("admin"))));
        assert!(!admin.matches(Some(&basic(":"))));
        assert!(!admin.matches(None));
        assert!(!admin.matches(Some(&HeaderValue::from_static("Bearer abc"))));
        assert!(!admin.matches(Some(&HeaderValue::from_static("Basic not-base64!"))));
    }

    #[test]
    fn password_may_contain_colons() {
        let admin = AdminCredentials::new("admin", "a:b:c");
        assert!(admin.matches(Some(&basic("admin:a:b:c"))));
    }

    #[test]
    fn scheme_is_case_insensitive() {
        let admin = AdminCredentials::new("admin", "pw");
        let value =
            HeaderValue::from_str(&format!("basic {}", STANDARD.encode("admin:pw"))).unwrap();
        assert!(admin.matches(Some(&value)));
    }

    #[test]
    fn debug_hides_password() {
        let text = format!("{:?}", AdminCredentials::new("admin", "s3cret-value"));
        assert!(text.contains("admin"));
        assert!(!text.contains("s3cret-value"));
    }

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, HeaderValue::from_static(value));
        }
        map
    }

    #[test]
    fn same_origin_detection() {
        assert!(is_same_origin(&headers(&[])));
        assert!(is_same_origin(&headers(&[(
            "sec-fetch-site",
            "same-origin"
        )])));
        assert!(is_same_origin(&headers(&[("sec-fetch-site", "none")])));
        assert!(!is_same_origin(&headers(&[(
            "sec-fetch-site",
            "cross-site"
        )])));
        assert!(!is_same_origin(&headers(&[(
            "sec-fetch-site",
            "same-site"
        )])));
        assert!(is_same_origin(&headers(&[
            ("origin", "http://127.0.0.1:3000"),
            ("host", "127.0.0.1:3000"),
        ])));
        assert!(!is_same_origin(&headers(&[
            ("origin", "https://evil.example"),
            ("host", "127.0.0.1:3000"),
        ])));
        assert!(!is_same_origin(&headers(&[
            ("origin", "null"),
            ("host", "127.0.0.1:3000"),
        ])));
        assert!(!is_same_origin(&headers(&[("origin", "http://a.example")])));
    }
}
