// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! The phone page (plan task 11): `web/index.html`, embedded at build time and served at `/` on
//! both listeners. It reads the same API from the agent that served it, so it needs no network
//! beyond its own origin, and its Content-Security-Policy says so.

use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};

pub const INDEX: &str = include_str!("../../../../web/index.html");
/// The page's icons: `assets/icon.svg` for browsers, a 180 px PNG of it for a phone's home screen.
pub const FAVICON: &str = include_str!("../../../../assets/icon.svg");
pub const TOUCH_ICON: &[u8] = include_bytes!("../../../../web/apple-touch-icon.png");

/// SHA-256 of the page's inline `<style>` and `<script>`, base64. The test
/// `phone_page_csp_hashes_match` recomputes them and prints the new values after an edit.
const STYLE_SHA256: &str = "msIRxwh3ff5BK4AnXVcOxxCk6l7dsNzZoI2P4FTCgAI=";
const SCRIPT_SHA256: &str = "PzCKtllULz2NTuoQdlSOBDi7yju8eab2yFfqGSRaTKI=";

fn csp() -> String {
    format!(
        "default-src 'none'; script-src 'sha256-{SCRIPT_SHA256}'; \
         style-src 'sha256-{STYLE_SHA256}'; connect-src 'self'; img-src 'self'; \
         base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    )
}

pub async fn index() -> Response {
    let mut res = INDEX.into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_str(&csp()).expect("an ASCII policy"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    res
}

pub async fn favicon() -> Response {
    icon("image/svg+xml", FAVICON.as_bytes())
}

pub async fn touch_icon() -> Response {
    icon("image/png", TOUCH_ICON)
}

/// A static image: cached for a day, and inert even if opened on its own.
fn icon(content_type: &'static str, body: &'static [u8]) -> Response {
    let mut res = body.into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("max-age=86400"),
    );
    res
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use sha2::{Digest, Sha256};

    /// The text between `<tag>` and `</tag>`, exactly as the browser hashes it.
    fn inline(tag: &str) -> &'static str {
        let open = format!("<{tag}>");
        let start = super::INDEX.find(&open).expect("an inline block") + open.len();
        let end = super::INDEX[start..]
            .find(&format!("</{tag}>"))
            .expect("a closing tag");
        assert_eq!(
            super::INDEX.matches(&open).count(),
            1,
            "one inline <{tag}> only"
        );
        &super::INDEX[start..start + end]
    }

    fn hash(text: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(Sha256::digest(text.as_bytes()))
    }

    #[test]
    fn phone_page_csp_hashes_match() {
        let (style, script) = (hash(inline("style")), hash(inline("script")));
        assert!(
            style == super::STYLE_SHA256 && script == super::SCRIPT_SHA256,
            "web/index.html changed: set STYLE_SHA256 = {style:?} and SCRIPT_SHA256 = {script:?} \
             in crates/treile/src/server/page.rs"
        );
    }
}
