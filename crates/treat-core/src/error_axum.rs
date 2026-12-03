use crate::{ApiError, ApiErrorCode, ApiErrorHandler, NoData};
use axum::http::StatusCode;
use std::sync::Arc;

impl<C: ApiErrorCode> axum::response::IntoResponse for ApiError<C> {
    fn into_response(self) -> axum::response::Response {
        // Reads the transport status set via `with_status`/`with_code_status`
        // (default 200), matching the actix and poem adapters. A bogus value
        // falls back to the default rather than a 5xx — see `resolve_status`.
        let status = StatusCode::from_u16(crate::resolve_status(self.status())).unwrap_or(StatusCode::OK);
        // Same builder as the actix adapter, so both frameworks emit identical JSON.
        let failure = self.into_api_response::<NoData>();
        let mut response = (status, axum::Json(failure)).into_response();
        #[cfg(feature = "rpc-status-header")]
        response.headers_mut().insert(
            axum::http::HeaderName::from_static(crate::rpc_status::X_RPC_STATUS),
            axum::http::HeaderValue::from_static(crate::rpc_status::ERROR),
        );
        response_put_api_error(&mut response, self);
        response
    }
}

/// Pull the type-erased error back out of an axum response's extensions.
///
/// Returns `Some` for a response built from an [`ApiError`] — the adapter
/// stashes it on the way out so middleware and observability layers can read the
/// `code`, `status` and raise `location` without knowing the concrete code type —
/// and for one whose builder put an error there with [`response_put_api_error`].
///
/// The actix and poem adapters stash the same value; reach it with
/// [`response_get_api_error_actix`](crate::response_get_api_error_actix) /
/// [`response_get_api_error_poem`](crate::response_get_api_error_poem).
pub fn response_get_api_error<ResBody>(
    response: &axum::response::Response<ResBody>,
) -> Option<&Arc<dyn ApiErrorHandler>> {
    response.extensions().get::<Arc<dyn ApiErrorHandler>>()
}

/// Put `error` in an axum response's extensions, where
/// [`response_get_api_error`] finds it, replacing any error already there.
///
/// `ApiError`'s own `IntoResponse` does this. A response built another way — an
/// `ApiResponse` envelope with `errors[]` written directly — calls it so that a
/// logging layer reading the extensions sees that failure too, instead of
/// reading the body back. Only the extensions change: the body and status are
/// whatever the response already has.
pub fn response_put_api_error<ResBody>(
    response: &mut axum::response::Response<ResBody>,
    error: impl ApiErrorHandler + 'static,
) {
    response
        .extensions_mut()
        .insert(Arc::new(error) as Arc<dyn ApiErrorHandler>);
}
