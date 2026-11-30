//! Coverage for the refusals the RPC runtime answers by itself, before a
//! service runs: each reaches `LoggingLayer`'s error logger, once, with its
//! code, as a handler's failure does, so no application reads an answer's
//! body back to learn what the runtime refused.

use axum::body::Body;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use std::convert::Infallible;
use std::fmt;
use std::future::Future;
use std::sync::{Arc, Mutex};
use tower::{Layer, ServiceExt};
use tracing_subscriber::layer::SubscriberExt;
use treat_axum_logging::{LoggingLayer, error_log};
use treat_core::{ApiErrorHandler, error};
use treat_rpc::server::QueryField;
use treat_rpc::{HttpSpec, Narrow, Runtime, RuntimeCodes, Undeclared, WireEnum};
use validator::Validate;

/// A registry whose runtime codes are spelled unlike `treat`'s own
/// `invalid_body`, so a test tells which of the two answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorCode {
    InvalidBody,
    InternalError,
    Forbidden,
}

impl WireEnum for ErrorCode {
    const ALL: &'static [Self] = &[Self::InvalidBody, Self::InternalError, Self::Forbidden];

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|code| code.as_str() == name)
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::InvalidBody => INVALID,
            Self::InternalError => INTERNAL,
            Self::Forbidden => "forbidden",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl RuntimeCodes for ErrorCode {
    const INVALID_BODY: Self = Self::InvalidBody;
    const INTERNAL_ERROR: Self = Self::InternalError;
}

/// The codes one operation declares: `forbidden` is not among them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Declared {
    InternalError,
}

impl WireEnum for Declared {
    const ALL: &'static [Self] = &[Self::InternalError];

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|code| code.as_str() == name)
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::InternalError => INTERNAL,
        }
    }
}

impl fmt::Display for Declared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Undeclared for Declared {
    const UNDECLARED: Self = Self::InternalError;
}

type Rt = Runtime<ErrorCode>;

const INVALID: &str = "rpc::invalid_body";
const INTERNAL: &str = "rpc::internal_error";

static FIELDS: &[QueryField] = &[QueryField::int("limit")];
static FIND: HttpSpec = HttpSpec::get("/find").fields(FIELDS);

#[derive(Debug, Deserialize, Validate)]
struct Input {
    #[validate(email(message = "not an email"))]
    email: String,
    #[validate(length(min = 1, message = "empty"))]
    name: String,
}

#[derive(Debug, Deserialize, Validate)]
struct Find {
    #[allow(dead_code, reason = "read only to be refused")]
    limit: Option<i64>,
}

/// One call of the error logger: the code and the message.
type Seen = (String, Option<String>);

/// What one request through the layer gave: its status, its body, and every
/// error the logger received for it.
struct Answer {
    status: u16,
    body: serde_json::Value,
    seen: Vec<Seen>,
}

/// Drive `request` through `LoggingLayer` over `handler`, recording what the
/// error logger receives.
async fn through_layer<F, Fut>(request: http::Request<Body>, handler: F) -> Answer
where
    F: Fn(http::Request<Body>) -> Fut + Clone + Send + 'static,
    Fut: Future<Output = Response> + Send + 'static,
{
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let recorded = Arc::clone(&seen);
    let logger = move |err: &dyn ApiErrorHandler| {
        let message = err.message().map(ToString::to_string);
        recorded.lock().expect("recorder poisoned").push((err.code(), message));
    };
    let service = tower::service_fn(move |request: http::Request<Body>| {
        let handler = handler.clone();
        async move { Ok::<_, Infallible>(handler(request).await) }
    });
    let service = LoggingLayer::with_error_logger(logger).layer(service);

    let response = service.oneshot(request).await.expect("call");
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    let body = serde_json::from_slice(&bytes).expect("a JSON body");
    let seen = seen.lock().expect("recorder poisoned").clone();
    Answer { status, body, seen }
}

fn post(content_type: Option<&str>, body: &'static str) -> http::Request<Body> {
    let mut request = http::Request::builder().method("POST").uri("/rpc");
    if let Some(content_type) = content_type {
        request = request.header(http::header::CONTENT_TYPE, content_type);
    }
    request.body(Body::from(body)).expect("request")
}

fn get(uri: &str) -> http::Request<Body> {
    http::Request::builder().uri(uri).body(Body::empty()).expect("request")
}

async fn rpc_input(request: http::Request<Body>) -> Response {
    let input = Rt::json_input::<Input>(request).await;
    match input {
        Ok(_) => "ok".into_response(),
        Err(refusal) => refusal.into_response(),
    }
}

/// The codes in the body's `errors[]`.
fn body_codes(body: &serde_json::Value) -> Vec<&str> {
    body["errors"]
        .as_array()
        .expect("an error envelope")
        .iter()
        .filter_map(|entry| entry["code"].as_str())
        .collect()
}

// Mutation: drop `response_put_api_error` from the runtime's envelope builder
// → nothing is logged. The extensions hold one value per type, so putting one
// error per entry would still log once, but the last violation, not the first.
#[tokio::test]
async fn an_input_breaking_rules_is_logged_once_with_its_first_violation() {
    let answer = through_layer(
        post(Some("application/json"), r#"{"email":"nope","name":""}"#),
        rpc_input,
    )
    .await;

    assert_eq!(answer.status, 200);
    assert_eq!(
        body_codes(&answer.body),
        [INVALID, INVALID],
        "both violations stay in the body"
    );
    assert_eq!(answer.seen, [(INVALID.to_string(), Some("not an email".to_string()))]);
}

// Built as an `ApiError` already; pinned so a rewrite of the parse step as an
// envelope cannot drop it from the log.
#[tokio::test]
async fn a_body_that_does_not_parse_is_logged_once() {
    let answer = through_layer(post(Some("application/json"), "{"), rpc_input).await;

    assert_eq!(answer.status, 422);
    assert_eq!(body_codes(&answer.body), [INVALID]);
    assert_eq!(answer.seen.len(), 1, "{:?}", answer.seen);
    assert_eq!(answer.seen[0].0, INVALID);
}

// Built as an `ApiError` already; pinned likewise.
#[tokio::test]
async fn a_body_without_a_json_content_type_is_logged_once() {
    let answer = through_layer(post(None, "{}"), rpc_input).await;

    assert_eq!(answer.status, 415);
    assert_eq!(answer.seen.len(), 1, "{:?}", answer.seen);
    assert_eq!(answer.seen[0].0, INVALID);
}

// Mutation: `invalid_query` writing its envelope without the `ApiError` →
// nothing is logged.
#[tokio::test]
async fn a_query_that_does_not_read_is_logged_once() {
    let answer = through_layer(get("/watch?limit=three"), |request: http::Request<Body>| {
        async move {
            let input = Rt::query_input::<Find>(request.uri().query(), FIELDS);
            match input {
                Ok(_) => "ok".into_response(),
                Err(refusal) => refusal.into_response(),
            }
        }
    })
    .await;

    assert_eq!(answer.status, 200);
    assert_eq!(body_codes(&answer.body), [INVALID]);
    assert_eq!(
        answer.seen,
        [(INVALID.to_string(), Some("`three` is not a valid integer".to_string()))]
    );
}

// The `@http` route gives the refusal its `400` after it was built: the
// error it carries survives the status change. Mutation: `http_status`
// rebuilding the response instead of changing its status → nothing logged.
#[tokio::test]
async fn an_http_route_refusal_keeps_its_error_through_the_status_change() {
    let answer = through_layer(get("/find?limit=three"), |request: http::Request<Body>| {
        async move {
            let input = Rt::http_input::<Find>(request, &FIND).await;
            match input {
                Ok(_) => "ok".into_response(),
                Err(refusal) => refusal.into_response(),
            }
        }
    })
    .await;

    assert_eq!(answer.status, 400);
    assert_eq!(answer.seen.len(), 1, "{:?}", answer.seen);
    assert_eq!(answer.seen[0].0, INVALID);
}

// Mutation: `internal_failure` writing its envelope without the `ApiError` →
// nothing is logged.
#[tokio::test]
async fn the_runtimes_own_failure_is_logged_once() {
    let answer = through_layer(get("/raw"), |_: http::Request<Body>| {
        async move { Rt::internal_failure("boom") }
    })
    .await;

    assert_eq!(answer.status, 200);
    assert_eq!(body_codes(&answer.body), [INTERNAL]);
    assert_eq!(answer.seen, [(INTERNAL.to_string(), Some("boom".to_string()))]);
}

/// The level of each line the default `error_log` writes for the error
/// `response` carries.
fn default_log_level(response: &Response) -> Vec<String> {
    let carried = treat_core::response_get_api_error(response).expect("a carried error");
    let levels: Arc<Mutex<Vec<String>>> = Arc::default();
    let subscriber = tracing_subscriber::registry().with(Levels(Arc::clone(&levels)));
    tracing::subscriber::with_default(subscriber, || error_log(carried.as_ref()));
    levels.lock().expect("capture lock").clone()
}

/// Records the level of each event.
struct Levels(Arc<Mutex<Vec<String>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Levels {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        self.0
            .lock()
            .expect("capture lock")
            .push(event.metadata().level().to_string());
    }
}

// The default logger tells a server fault from a refused input by the
// carried error's source. Mutation: `internal_failure` carrying no cause →
// `DEBUG`, a fault logged like a routine refusal; a cause on every refusal →
// `ERROR` for the refused input.
#[test]
fn the_default_logger_writes_the_runtimes_own_failure_at_error_and_a_refused_input_at_debug() {
    let violations = Input {
        email: "nope".to_string(),
        name: "x".to_string(),
    }
    .validate()
    .expect_err("an input breaking a rule");

    assert_eq!(default_log_level(&Rt::internal_failure("boom")), ["ERROR"]);
    assert_eq!(default_log_level(&Rt::invalid_input(&violations)), ["DEBUG"]);
}

// A code the operation does not declare is narrowed to `internal_error`, an
// `ApiError` already; pinned so it is logged under the code it was answered
// with.
#[tokio::test]
async fn an_undeclared_code_is_logged_once_as_the_narrowed_code() {
    let answer = through_layer(get("/rpc"), |_: http::Request<Body>| {
        async move {
            let raised: Result<(), _> = Err(error(ErrorCode::Forbidden));
            let narrowed = raised.narrow::<Declared>();
            Rt::respond(narrowed.map(|()| "ok"))
        }
    })
    .await;

    assert_eq!(body_codes(&answer.body), [INTERNAL]);
    assert_eq!(answer.seen.len(), 1, "{:?}", answer.seen);
    assert_eq!(answer.seen[0].0, INTERNAL);
}
