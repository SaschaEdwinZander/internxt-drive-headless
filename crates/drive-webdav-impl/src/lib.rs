mod fs;
#[cfg(test)]
mod tests;

use axum::{
    Router,
    extract::Request,
    http::{StatusCode, header},
    response::IntoResponse,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use dav_server::{DavHandler, DavMethodSet};
use drive_api::{
    block_cache::BlockCache, domain_model::ScopeTarget, metadata_repository::MetadataRepository,
};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use subtle::ConstantTimeEq;

#[derive(Clone)]
pub struct DriveFs {
    pub target: ScopeTarget,
    pub repo: Arc<dyn MetadataRepository>,
    pub cache: Arc<dyn BlockCache>,
}

pub fn router(fs: DriveFs, auth: Option<(String, String)>) -> Router {
    let expected = auth.map(|(u, p)| Sha256::digest(format!("{u}:{p}")));
    let handler = DavHandler::builder()
        .filesystem(Box::new(fs))
        .methods(DavMethodSet::WEBDAV_RO)
        .build_handler();
    Router::new().fallback(move |req: Request| {
        let handler = handler.clone();
        async move {
            if let Some(expected) = expected {
                let valid = req
                    .headers()
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.split_once(' '))
                    .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
                    .and_then(|(_, value)| STANDARD.decode(value).ok())
                    .is_some_and(|value| {
                        bool::from(Sha256::digest(value)[..].ct_eq(&expected[..]))
                    });
                if !valid {
                    return (
                        StatusCode::UNAUTHORIZED,
                        [(
                            header::WWW_AUTHENTICATE,
                            "Basic realm=\"Internxt\", charset=\"UTF-8\"",
                        )],
                    )
                        .into_response();
                }
            }
            let options = req.method() == "OPTIONS";
            let mut response = handler.handle(req).await.into_response();
            if options && response.status().is_success() {
                response.headers_mut().insert(
                    header::ALLOW,
                    header::HeaderValue::from_static("OPTIONS, HEAD, GET, PROPFIND"),
                );
            }
            response
        }
    })
}

pub async fn serve(
    listener: tokio::net::TcpListener,
    fs: DriveFs,
    auth: Option<(String, String)>,
) -> std::io::Result<()> {
    axum::serve(listener, router(fs, auth)).await
}
