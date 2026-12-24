mod fs;
mod metadata;
mod path;
mod reader;
#[cfg(test)]
mod tests;
mod upload;

use axum::body::Body;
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
use drive_api::{
    drive_client::DriveClient, service::DriveService, stored_credentials::StoredCredentials,
    write_staging::WriteStaging,
};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use subtle::ConstantTimeEq;
use tokio::sync::RwLock;

pub struct WriteContext {
    pub service: Arc<dyn DriveService>,
    pub credentials: Arc<RwLock<StoredCredentials>>,
    pub client: Arc<dyn DriveClient>,
    pub staging: Arc<dyn WriteStaging>,
}

#[derive(Clone)]
pub struct DriveFs {
    pub writes: Option<Arc<WriteContext>>,
    pub overwrite: bool,
    pub target: ScopeTarget,
    pub repo: Arc<dyn MetadataRepository>,
    pub cache: Arc<dyn BlockCache>,
}

pub fn router(fs: DriveFs, auth: Option<(String, String)>) -> Router {
    let expected = auth.map(|(u, p)| Sha256::digest(format!("{u}:{p}")));
    let writable = fs.writes.is_some() && !fs.target.read_only;
    let locks = dav_server::memls::MemLs::new();
    let build = |overwrite| {
        let mut backend = fs.clone();
        backend.overwrite = overwrite;
        let builder = DavHandler::builder().filesystem(Box::new(backend));
        if writable {
            builder.locksystem(locks.clone()).build_handler()
        } else {
            builder.methods(DavMethodSet::WEBDAV_RO).build_handler()
        }
    };
    let handlers = [build(false), build(true)];
    Router::new().fallback(move |req: Request| {
        let overwrite = req.headers().get("overwrite").is_none_or(|v| v == "T");
        let handler = handlers[usize::from(overwrite)].clone();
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
            let patch = req.method() == "PROPPATCH";
            if writable
                && matches!(req.method().as_str(), "COPY" | "MOVE")
                && req
                    .headers()
                    .get("overwrite")
                    .is_some_and(|v| v != "T" && v != "F")
            {
                return StatusCode::BAD_REQUEST.into_response();
            }
            let req = if writable && req.method() == "PUT" {
                checked_upload(req)
            } else {
                req
            };
            let mut response = handler.handle(req).await.into_response();
            if patch && response.status() == StatusCode::MULTI_STATUS {
                // dav-server deliberately acknowledges unsupported Win32 properties.
                // This backend stores no dead properties, so never claim success.
                let (mut parts, body) = response.into_parts();
                let Ok(xml) = axum::body::to_bytes(body, 1024 * 1024).await else {
                    return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                };
                parts.headers.remove(header::CONTENT_LENGTH);
                let xml = String::from_utf8_lossy(&xml).replace(
                    "<D:status>HTTP/1.1 200 OK</D:status>",
                    "<D:status>HTTP/1.1 403 Forbidden</D:status>",
                );
                return axum::response::Response::from_parts(parts, Body::from(xml));
            }
            if options && !writable && response.status().is_success() {
                response.headers_mut().insert(
                    header::ALLOW,
                    header::HeaderValue::from_static("OPTIONS, HEAD, GET, PROPFIND"),
                );
            }
            response
        }
    })
}

// dav-server flushes the file before checking Content-Length. Signal mismatches
// as body errors instead, so an incomplete upload cannot reach commit.
fn checked_upload(req: Request) -> Request {
    let Some(size) = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return req;
    };
    req.map(|body| {
        Body::from_stream(futures_util::stream::try_unfold(
            (body.into_data_stream(), size),
            |(mut stream, left)| async move {
                match stream
                    .next()
                    .await
                    .transpose()
                    .map_err(std::io::Error::other)?
                {
                    None if left == 0 => Ok(None),
                    Some(chunk) if chunk.len() as u64 <= left => {
                        let remaining = left - chunk.len() as u64;
                        Ok(Some((chunk, (stream, remaining))))
                    }
                    _ => Err(std::io::Error::other("Invalid upload length")),
                }
            },
        ))
    })
}

pub async fn serve(
    listener: tokio::net::TcpListener,
    fs: DriveFs,
    auth: Option<(String, String)>,
) -> std::io::Result<()> {
    axum::serve(listener, router(fs, auth)).await
}
