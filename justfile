set export
set dotenv-load

PROFILE := env_var_or_default("PROFILE", "release")

default:
    @just --list

PWD := invocation_directory()

# Install the cargo subcommands the other recipes call.
install:
    # `set-version` (used by `publish`) ships in cargo-edit; `fmt` and `clippy`
    # come from rustup and are not installed here.
    cargo install --locked cargo-deny cargo-edit cargo-machete cargo-nextest cargo-sort cargo-workspace-lints

lint:
    cargo fmt --all --check -- --unstable-features --error-on-unformatted
    cargo check
    cargo workspace-lints
    cargo clippy --all-targets
    cargo sort -c -w
    cargo machete
    # Last on purpose: a single advisory used to fail-fast and hide every
    # other check's output. It still fails the recipe, but after the rest ran.
    cargo deny --log-level error check advisories bans sources

fix:
    cargo clippy --fix --allow-dirty --allow-staged --all-features --all-targets
    cargo fmt --all -- --unstable-features --error-on-unformatted
    cargo sort -w
    cargo machete --fix

# `cargo publish --workspace` publishes every member, ordering them by their
# inter-dependencies and waiting for the registry index between uploads.
publish:
    cargo set-version ${CI_COMMIT_TAG#[vV]}
    cargo publish --workspace --allow-dirty --locked --no-verify $@

test *args='':
    cargo nextest run --run-ignored default {{ if PROFILE == "release" { "--release" } else { "" } }} $args

# treat's extension traits on erris's `TrackedResult` and `ApiError` as its
# error, axum handlers included; nightly only.
test-tracked *args='':
    cargo +nightly nextest run -p treat --features tracked,axum --test test_tracked_wrap --test test_tracked_api_error --test test_tracked_narrow $args

test-integration *args='':
    cargo nextest run --run-ignored ignored-only {{ if PROFILE == "release" { "--release" } else { "" } }} $args

test-all *args='':
    cargo nextest run --run-ignored all {{ if PROFILE == "release" { "--release" } else { "" } }} $args
