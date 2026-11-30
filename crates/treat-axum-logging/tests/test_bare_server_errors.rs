//! Coverage for `LoggingLayer::log_bare_server_errors`: a `5xx` answer with no
//! treat error behind it gets an `error!` line when the switch is on, and
//! nothing when it is off; an answer that carries an error goes to the error
//! logger alone.
//!
//! Not `#[tokio::test]`s: the subscriber has to stay installed across the whole
//! call, and `with_default`'s guard cannot be held across an `.await`.

use axum::response::{IntoResponse, Response};
use http::StatusCode;
use std::sync::{Arc, Mutex};
use tower::{Layer, Service, ServiceExt};
use tracing_subscriber::layer::SubscriberExt;
use treat_axum_logging::LoggingLayer;
use treat_core::{ApiErrorHandler, error};

const BARE: &str = "server error answered without a treat error";

/// Records each event as `LEVEL message`.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<String>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Capture {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        struct Message(String);
        impl tracing::field::Visit for Message {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
        }
        let mut message = Message(String::new());
        event.record(&mut message);
        let line = format!("{} {}", event.metadata().level(), message.0);
        self.0.lock().expect("capture lock").push(line);
    }
}

/// What one request gave: the events logged under it, and the codes the error
/// logger received.
struct Logged {
    events: Vec<String>,
    codes: Vec<String>,
}

/// Drive one request answered by `answer` through `LoggingLayer`, its bare
/// server error switch `on` or left off.
fn run(on: bool, answer: fn() -> Response) -> Logged {
    let codes: Arc<Mutex<Vec<String>>> = Arc::default();
    let recorded = Arc::clone(&codes);
    let logger = move |err: &dyn ApiErrorHandler| recorded.lock().expect("recorder poisoned").push(err.code());
    let layer = match on {
        true => LoggingLayer::with_error_logger(logger).log_bare_server_errors(),
        false => LoggingLayer::with_error_logger(logger),
    };
    let events = drive(layer, answer);
    let codes = codes.lock().expect("recorder poisoned").clone();
    Logged { events, codes }
}

/// Drive one request answered by `answer` through `layer`, returning the
/// events logged under it.
fn drive<L>(layer: LoggingLayer<L>, answer: fn() -> Response) -> Vec<String>
where
    L: Fn(&dyn ApiErrorHandler) + Clone + Send + 'static,
{
    let service = tower::service_fn(move |_: http::Request<axum::body::Body>| {
        async move { Ok::<_, std::convert::Infallible>(answer()) }
    });
    let mut service = layer.layer(service);
    let request = http::Request::builder()
        .uri("/")
        .body(axum::body::Body::empty())
        .expect("request");

    let events = Capture::default();
    let subscriber = tracing_subscriber::registry().with(events.clone());
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
    tracing::subscriber::with_default(subscriber, || {
        runtime.block_on(async {
            service.ready().await.expect("ready").call(request).await.expect("call");
        });
    });

    events.0.lock().expect("capture lock").clone()
}

fn bare_500() -> Response {
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

// Mutation: the `error!` branch removed, or its status test inverted → no line.
#[test]
fn on_a_bare_server_error_is_logged_at_error() {
    let logged = run(true, bare_500);

    assert_eq!(logged.events, [format!("ERROR {BARE}")]);
    assert!(logged.codes.is_empty(), "{:?}", logged.codes);
}

// Mutation: the switch on by default (`new` or `with_error_logger` setting
// it `true`) → a line appears for an application that never asked for it.
// Each constructor sets it on its own, so each is driven.
#[test]
fn off_a_bare_server_error_is_not_logged() {
    let logged = run(false, bare_500);
    assert!(logged.events.is_empty(), "with_error_logger: {:?}", logged.events);

    let events = drive(LoggingLayer::new(), bare_500);
    assert!(!events.iter().any(|event| event.contains(BARE)), "new: {events:?}");
}

// Mutation: the bare-error test no longer asking for an absent error (the
// line written for every `5xx`) → the failure is logged twice.
#[test]
fn on_a_server_error_with_a_treat_error_goes_to_the_error_logger_alone() {
    let logged = run(true, || error("internal").with_status(500).into_response());

    assert_eq!(logged.codes, ["internal"]);
    assert!(
        !logged.events.iter().any(|event| event.contains(BARE)),
        "{:?}",
        logged.events
    );
}

// Mutation: the status test dropped (every bare answer logged) → a line for a
// `404`, which is no server error.
#[test]
fn on_a_bare_client_error_is_not_logged() {
    let logged = run(true, || StatusCode::NOT_FOUND.into_response());

    assert!(logged.events.is_empty(), "{:?}", logged.events);
}
