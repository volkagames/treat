# treat

`treat` is a Rust crate for RPC-style responses over HTTP.

The closer references are gRPC, where transport delivery and the RPC result are
separate, and GraphQL, where execution failures are returned in the response
body through `errors[]`.

It is not JSON:API. JSON:API is a large specification: a document format for
resources with typed identity, relationships, compound documents, sparse
fieldsets, sorting, pagination and filtering rules, and its own media type with
content negotiation. Adopting it means adopting all of that. treat is a plain
response format — one small envelope, an operation result inside it.

## Purpose

Most service APIs have more outcomes than the HTTP status registry can express:

- `user_not_found`
- `coupon_expired`
- `wrong_tenant`
- `payment_declined`
- `invalid_email`
- `quota_exceeded`

`treat` follows the RPC-over-HTTP boundary: HTTP describes delivery, while the
JSON envelope describes the operation result.

## Contract

Every response uses the same top-level shape.

Success responses contain `data` and may contain `meta`:

```json
{ "data": { ... }, "meta": { ... } }
```

Failure responses contain a non-empty `errors[]` array:

```json
{ "errors": [ { "code": "...", "message": "...", "source": { "pointer": "/email" }, "meta": { ... } } ] }
```

The serialization rules are deliberately small:

- success always has `data`, `null` when there is none;
- failure has non-empty `errors[]`;
- `meta` is optional and omitted when absent;
- an error entry omits each optional field it does not set (`message`,
  `source`, `type`, `instance`, `meta`);
- `data` and `errors[]` do not coexist in the serialized response.

Clients parse one schema and branch on `errors[]` and `code`. They do not infer
domain meaning from the HTTP status line.

## Error Model

`errors[]` is the primary failure channel. It is an array because one request can
fail for more than one reason, especially during validation or bulk operations.

Each error entry can contain:

| Field              | Purpose                                                   |
| ------------------ | --------------------------------------------------------- |
| `code`             | Stable machine-readable value. Clients match on this.     |
| `message`          | Human-readable text. Clients do not use it as logic.      |
| `source.pointer`   | JSON Pointer to the invalid request field.                |
| `source.parameter` | Query parameter that caused the failure.                  |
| `source.header`    | Header that caused the failure.                           |
| `type`             | Stable documentation URI, compatible with RFC 9457 style. |
| `instance`         | Identifier for this occurrence, often a request id.       |
| `meta`             | Structured service-specific detail.                       |

Server-side `ApiError` also keeps the original `erris` source chain and the
`#[track_caller]` location. Those details are for logs and diagnostics. By
default the client receives only the top-level API error; verbose serialization
is explicit.

## HTTP Status Policy and RPC Over HTTP

The default error status is `200 OK`.

That default follows the boundary used by RPC protocols over HTTP: HTTP
describes the transport exchange, while the response envelope describes the
operation result. If the service received the request, evaluated it, and returned
a complete JSON envelope, the exchange succeeded. A domain refusal such as
`coupon_expired`, `wrong_tenant`, or `quota_exceeded` is represented in
`errors[]`.

This is different from REST, where methods, status codes, cache behavior,
resource URIs, and intermediaries are part of the application contract. REST is
the right model for resource-oriented APIs and distributed hypermedia. `treat`
targets JSON-over-HTTP operations where service-specific failures often do not
fit the HTTP status registry.

The same split appears in other protocols:

- gRPC normally carries a successful HTTP/2 exchange as `:status 200` and puts
  the RPC result in `grpc-status`.
- GraphQL represents execution errors in the response body through `errors[]`
  once the operation was executed.

The reason is practical. Infrastructure acts on HTTP status before application
code reads the body: gateways can replace `5xx` bodies, retry policies and
circuit breakers can react to `5xx`, caches and proxies can apply protocol
rules, and generic middleware can count `4xx` / `5xx` against error budgets.
That is correct for transport and infrastructure failures, but it is the wrong
signal for a typed application result.

Use real HTTP statuses when the condition belongs to the transport layer or must
be visible to intermediaries:

| Condition                                                                   | Status        |
| --------------------------------------------------------------------------- | ------------- |
| Authentication or authorization must be handled by browser/gateway behavior | `401` / `403` |
| Resource routing must report absence                                        | `404`         |
| Rate limiting must be visible to generic clients or gateways                | `429`         |
| Request body failed before business logic ran                               | `400` / `422` |
| Server failed and the response cannot be trusted                            | `5xx`         |

`ApiError` supports this as a transport hint:

```rust
let err = treat::error("invalid_email").with_status(422);
```

The framework adapter applies that status. It is not serialized into the body
and it does not replace `errors[]`. The tradeoff is explicit: clients must read
the envelope to determine the operation result — or enable `rpc-status-header`,
which puts that answer in a header the way gRPC puts it in a trailer.

## Why This Shape

The envelope exists because application errors need a richer contract than the
HTTP status line can provide:

- clients match stable machine codes;
- validation can return one error per violated rule, each pointing at its field;
- bulk operations can return every relevant failure;
- logs keep source chains, caller locations, and framework-consistent response
  data.

That gives ordinary JSON-over-HTTP services an explicit operation result model:
`data` for success, `errors[]` for application failure, and HTTP status for
delivery semantics.

## Quick Example

```rust
use treat::prelude::*;

fn find_user(id: u64) -> Result<ApiResponse<User>, ApiError> {
    let user = db_lookup(id).ok_or_api_error("user_not_found")?;
    Ok(success(user))
}
```

Success:

```json
{ "data": { "...": "..." } }
```

Failure:

```json
{ "errors": [{ "code": "user_not_found" }] }
```

The handler uses ordinary `?` flow. `Option`, `bool`, `Result<T, E>`, and
`erris::Report` can be converted into `ApiError` through extension traits.

### Typed error codes

Use `ApiErrorCode` for the wire contract and keep handler results typed as
`treat::ApiError<ApiErrorCode>`.

```rust
use serde::{Deserialize, Serialize};

pub type ApiError = treat::ApiError<ApiErrorCode>;

#[allow(non_camel_case_types)]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, treat::ApiErrorCode)]
pub enum ApiErrorCode {
    database_error,
    illegal_session,
    invalid_argument,
    maintenance,
    shutdown,
    unauthorized,
}

pub async fn info() -> Result<treat::ApiResponse<InfoResponse>, ApiError> {
    let info = load_info().await.wrap_api_error(ApiErrorCode::database_error)?;
    Ok(treat::success(info))
}
```

## What The Crate Provides

- `ApiResponse<T, M>`: typed `{ data, meta, errors[] }` envelope.
- `ApiError<C>`: typed error with code, message, metadata, source chain,
  transport status hint, and caller location.
- `ErrorMessage`: serialized client-facing error entry.
- Derives for typed error enums: `ApiError`, `ApiErrorCode`,
  `FromErrorMessage`, and `WireEnum` for the wire names of RPC code enums.
- Framework adapters for actix-web, axum, and poem.
- Request extractors for actix-web and axum that report JSON parse and
  validation failures in the envelope, with field locators.
- OpenAPI schemas through `utoipa`.
- Request id, tracing root span, and OpenTelemetry middleware for actix-web
  and for axum (through tower).
- Ready-made typed `meta` slots such as pagination and rate limits.
- `treat::rpc`: the runtime generated RPC services link against — an axum
  server and a reqwest client that speak the envelope (see
  [`docs/rpc.md`](docs/rpc.md)).

## Workspace Layout

| Crate                                             | Purpose                                                                                 |
| ------------------------------------------------- | --------------------------------------------------------------------------------------- |
| [`treat`](crates/treat)                           | Facade crate. Depend on this in applications.                                           |
| [`treat-core`](crates/treat-core)                 | Envelope, errors, conversions, adapters, extractors, validation support.                |
| [`treat-derive`](crates/treat-derive)             | Proc macros for typed errors, response parsing, and RPC wire names.                     |
| [`treat-actix`](crates/treat-actix)               | actix-web middleware: logger, request id, root span, OpenTelemetry.                     |
| [`treat-tower`](crates/treat-tower)               | tower middleware for axum: request id, root span, OpenTelemetry.                        |
| [`treat-rpc`](crates/treat-rpc)                   | Runtime for generated RPC services: axum server and reqwest client (`treat::rpc`).      |
| [`treat-axum-logging`](crates/treat-axum-logging) | axum layer that logs the `ApiError` a response carries. Not re-exported by the facade.  |

All seven are published. The facade pulls in `treat-core` always and the rest
behind feature flags, so an application depends on `treat` alone;
`treat-axum-logging` is the exception, a dependency of its own (see
[`docs/frameworks.md`](docs/frameworks.md#error-logging-layer-for-axum-treat-axum-logging)
for how it pairs with `treat-tower`'s `TraceLayer`).

Two more members are not published. They are compile-only: the derive macros must
emit absolute paths, so a bare `ApiResponse` or a hardcoded `treat::` breaks the
build here instead of downstream.

| Crate                                                   | Checks that generated code resolves                   |
| ------------------------------------------------------- | ----------------------------------------------------- |
| [`treat-hygiene`](crates/treat-hygiene)                 | without the prelude, and without the facade in scope. |
| [`treat-hygiene-renamed`](crates/treat-hygiene-renamed) | when the facade is renamed to `envelope`.             |

## Features

The `treat` facade re-exports functionality behind feature flags.

| Feature             | Enables                                                                                        |
| ------------------- | ---------------------------------------------------------------------------------------------- |
| `derive`            | Derive macros. Enabled by default.                                                             |
| `actix`             | actix-web `Responder` / `ResponseError`, response inspection, middleware, telemetry.           |
| `axum`              | axum `IntoResponse`, response inspection.                                                      |
| `poem`              | poem `IntoResponse` / `ResponseError`, response inspection. No middleware or extractors.       |
| `openapi`           | `utoipa::ToSchema` support.                                                                    |
| `serde-path`        | `deserialize_body`: JSON body errors with field pointers. With `actix` / `axum`: `ApiJson<T>`. |
| `validator`         | Validation helpers that produce `errors[]` with field pointers.                                |
| `validator-extract` | `ApiValidated<T>` (with `actix` / `axum`). Implies `validator` and `serde-path`.               |
| `meta-slots`        | Typed `meta` helpers such as pagination and rate limits.                                       |
| `actix-middleware`  | actix request id, logger, and root span. Part of `actix`.                                      |
| `actix-telemetry`   | OpenTelemetry context propagation for actix. Part of `actix`.                                  |
| `tower-middleware`  | tower request id and root span middleware for axum, as `treat::tower`.                         |
| `tower-telemetry`   | OpenTelemetry context propagation for the tower middleware.                                    |
| `spantrace`         | Span traces on errors; also needs `ErrorLayer` (docs/errors.md).                               |
| `backtrace`         | Capture backtraces on errors.                                                                  |
| `verbose-error`     | Serialize full cause chains to clients.                                                        |
| `error-status-500`  | Default an error with no explicit status to `500` instead of `200`.                            |
| `rpc-status-header` | `X-RPC-Status: ok` / `error` on every envelope and `ApiError` response; with `rpc-server`, on bare, raw and SSE successes too. |
| `rpc`               | `treat::rpc::Runtime` for generated RPC code (docs/rpc.md).                                    |
| `rpc-server`        | axum server runtime for generated RPC code. Implies `rpc`.                                     |
| `rpc-client`        | reqwest client runtime for generated RPC code. Implies `rpc`.                                  |
| `rpc-client-rustls` | `rpc-client` with TLS (rustls), needed for `https` base URLs.                                  |
| `rpc-stream`        | Server-sent events and raw bodies for the RPC server or client. Implies `rpc`.                 |
| `nightly-provide`   | `std::error::Error::provide` support. Requires nightly.                                        |
| `tracked`           | erris `TrackedResult` support, `ApiError` as its error, `Narrow` on `erris::TrackedResult`. Nightly; not additive (see below). |

The crate builds on stable Rust (MSRV 1.88) unless `nightly-provide` or
`tracked` is enabled.

`tracked` is not additive: it turns on erris's `tracked` mode, which makes
`erris::Result` a `TrackedResult` across the whole build, your own code included.

With `tracked`, `ApiError` can be the error of an `erris::Result`, so handlers
use the same prelude `Ok`/`Err` as the code they call, and every `?` records its
hop on the error. With `axum` too, such a result is a handler's return type:

```rust
use erris::prelude::*;

type ApiResult<T> = erris::Result<T, ApiError<Code>>;

async fn get_user(Path(id): Path<u64>) -> ApiResult<ApiResponse<User>> {
    let user = load_user(id).await.wrap_api_error(Code::NotFound)?;
    Ok(success(user))
}
```

A `?` on an `ApiResult` inside a function returning `erris::Result<T>` makes a
`Report` that keeps the `ApiError` as its cause. The other way, a report becomes
an `ApiError` only where the code is named (`wrap_api_error`, `wrap_api_code`):
a bare `?` does not compile. The full set of rules is in
[docs/errors.md](docs/errors.md#the-tracked-feature-nightly).

A hop, whether from `?` under `tracked` or from an explicit `track()` /
`track_api_error()`, is a `&'static Location` pushed onto the error's `hops()`.
It does not touch the source chain, so it captures no span trace or backtrace,
whatever the `spantrace` / `backtrace` features. The first hop allocates the
list with room for four, and it grows by doubling after that, so tracking every
layer of a deep call stack stays cheap. A `?` on the line the error was raised on
records nothing. Nothing of this runs on the `Ok` path. Hops are rendered only
when the error is: in `Debug` and in the loggers' `error_hops` field.

While an error is still an `erris::Report` (before `wrap_api_error` turns it
into an `ApiError`), each hop is erris's own: one small report per hop that
reuses the span trace and backtrace already captured below it.

## Documentation

- Handbook: [`docs/`](docs/), starting at [`docs/README.md`](docs/README.md).
- API reference: [docs.rs/treat](https://docs.rs/treat).

## Development

```sh
just install   # cargo-nextest, cargo-deny, ... used by the recipes below
just test      # workspace tests, release profile (PROFILE=dev for a debug build)
just lint
```

The `tracked` tests need nightly and their own feature set, so `just test` does
not run them:

```sh
just test-tracked
```

## License

MIT. See [`LICENSE`](LICENSE).

`treat-actix` is an adapted derivative of
[`tracing-actix-web`](https://github.com/LukeMathWalker/tracing-actix-web) by
Luca Palmieri, used under the MIT License. See [`NOTICE`](NOTICE).
