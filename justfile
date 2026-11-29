# Developer commands. Users install TATA from the releases page instead.

[doc("Format and lint, fixing what can be fixed")]
fix:
    cargo fmt --all
    cargo clippy --workspace --all-targets --fix --allow-dirty -- -D warnings

[doc("Format, lint, test, and dependency checks (same as CI)")]
check:
    cargo +nightly fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo test --workspace --locked
    cargo deny check

[doc("Run the desktop app (e.g. `just gui library`)")]
gui *ARGS:
    cargo run -p tata-app -- {{ARGS}}

[doc("Run the command-line tool (e.g. `just cli status`)")]
cli *ARGS:
    cargo run -p tata-cli -- {{ARGS}}
