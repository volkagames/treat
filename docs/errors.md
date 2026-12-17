# Errors

`ApiError<C>` is the heart of the crate. It carries:

| Part                      | Type                               | Purpose                                                  |
| ------------------------- | ---------------------------------- | -------------------------------------------------------- |
| `code`                    | `C` (`&'static str` by default)    | machine-readable, what clients branch on                 |
| `message`                 | `Option<Cow<str>>`                 | human-readable detail                                    |
| `meta`                    | `Option<Map<String, Value>>`       | structured context, always a JSON object                 |
| `source`                  | `Option<Arc<erris::Report>>`       | the underlying cause chain; `source()` gives `Option<&Report>` |
| locator, `type`, `instance` | `Option<ErrorSource>`, `Option<..>` | where the error is, Problem-Details interop            |
| `status`                  | `Option<u16>`                      | transport HTTP status; not serialized                    |
| `location`                | `&'static Location`                | where it was raised (`#[track_caller]`)                  |
| `hops`                    | `Vec<&'static Location>`           | where `track()` saw it on the way up                     |
| `span`                    | `tracing::Span`, optional          | the span it was raised in, held open (`span` feature)    |
| `spantrace` / `backtrace` | optional                           | captured under the matching feature                      |

## Creating errors

```rust
use treat::prelude::*;
use treat::erris;

let err = treat::error("payment_failed")
    .with_message("the card was declined")
    .with_meta(serde_json::json!({ "card_last4": "4242" }))
    .with_error(erris::report!("gateway timeout"));
```

`location` is captured once, when the error is created. The constructors below,
the `?`-extensions (`ok_or_api_code`, `wrap_api_code`, `with_api_code`, ...)
and the derives' `From` impls are `#[track_caller]`, so it points at _your_ call
site, not inside the library. The builders do not move it — the raise site stays
the raise site; `track()` records later stops as hops.

- `error(code)` — bare error.
- `error_and_message(code, msg)` — code + message.
- `wrap_error(report, code, msg)` — code + message wrapping an existing report.

Builders (chainable, take `self`): `with_message`, `with_meta`, `with_verbose`,
`with_source`, `with_error` (alias for `with_source` that accepts anything
`Into<Report>`), `track`, the status setters `with_status`, `with_code_status`
and `with_source_status` (see [HTTP status](#http-status)), the locators below
(`with_pointer`, `with_parameter`, `with_header`, or `with_error_source` to set
the whole `ErrorSource` at once, plus `with_type`, `with_instance`), and
`map_code` (see [below](#re-reporting-under-another-code)).

Accessors (read-only): `code()`, `message()`, `meta()`, `source()`, `is_verbose()`,
`error_source()`, `type_uri()`, `instance()`, `status()`, `has_status()`,
`hops()`. The raise location is read through the `ApiErrorHandler` trait, which
is not in the prelude: `use treat::ApiErrorHandler;` then `err.location()`.

> Fields are private on purpose. Mutate through `with_*`, read through the
> accessors — this keeps `location` and the source chain tamper-proof.

## Locators: pointing at the offending field

Tell the client _where_ the error is, JSON:API-style, with a `source` object —
handy for validation errors:

```rust
use treat::prelude::*;

let err = treat::error("invalid")
    .with_message("must be a valid email")
    .with_pointer("/data/attributes/email"); // JSON Pointer into the request body

let msg = err.to_error_message();
assert_eq!(msg.source.and_then(|s| s.pointer).as_deref(), Some("/data/attributes/email"));
```

- `with_pointer(p)` — JSON Pointer (RFC 6901) into the request body.
- `with_parameter(name)` — the offending query parameter.
- `with_header(name)` — the offending request header.

On the wire the empty locator is omitted; a set one serializes as
`"source": { "pointer": "/data/attributes/email" }`.

### RFC 9457 `type` and `instance`

For Problem-Details interop you can also attach a stable documentation URI and a
per-occurrence id (often the request id):

```rust
use treat::prelude::*;

let err = treat::error("rate_limited")
    .with_type("https://errors.example.com/rate-limited") // link to docs
    .with_instance("req-01H..");                          // this occurrence
```

They serialize as the `type` and `instance` members of the error object. Keep the
`code → type` mapping on your side — the library does not hardcode a catalog.

## Turning library errors into API errors

You rarely build errors by hand — you convert them at the `?`. Pick the extension
that matches what you have:

### `Option<T>` → `OkOrError`

```rust
use treat::prelude::*;
# fn demo(cache: std::collections::HashMap<u64, String>, id: u64) -> Result<String, ApiError> {
let value = cache.get(&id).cloned().ok_or_api_code("cache_miss")?;
# Ok(value) }
```

`bool` implements it too, which makes guard clauses one-liners:

```rust
use treat::prelude::*;
# fn demo(is_admin: bool) -> Result<(), ApiError> {
is_admin.ok_or_api_code("forbidden")?;
# Ok(()) }
```

### `Result<T, E: std::error::Error>` → `WrapApiError`

The foreign error is preserved as the `source`, so it still appears in logs and
verbose output.

```rust
use treat::prelude::*;
# fn demo(raw: &str) -> Result<u16, ApiError> {
let port = raw.parse::<u16>().wrap_api_code("bad_port")?;
// or attach a message:
let port = raw.parse::<u16>().wrap_api_code_and_message("bad_port", "must be a number")?;
// or compute code/message lazily:
let port = raw.parse::<u16>().wrap_api_code_with(|| ("bad_port", format!("got {raw:?}")))?;
# Ok(port) }
```

### `erris::Report` → `WithErrorCode`

```rust
use treat::prelude::*;
use treat::erris;

let err = erris::report!("disk full").with_api_code("storage_error");
```

### Picking up the code's declared message and status

The conversions above build the error straight from the code, so a
`#[message(...)]` or `#[status(...)]` declared on an
[`ApiErrorCode`](derives.md#apierrorcode--typed-error-codes) variant is **not**
applied. Each has a counterpart that goes through `From<C> for ApiError<C>` (the
impl the derive generates), so the declared message and status come along:

| Builds from the code alone      | Applies `#[message]` / `#[status]`            |
| ------------------------------- | --------------------------------------------- |
| `option.ok_or_api_code(code)`  | `option.ok_or_api_error(code)`                 |
| `result.wrap_api_code(code)`   | `result.wrap_api_error(code)`                  |
| —                               | `result.wrap_api_error_default()` (`C::default()`) |
| `report.with_api_code(code)`  | `report.with_error_code(code)`                  |
| —                               | `report.with_error_default_code()` (`C::default()`) |

```rust
use treat::prelude::*;

#[derive(Clone, Debug, Default, ApiErrorCode)]
enum Code {
    #[default]
    #[code("internal")]
    #[message("the request could not be completed")]
    #[status(500)]
    Internal,
    #[code("not_found")]
    #[message("no such user")]
    #[status(404)]
    NotFound,
}

let missing: Option<u32> = None;
let err = missing.ok_or_api_error(Code::NotFound).expect_err("absent");
assert_eq!(err.message().map(|m| m.as_ref()), Some("no such user"));
assert_eq!(err.status(), 404);

let failed: Result<(), std::io::Error> = Err(std::io::Error::other("disk"));
let err: ApiError<Code> = failed.wrap_api_error_default().expect_err("wrapped");
assert_eq!(err.status(), 500);
assert!(err.source().is_some(), "the io error is kept as the source");
```

### Transition: what was renamed

The bare and declared routes swapped suffixes so the names read like the
behaviour: `_code` builds from the code alone, `_error` applies `#[message]` /
`#[status]`.

The paired names `ok_or_api_error` / `ok_or_api_code`, `wrap_api_error` /
`wrap_api_code` and `with_error_code` / `with_api_code` changed meaning. Code
that keeps calling an old name still compiles — for a code type with a `From`
impl — but its behaviour flips: the old bare `wrap_api_error(code)` now goes
through `From` and picks the declared message up, the old declared
`wrap_api_code(code)` now builds bare and drops it. Migrate the call sites by
the table above. With a `&str` code the old declared name is a compile error
(there is no `From<&str>`), so those sites surface on their own.

The compound names kept their behaviour and remain as `#[deprecated]` wrappers:

| Deprecated                     | Use instead                      |
| ------------------------------ | -------------------------------- |
| `ok_or_api_error_with_message` | `ok_or_api_code_with_message`    |
| `wrap_api_error_and_message`   | `wrap_api_code_and_message`      |
| `wrap_api_error_with`          | `wrap_api_code_with`             |
| `with_api_default_code`        | `with_error_default_code`        |
| `with_error_code_and_message`  | `with_api_code_and_message`      |

## The source chain

`with_source` / `with_error` accumulate causes. `wrap_api_code` stores the
foreign error as the source. You can build arbitrarily deep chains mixing
`ApiError`s and plain reports:

```rust
use treat::prelude::*;
use treat::erris;

let err = treat::error("checkout_failed")
    .with_error(erris::report!("charge declined"))
    .with_error(treat::error("insufficient_funds"));

// collect_messages walks the chain and pulls out every ApiError code:
let chain = err.collect_messages();
assert!(chain.iter().any(|m| m.code == "insufficient_funds"));
```

## Re-reporting under another code

`map_code` rewrites the code and carries everything else over — message, meta,
locator, `type`/`instance`, status, source chain and verbose flag. It is how a
failure crosses a layer boundary where the code type changes: a shared check
reports through its own narrow code type, and each caller re-raises it as its
own.

```rust
use treat::prelude::*;

#[derive(Debug, Clone)]
enum StorageCode { Unavailable }
# impl std::fmt::Display for StorageCode {
#     fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "unavailable") }
# }

fn load() -> Result<String, ApiError<StorageCode>> {
    Err(treat::error(StorageCode::Unavailable).with_message("connection lost"))
}

fn handler() -> Result<String, ApiError> {
    // The message and the source chain survive; only the code is restated.
    load().map_err(|err| err.map_code(|_| "checkout_failed"))
}

let err = handler().expect_err("storage is down");
assert_eq!(*err.code(), "checkout_failed");
assert_eq!(err.message().map(|m| m.as_ref()), Some("connection lost"));
```

The raise location is kept rather than recaptured, so `Debug` and verbose output
still point at where the failure happened and not at where it was remapped.

## Verbose mode: what reaches the client

By default a response exposes only the **top-level** error — internal causes stay
in your logs, not the client payload. This is the safe default.

- Per error: `err.with_verbose()` includes the full chain in that response.
- Globally: the `verbose-error` feature forces verbose everywhere (useful in
  staging, never in production if causes may leak internals).

```rust
use treat::prelude::*;
use treat::erris;

let err = treat::error("db_unavailable").with_error(erris::report!("connection refused"));

let brief = err.into_api_response::<()>();          // 1 error: db_unavailable
assert_eq!(brief.first_error_code(), Some("db_unavailable"));
```

`into_api_response` is the single builder the actix-web, axum and poem adapters
use, so the wire format is identical across frameworks.

## Tracking (better debug trails)

`track()` (on an error) and `track_api_error()` (on a `Result`) record the current
location as a hop as the error bubbles up. `Debug` lists the hops above the raise
location, `hops()` returns them, and the axum loggers write them to `error_hops`:

```rust
use treat::prelude::*;
fn inner() -> Result<(), ApiError> { Err(treat::error("boom")) }
fn outer() -> Result<(), ApiError> {
    inner().track_api_error()?; // records this hop
    Ok(())
}
assert_eq!(outer().expect_err("boom").hops().len(), 1);
```

A hop is not a cause: `source()` and the verbose message stay as they were, so a
tracked business error is still logged at `debug!` by `error_log`.

`track_api_response()` (`ApiResponseTrack`, in the prelude) turns any fallible
call into a handler result in one step: `Ok(v)` becomes `success(v)`, and an
error becomes `C::default()` with the original error kept as the source:

```rust
use treat::prelude::*;

#[derive(Clone, Debug, Default, ApiErrorCode)]
enum Code {
    #[default]
    #[code("internal")]
    Internal,
}

fn handler() -> Result<ApiResponse<u16>, ApiError<Code>> {
    "80".parse::<u16>().track_api_response()
}
assert_eq!(handler().expect("parsed").data, Some(80));
```

It builds the error from the code alone, like `wrap_api_code`; use
`wrap_api_error_default()` and `success` when the code's `#[message]` /
`#[status]` should apply.

### The `tracked` feature (nightly)

With `tracked`, erris's nightly tracking mode is on: an `ApiError` can be the
error of an `erris::Result<T, ApiError<C>>`, every `?` records its hop as
`track()` would (a `?` on the line the error was raised on adds none), the
`WrapApiError` / `ApiResponseTrack` extensions work on `erris::TrackedResult`,
and with `axum` such a result is an axum response. It changes `erris::Result`
for the whole build, so it is not additive; it needs a nightly toolchain.

What a `?` does depends on what it passes on and where (erris 4 rules;
`ApiResult<T>` is `erris::Result<T, ApiError<C>>`):

| The `?` is on | In a function returning | Result |
|---------------|-------------------------|--------|
| an `ApiResult` | an `ApiResult` | the `ApiError` passes on; the hop is recorded on it |
| an `ApiResult` | `erris::Result<T>` | a `Report` located at the `?`, holding the `ApiError` (its code, raise location and hops) as its cause |
| an `ApiResult` | a std `Result<T, ApiError<C>>` | the hop is recorded on the `ApiError` |
| an `ApiResult` | a std `Result<T, Report>` | the hop is recorded on the `ApiError`, then it becomes a `Report` located at the same `?` |
| `.as_ref()` of an `ApiResult` | `erris::Result<&T, &ApiError<C>>` | the same borrowed error passes on; a borrow records no hop |
| an `erris::Result<T>` (a `Report`) | an `ApiResult` | does not compile: name the code at that step with `wrap_api_code` / `wrap_api_error`, which keep the report as the source |

The std `Result` rows are for functions whose signature a foreign trait
dictates (`FromStr`, a serde impl).

A report never turns into an `ApiError` by itself because only the step that
failed knows which code to give it. A blanket conversion could only guess
(`internal`, most likely), and every `?` in a handler would take that guess
silently.

A closure or an async block over an `ApiResult` names its error type: a closure
in its return type (`|| -> ApiResult<u32> { .. }`), an async block in its final
`ApiResult::<u32>::Ok(..)`. A `?` on a typed error does not fix it, since any
type with a `From` for the error would fit (E0283). A `?` on a `Report` does fix
it, to `erris::Result<T>`.

## Span traces

A span trace records the `tracing` spans that were open when an error was
created — the request, the handler, whatever `#[instrument]` added — together
with their fields. It is what turns `connection lost` in a log into *which*
request and *which* record.

It is off by default and takes **two** steps to turn on. Missing either one
fails silently: nothing errors, the trace is just not there.

### 1. Enable the `spantrace` feature

```toml
[dependencies]
treat = { version = "0.29", features = ["axum", "spantrace"] }
tracing-error = "0.2"
tracing-subscriber = "0.3"
```

With it, every `erris::Report` captures a trace when it is created
(`erris::report!`, or a foreign error wrapped into one), and every `ApiError`
captures its own in `error()`, `error_and_message()` and `wrap_error()`.

### 2. Install `ErrorLayer` in the subscriber

Capturing reads span data that only `tracing_error::ErrorLayer` records. Add it
next to whatever layers the service already builds:

```rust,ignore
use tracing_subscriber::prelude::*;

tracing_subscriber::registry()
    .with(tracing_subscriber::fmt::layer())
    .with(tracing_error::ErrorLayer::default())
    .init();
```

### What it looks like

`{:?}` on the report — which is what the error loggers write as `cause` — ends
with the trace, innermost span first:

```text
connection lost

Location:
   0: src/clans.rs:5:45

SpanTrace:
   0: my_service::load_clan
           with clan_id=7
             at src/clans.rs:4
   1: my_service::http_request
           with path="/clans/get"
             at src/main.rs:14
```

`ApiError`'s own trace is the `SpanTrace:` section that ends its `{:?}`, and the
`spantrace` field of `{:#?}`.

### When the trace is not there

| Symptom                                     | Cause                                                                                                                             |
| ------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------- |
| no `SpanTrace:` section at all              | the `spantrace` feature is off                                                                                                    |
| `SpanTrace:` is printed but empty           | `ErrorLayer` is not in the subscriber                                                                                             |
| a span you expected is missing              | the subscriber's level filter disabled it; a span below the filter is never recorded                                              |
| traces appear although `spantrace` is off   | another crate in the build depends on `erris` with its default features, which turns capture on for reports (not for `ApiError`) |

Before 0.23 `treat` pulled `erris` with its default features, so reports
captured a trace whatever `spantrace` said. A service that relied on that now
needs `features = ["spantrace"]`.

### Logging inside the span the error was raised in

A span trace is text. The `span` feature keeps the span itself instead: every
`ApiError` and `erris::Report` holds the span it was raised in, and keeps it
open while the error lives. `error()` and `error_and_message()` take the
current span. An error that names a code over a report (`wrap_error()`,
`with_source()`, every `wrap_api_*`) takes its first cause's, the span where
the failure happened, or the current one when the cause was raised outside any
span. `map_code()` keeps it. The logger at the edge, which often runs after
that span closed, enters it, and its line carries the span's fields as fields:

```rust,ignore
fn log(failure: &dyn treat::ApiErrorHandler) {
    let span = failure.span().cloned().unwrap_or_else(tracing::Span::none);
    span.in_scope(|| tracing::warn!(code = %failure.code(), "request failed"));
}
```

It needs no `ErrorLayer`. The cost is a span handle per error, and a span that
stays open, with its parents, while an error holds it: a request's root span
closes, and is timed, only when the last error raised under it is dropped.
`spantrace` turns it on.

## HTTP status

By design, errors are returned with **HTTP 200** and the failure lives in
`errors[]`. Clients branch on `code`, not on the status line. Set a real status
per error with `.with_status(404)`, or seed it from the code via the
`ApiErrorStatus` trait and `.with_code_status()` — see
[frameworks.md](frameworks.md). `#[status(N)]` on a derived code does either for
you ([derives.md](derives.md)). `status()` reads it back, `has_status()` tells an
explicit status from the default.

**Wrapping does not inherit a status.** `treat::error("outer").with_error(inner)`
reports the default even when `inner` carries a `404`: the wrapping layer decides
what the client sees. To carry the inner status outward, read it before wrapping
and pass it to `with_source_status`, which sets it unless `self` already has one:

```rust
let inner = treat::error("not_found").with_status(404);
let inner_status = inner.status();
let outer = treat::error("lookup_failed")
    .with_error(inner)
    .with_source_status(inner_status);
assert_eq!(outer.status(), 404);
```

**Only an `ApiError` carries a status to the wire.** An `ApiResponse` has none,
and the adapters answer it with `200`. Converting an error into one — `.into()`,
`return result.into()`, or `?` in a handler whose error type is `ApiResponse` —
keeps the envelope and drops the status. Return the `ApiError` itself
(`Result<ApiResponse<T>, ApiError>`) whenever the status matters; see
[responses.md](responses.md#building-responses).

### Defaulting errors to 500

The `error-status-500` feature changes the default for errors that never set a
status: they report **500** instead of 200. Useful when clients or monitoring
only look at the status line, so an unhandled failure does not read as success.

```toml
treat = { version = "*", features = ["error-status-500"] }
```

Two things it does _not_ change:

- **An explicit status still wins.** `.with_status(404)` and `.with_code_status()`
  are untouched; only the unset case moves.
- **The response body is identical.** The status is transport-only — the failure
  still travels in `errors[]`.

Because this is a Cargo feature it is crate-global and additive: if anything in
the dependency graph enables it, every dependant gets `500` defaults. Prefer
per-error `.with_status(...)` when only some paths should change.

### `X-RPC-Status` header

The `rpc-status-header` feature adds an out-of-band operation result to every
framework response:

- `X-RPC-Status: ok` for an `ApiResponse` whose `errors[]` is empty.
- `X-RPC-Status: error` for an `ApiError` or an `ApiResponse` with errors.

The header is keyed on the envelope, not the HTTP status line. It still says
`error` when an error travels with the default `200 OK`, and it still says `ok`
for a successful envelope with a non-200 status set elsewhere.
