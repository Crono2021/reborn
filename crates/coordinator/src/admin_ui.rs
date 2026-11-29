//! Admin UI entry point. The full SPA (apps/admin) will be embedded here;
//! until then a minimal page documents the API.

use axum::http::header;
use axum::response::{IntoResponse, Response};

const INDEX: &str = r#"<!doctype html><html lang="es"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1"><title>reborn coordinator</title></head>
<body style="font-family:system-ui;max-width:40rem;margin:2rem auto;padding:0 1rem">
<h1>reborn coordinator</h1><p>API en <code>/api/v1/</code>. El panel de administración se servirá aquí.</p>
</body></html>"#;

pub fn index() -> Response {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], INDEX).into_response()
}
