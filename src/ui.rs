//! Serves the compiled dashboard from inside the executable.
use axum::{
    body::Body,
    http::{header, HeaderMap, StatusCode, Uri},
    response::Response,
};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "$CARGO_MANIFEST_DIR/web/dist"]
#[allow_missing = true]
struct Assets;

fn mime(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "woff2" => "font/woff2",
        "json" => "application/json",
        "png" => "image/png",
        _ => "application/octet-stream",
    }
}

pub async fn serve(uri: Uri, headers: HeaderMap) -> Response {
    let mut path = uri.path().trim_start_matches('/');
    let exists = |p: &str| Assets::get(p).is_some() || Assets::get(&format!("{p}.gz")).is_some();
    if path.is_empty() || !exists(path) {
        if path.starts_with("assets/") {
            return Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Body::empty())
                .expect("static response");
        }
        path = "index.html"; // client-side routes
    }
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let res = Response::builder()
        .header(header::CONTENT_TYPE, mime(path))
        .header(header::CACHE_CONTROL, cache)
        .header(header::VARY, "Accept-Encoding")
        .header("X-Content-Type-Options", "nosniff")
        .header("Referrer-Policy", "same-origin")
        .header(
            "Content-Security-Policy",
            "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        );
    let gzip = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("gzip"));
    // Text assets are stored compressed only; every browser accepts gzip.
    let body = match (Assets::get(&format!("{path}.gz")), Assets::get(path)) {
        (Some(gz), _) if gzip => {
            return res
                .header(header::CONTENT_ENCODING, "gzip")
                .body(Body::from(gz.data))
                .expect("static response")
        }
        (_, Some(raw)) => Body::from(raw.data),
        (Some(_), None) => {
            return Response::builder()
                .status(StatusCode::NOT_ACCEPTABLE)
                .body("gzip support is required".into())
                .expect("static response")
        }
        (None, None) => Body::from(
            "The dashboard was not included in this build. Run `npm run build` in web/ first.",
        ),
    };
    res.body(body).expect("static response")
}
