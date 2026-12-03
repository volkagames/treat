//! `ApiError::span`: the span an error was raised in, held open after the code
//! that entered it returned, and reachable through `ApiErrorHandler` with the
//! code type erased, so the logger at the edge writes the failure inside it.
#![cfg(feature = "span")]

use std::io::Write;
use std::sync::{Arc, Mutex};
use treat::{ApiErrorHandler, WrapApiError, error, error_and_message, wrap_error};

/// A writer the formatting layer writes into, read back by the test.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().expect("capture poisoned").clone()).expect("the log is UTF-8")
    }
}

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("capture poisoned").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn subscriber(out: &Captured) -> impl tracing::Subscriber + Send + Sync + use<> {
    let out = out.clone();
    tracing_subscriber::fmt()
        .with_ansi(false)
        .without_time()
        .with_writer(move || out.clone())
        .finish()
}

/// Raised inside a span that closes before the failure is logged: the logger,
/// holding the error as `dyn ApiErrorHandler`, enters its span and the line
/// names it with its field. Mutation: the handler's `span` left at its `None`
/// default, or the error built without the current span.
#[test]
fn an_error_logged_later_carries_the_span_it_was_raised_in() {
    let out = Captured::default();
    tracing::subscriber::with_default(subscriber(&out), || {
        let raised = {
            let span = tracing::info_span!("deleting", key = "docs/a.txt");
            span.in_scope(|| error("write_forbidden"))
        };
        let erased: &dyn ApiErrorHandler = &raised;
        let span = erased.span().expect("an ApiError holds its span");
        span.in_scope(|| tracing::warn!("refused"));
    });
    let text = out.text();
    assert!(text.contains("deleting{key=\"docs/a.txt\"}"), "{text}");
}

/// A code named over a report keeps the span the report was raised in, and a
/// code mapped into another group keeps it too. Mutations: `wrap_error` taking
/// the current span; `map_code` taking the current span.
#[test]
fn a_wrapped_or_mapped_error_keeps_its_causes_span() {
    let out = Captured::default();
    tracing::subscriber::with_default(subscriber(&out), || {
        let raising = tracing::info_span!("raising");
        let cause = raising.in_scope(|| erris::report!("the disk is full"));

        let naming = tracing::info_span!("naming");
        let named = naming.in_scope(|| wrap_error(cause, "no_disk_space", "the disk is full"));
        assert_eq!(named.span().id(), raising.id());

        let mapping = tracing::info_span!("mapping");
        let mapped = mapping.in_scope(|| named.map_code(|code| code));
        assert_eq!(mapped.span().id(), raising.id());
    });
}

/// The extensions a handler names a code with (`wrap_api_*`, built on
/// `with_source`) keep the span the cause was raised in. Mutation: `with_source`
/// leaving the span its error was built with.
#[test]
fn a_code_named_by_the_extensions_keeps_its_causes_span() {
    let out = Captured::default();
    tracing::subscriber::with_default(subscriber(&out), || {
        let raising = tracing::info_span!("raising");
        let failed: Result<(), erris::Report> = raising.in_scope(|| Err(erris::report!("the disk is full")));

        let naming = tracing::info_span!("naming");
        let named = naming
            .in_scope(|| failed.wrap_api_error("no_disk_space"))
            .expect_err("it failed");
        assert_eq!(named.span().id(), raising.id());
    });
}

/// A cause raised outside any span leaves the error the span its code was named
/// in, and an error built with words takes the current span as one built from a
/// code does. Mutations: the cause's empty span taken as is; `error_and_message`
/// built without the current span.
#[test]
fn an_error_without_a_causes_span_takes_the_current_one() {
    let out = Captured::default();
    tracing::subscriber::with_default(subscriber(&out), || {
        let cause = erris::report!("no span here");

        let naming = tracing::info_span!("naming");
        let named = naming.in_scope(|| wrap_error(cause, "internal_error", "it broke"));
        assert_eq!(named.span().id(), naming.id());

        let worded = naming.in_scope(|| error_and_message("not_found", "nothing at that path"));
        assert_eq!(worded.span().id(), naming.id());
    });
}
