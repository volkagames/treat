use http::Request;
use std::boxed::Box;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use tower::{Layer, Service};
use tracing::Instrument;
use treat_core::ApiErrorHandler;

/// The logger signature: called once per response that carries a `treat` error.
type ErrorLogger = fn(&dyn ApiErrorHandler);

/// [`tower::Layer`] that logs the [`ApiErrorHandler`] a response carries.
///
/// ```
/// # use treat_axum_logging::LoggingLayer;
/// let layer = LoggingLayer::new();
/// ```
#[derive(Clone, Copy, Debug)]
pub struct LoggingLayer<L = ErrorLogger> {
    error_handler: L,
    bare_server_errors: bool,
}

impl LoggingLayer {
    pub fn new() -> Self {
        Self {
            error_handler: error_log as ErrorLogger,
            bare_server_errors: false,
        }
    }
}

impl<L> LoggingLayer<L>
where
    L: Fn(&dyn ApiErrorHandler) + Clone,
{
    /// Swap the default logger for `error_handler` — e.g. [`info_log`] or
    /// [`debug_log`], or a closure of your own.
    pub fn with_error_logger(error_handler: L) -> Self {
        Self {
            error_handler,
            bare_server_errors: false,
        }
    }

    /// Also log at `error!` a response whose status is a server error (`5xx`)
    /// and that carries no [`ApiErrorHandler`]: a panic caught by a layer
    /// below, an extractor's or a framework's own `500`, a handler answering a
    /// bare status. Every failure the RPC runtime builds carries its error, so
    /// such an answer has no failure behind it to log, and is a defect to look
    /// at.
    ///
    /// Off by default. The line carries no fields of its own: the request
    /// span already records the method, URI and status. A response that does
    /// carry an error goes to the error logger alone, whatever its status, so
    /// one failure is never logged twice.
    ///
    /// The layer judges every response it wraps. A route that answers `5xx`
    /// by design — a readiness probe's `503` while draining — belongs outside
    /// it: layer only the router whose `5xx` is always a defect.
    ///
    /// ```
    /// # use treat_axum_logging::LoggingLayer;
    /// let layer = LoggingLayer::new().log_bare_server_errors();
    /// ```
    #[must_use]
    pub fn log_bare_server_errors(mut self) -> Self {
        self.bare_server_errors = true;
        self
    }
}

impl Default for LoggingLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl<S, L> Layer<S> for LoggingLayer<L>
where
    L: Fn(&dyn ApiErrorHandler) + Clone,
{
    type Service = LoggingMiddleware<S, L>;

    fn layer(&self, inner: S) -> Self::Service {
        LoggingMiddleware {
            state: inner,
            error_handler: self.error_handler.clone(),
            bare_server_errors: self.bare_server_errors,
        }
    }
}

/// The [`Service`] produced by [`LoggingLayer`].
#[derive(Clone, Debug)]
pub struct LoggingMiddleware<S, L = ErrorLogger> {
    state: S,
    error_handler: L,
    bare_server_errors: bool,
}

impl<ReqBody, ResBody, S, L> Service<Request<ReqBody>> for LoggingMiddleware<S, L>
where
    S: Service<Request<ReqBody>, Response = http::Response<ResBody>> + Clone + Send + 'static,
    S::Error: std::fmt::Debug,
    S::Future: Send + 'static,
    L: Fn(&dyn ApiErrorHandler) + Clone + Send + 'static,
    ReqBody: Send + 'static,
    ResBody: http_body::Body,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send + 'static>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.state.poll_ready(cx)
    }

    fn call(&mut self, request: Request<ReqBody>) -> Self::Future {
        // Opened before the inner service runs, so everything it logs — and the
        // error logged below — is recorded under this span.
        let span = crate::root_span_on_request_start(&request);

        // `poll_ready` reserves capacity on *this* instance, so the future has to
        // drive the instance it was called on: cloning would move an unreserved
        // copy in and leave the reservation stranded here, which a service is
        // permitted to panic over. Swapping takes the ready one and leaves the
        // fresh clone behind for the next request.
        //
        // Verbatim from `tower::Service`'s own docs, "Be careful when cloning
        // inner services" — see `tower_service::Service` (tower-service 0.3).
        let clone = self.state.clone();
        // take the service that was ready
        let mut state = std::mem::replace(&mut self.state, clone);
        let error_handler = self.error_handler.clone();
        let bare_server_errors = self.bare_server_errors;

        let request_span = span.clone();
        let future = async move {
            match state.call(request).await {
                Ok(response) => {
                    let response = crate::root_span_on_response_end(&request_span, response);

                    match treat_core::response_get_api_error(&response) {
                        Some(api_error) => error_handler(api_error.as_ref()),
                        None if bare_server_errors && response.status().is_server_error() => {
                            tracing::error!("server error answered without a treat error");
                        }
                        None => {}
                    }
                    Ok(response)
                }
                Err(err) => {
                    // Not an `ApiError`: the inner service failed before one could
                    // be built, so `error_handler` has nothing to inspect.
                    tracing::error!(error = ?err, "response error");
                    Err(err)
                }
            }
        };

        Box::pin(future.instrument(span))
    }
}

/// The default logger: severity follows the error, not the call site.
///
/// An error carrying a source chain means something failed underneath the
/// service rather than the caller asking for something absent, so it is worth an
/// `error!`; a plain business error (`user_not_found` and friends) is routine and
/// logs at `debug!`. This is the last point that still holds the `erris` report —
/// past it only the code and message reach the client.
pub fn error_log(err: &dyn ApiErrorHandler) {
    let hops = err.format_hops();
    match err.source() {
        Some(report) => {
            tracing::error!(
                error_code = %err.code(),
                error_location = %err.location(),
                error_hops = hops.as_deref(),
                cause = ?report,
                "{}",
                err.format_message_verbose().unwrap_or_default()
            )
        }
        None => {
            tracing::debug!(
                error_code = %err.code(),
                error_location = %err.location(),
                error_hops = hops.as_deref(),
                "{}",
                err.format_message().unwrap_or_default()
            )
        }
    }
}

/// Logs every error at `info!`, whatever its severity.
pub fn info_log(err: &dyn ApiErrorHandler) {
    tracing::info!(
        error_code = %err.code(),
        error_location = %err.location(),
        error_hops = err.format_hops().as_deref(),
        cause = ?err.source(),
        "{}",
        err.format_message().unwrap_or_default()
    );
}

/// Logs every error at `debug!`, whatever its severity.
pub fn debug_log(err: &dyn ApiErrorHandler) {
    tracing::debug!(
        error_code = %err.code(),
        error_location = %err.location(),
        error_hops = err.format_hops().as_deref(),
        cause = ?err.source(),
        "{}",
        err.format_message().unwrap_or_default()
    );
}
