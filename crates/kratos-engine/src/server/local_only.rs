use axum::extract::Request;
use axum::http::HeaderMap;
use axum::http::header::{HOST, ORIGIN};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::ApiError;

const LOCAL_HOSTNAMES: [&str; 3] = ["localhost", "127.0.0.1", "[::1]"];

pub(super) async fn refuse_other_hosts(request: Request, next: Next) -> Response {
    if !is_local_request(request.headers()) {
        return ApiError::forbidden().into_response();
    }
    next.run(request).await
}

fn is_local_request(headers: &HeaderMap) -> bool {
    let host_is_local = headers
        .get(HOST)
        .and_then(|host| host.to_str().ok())
        .is_some_and(is_local_authority);
    let origin_is_local = headers.get(ORIGIN).is_none_or(|origin| {
        origin
            .to_str()
            .ok()
            .and_then(origin_authority)
            .is_some_and(is_local_authority)
    });
    host_is_local && origin_is_local
}

fn is_local_authority(authority: &str) -> bool {
    let authority = authority.to_ascii_lowercase();
    let host = match authority.rsplit_once(':') {
        Some((host, port))
            if !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            host
        }
        _ => &authority,
    };
    LOCAL_HOSTNAMES.contains(&host)
}

fn origin_authority(origin: &str) -> Option<&str> {
    origin
        .split_once("://")
        .map(|(_scheme, authority)| authority)
}
