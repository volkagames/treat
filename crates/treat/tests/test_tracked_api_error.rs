//! Coverage for `ApiError` as the error of an `erris::Result<T, ApiError>`
//! (the `tracked` feature, nightly), and for such a result as an axum handler's
//! return type (`tracked` + `axum`).
//!
//! Run with `cargo +nightly nextest run -p treat --features tracked,axum --test test_tracked_api_error`.
#![cfg(feature = "tracked")]

use erris::prelude::*;
use treat::{ApiError, ApiErrorHandler, ApiResponse, WrapApiError, error, success};

#[derive(Clone, Debug, Default, treat::ApiErrorCode)]
enum Code {
    #[default]
    #[code("internal")]
    #[status(500)]
    Internal,
    #[code("not_found")]
    #[status(404)]
    NotFound,
}

type ApiResult<T> = erris::Result<T, ApiError<Code>>;

/// Lines of the hops `?` recorded on the error, in the order it passed them.
fn hop_lines(e: &ApiError<Code>) -> Vec<u32> {
    e.hops().iter().map(|hop| hop.line()).collect()
}

const RAISE: u32 = line!() + 2;
fn raise() -> ApiResult<u32> {
    Err(error(Code::NotFound).with_status(404))
}

#[test]
fn question_mark_tracks_every_hop() {
    const MID: u32 = line!() + 2;
    fn mid() -> ApiResult<u32> {
        let n = raise()?;
        Ok(n)
    }
    const TOP: u32 = line!() + 2;
    fn top() -> ApiResult<u32> {
        let n = mid()?;
        Ok(n)
    }

    let e = top().unwrap_err();
    assert!(matches!(e.code(), Code::NotFound));
    assert_eq!(ApiErrorHandler::location(&e).line(), RAISE);
    assert_eq!(hop_lines(&e), [MID, TOP]);
    assert!(e.source().is_none(), "a hop is not a cause");
}

#[test]
fn a_hop_on_the_raise_line_is_not_recorded() {
    fn raised_inline() -> ApiResult<u32> {
        Err(error(Code::NotFound))?;
        Ok(1)
    }
    assert!(hop_lines(&raised_inline().unwrap_err()).is_empty());

    // `wrap_api_error` hands back a std `Result`; its `?` is on the line the
    // `ApiError` was built on.
    fn wrapped() -> ApiResult<u32> {
        let n = erris::tracked::Err(erris::report!("boom")).wrap_api_error(Code::Internal)?;
        Ok(n)
    }
    let e = wrapped().unwrap_err();
    assert_eq!(e.source().map(ToString::to_string).as_deref(), Some("boom"));
    assert!(hop_lines(&e).is_empty());
}

#[test]
fn std_result_with_an_api_error_is_tracked() {
    fn std_raise() -> Result<u32, ApiError<Code>> {
        std::result::Result::Err(error(Code::NotFound))
    }
    const HOP: u32 = line!() + 2;
    fn hop() -> ApiResult<u32> {
        let n = std_raise()?;
        Ok(n)
    }

    assert_eq!(hop_lines(&hop().unwrap_err()), [HOP]);
}

/// A `?` on an `ApiResult` inside a function returning `erris::Result<T>`
/// turns the `ApiError` into a `Report`, as any std error becomes one: the
/// report is located once, at that `?`, and keeps the `ApiError` with the code
/// and the hops it had collected.
#[test]
fn question_mark_into_erris_result_reports_the_api_error() {
    const MID: u32 = line!() + 2;
    fn mid() -> ApiResult<u32> {
        let n = raise()?;
        Ok(n)
    }
    const TOP: u32 = line!() + 2;
    fn top() -> erris::Result<u32> {
        let n = mid()?;
        Ok(n)
    }

    let report = top().unwrap_err();
    assert_eq!(
        frame_lines(&report),
        [TOP],
        "one frame, at the `?` that made the report"
    );

    let e = api_error_in(&report);
    assert!(matches!(e.code(), Code::NotFound));
    assert_eq!(ApiErrorHandler::location(e).line(), RAISE);
    assert_eq!(hop_lines(e), [MID], "the conversion adds no hop to the ApiError");
}

/// Lines of the frames a report's chain carries, root first.
fn frame_lines(report: &erris::Report) -> Vec<u32> {
    report
        .chain()
        .filter_map(|link| link.location())
        .map(|l| l.line())
        .collect()
}

fn api_error_in(report: &erris::Report) -> &ApiError<Code> {
    report
        .unwrap_recursive::<ApiError<Code>>()
        .expect("the ApiError inside the report")
}

/// A function whose signature a foreign trait dictates returns a std
/// `Result<T, ApiError>`: a `?` on an `ApiResult` there still records its hop
/// on the `ApiError`.
#[test]
fn question_mark_into_a_std_result_with_an_api_error_tracks_the_hop() {
    const HOP: u32 = line!() + 2;
    fn foreign() -> Result<u32, ApiError<Code>> {
        let n = raise()?;
        std::result::Result::Ok(n)
    }

    let e = foreign().expect_err("raise fails");
    assert!(matches!(e.code(), Code::NotFound));
    assert_eq!(hop_lines(&e), [HOP]);
}

/// Into a std `Result<T, Report>`, std's `?` rules apply: the hop is recorded
/// on the `ApiError` first, then `From` makes the report, located at the same
/// `?`.
#[test]
fn question_mark_into_a_std_result_with_a_report_tracks_before_converting() {
    const HOP: u32 = line!() + 2;
    fn foreign() -> Result<u32, erris::Report> {
        let n = raise()?;
        std::result::Result::Ok(n)
    }

    let report = foreign().expect_err("raise fails");
    assert_eq!(frame_lines(&report), [HOP]);
    assert_eq!(hop_lines(api_error_in(&report)), [HOP]);
}

/// `as_ref()` gives an `erris::Result<&T, &ApiError>`, which still takes a `?`
/// into the same borrow (`&ApiError` is a std error); a borrow records no hop.
#[test]
fn question_mark_on_a_borrowed_api_error_passes_it_on_unchanged() {
    fn peek(res: &ApiResult<u32>) -> erris::Result<&u32, &ApiError<Code>> {
        let n = res.as_ref()?;
        Ok(n)
    }

    let res = raise();
    let e = peek(&res).unwrap_err();
    assert!(std::ptr::eq(e, res.as_ref().unwrap_err()), "the same error, not a copy");
    assert!(hop_lines(e).is_empty());
}

/// A closure over an `ApiResult` names its error type in its return type (a
/// `?` on a typed error does not fix it, E0283); its `?` then tracks as a
/// function's does.
#[test]
fn closure_with_an_api_result_return_type_tracks_the_hop() {
    const HOP: u32 = line!() + 2;
    let handler = || -> ApiResult<u32> {
        let n = raise()?;
        Ok(n)
    };

    assert_eq!(hop_lines(&handler().unwrap_err()), [HOP]);
}

#[test]
fn ok_responds_with_success() {
    fn handler() -> ApiResult<ApiResponse<u32>> {
        Ok(success(7))
    }
    assert_eq!(handler().expect("ok").inner_data().ok(), Some(&7));
}

#[cfg(feature = "axum")]
mod axum_handler {
    use super::*;
    use axum::body::Body;
    use axum::handler::Handler;
    use axum::http::{Request, StatusCode};

    async fn found() -> ApiResult<ApiResponse<u32>> {
        Ok(success(1))
    }

    async fn missing() -> ApiResult<ApiResponse<u32>> {
        let n = raise()?;
        Ok(success(n))
    }

    async fn call<H, T>(handler: H) -> axum::response::Response
    where
        H: Handler<T, ()>,
    {
        handler.call(Request::new(Body::empty()), ()).await
    }

    #[tokio::test]
    async fn an_axum_handler_returns_a_tracked_result() {
        assert_eq!(call(found).await.status(), StatusCode::OK);

        let response = call(missing).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let handler = treat::response_get_api_error(&response).expect("api error handler");
        assert_eq!(handler.code(), "not_found");
    }
}
