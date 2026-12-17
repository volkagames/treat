# Changelog

Notable changes to `treat`. Versions follow [Semantic Versioning](https://semver.org).

## [0.29.0] — unreleased

### Changed

- **The conversion methods' suffixes swapped: `_code` is the bare route,
  `_error` the declared one.** `ok_or_api_code(code)` / `wrap_api_code(err,
  code)` / `with_api_code(report, code)` build the error straight from the
  code — no `From` impl involved, a `#[message(...)]` on the variant is not
  applied. `ok_or_api_error(code)` / `wrap_api_error(err, code)` /
  `with_error_code(report, code)` go through `From<C> for ApiError<C>`, the
  impl `#[derive(ApiErrorCode)]` generates, so the declared message and
  status come along. The old names meant the opposite, so a call site that
  keeps an old name changes behaviour where the code type has a `From` impl
  (the declared message appears or drops); with a `&str` code the old
  declared names are a compile error, since no `From<&str>` exists.

- **The compound names follow the bare route's stem:**
  `ok_or_api_error_with_message` → `ok_or_api_code_with_message`,
  `wrap_api_error_and_message` → `wrap_api_code_and_message`,
  `wrap_api_error_with` → `wrap_api_code_with`,
  `with_api_default_code` → `with_error_default_code`,
  `with_error_code_and_message` → `with_api_code_and_message`.
  `wrap_api_error_default` keeps its name — it is on the declared route.

### Deprecated

- **The five compound names above remain as inline trait methods** under
  `#[deprecated(since = "0.29.0")]`, delegating to the new names with
  identical behaviour, so downstream code keeps compiling through the
  transition. The migration table is in `docs/errors.md`, "Transition: what
  was renamed".

### Security

- **serde_json 1.0.154 → 1.0.157**, for RUSTSEC-2026-0649 (deserializing
  `RawValue` from a `Map` skipped JSON validation).

### Fixed

- **`just lint` runs `cargo deny` last** and its `clippy` covers
  `--all-targets`. A single advisory used to fail-fast the recipe and hide
  every other check's output; the ordering now lets fmt, check,
  workspace-lints, clippy, sort and machete report first, with deny still
  failing the recipe. Benches and tests join the clippy gate, which bare
  `cargo clippy` never built.

- **The logging layer no longer allocates a `String` per request for the
  `request_id` span field.** A hyphenated UUID renders into a fixed-size
  buffer, so the field records a borrowed `str`.

- **The framework benches run at any feature combination.** They used to
  need actix, axum and poem on at once, so a run with a single feature
  silently skipped that feature's bench.