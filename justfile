# Developer commands. Users install TATA from the releases page instead.

CLIFF_OPTS := "--tag-pattern '^v[0-9]+\\.[0-9]+\\.[0-9]+$'"

_default:
    @just --list

[doc("Format code and tidy manifests")]
[group("housekeeping")]
format:
    cargo +nightly fmt --all
    cargo autoinherit --prefer-simple-dotted
    cargo sort --workspace > /dev/null 2>&1
    cargo sort-derives
    just --fmt --unstable

[doc("Type check, lint, and look for typos and unused dependencies")]
[group("housekeeping")]
check: format
    typos
    cargo machete
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo deny check

[doc("Fix lint warnings automatically (safely)")]
[group("housekeeping")]
fix: && format
    cargo clippy --fix --allow-dirty --allow-staged --workspace --all-targets

[doc("Run every test")]
[group("housekeeping")]
test: check
    cargo test --workspace --locked

[doc("Run the desktop app (e.g. `just gui library`)")]
[group("run")]
gui *ARGS:
    cargo run -p tata-app -- {{ ARGS }}

[doc("Run the command-line tool (e.g. `just cli status`)")]
[group("run")]
cli *ARGS:
    cargo run -p tata-cli -- {{ ARGS }}

[doc("Preview the release notes since the last version")]
[group("release")]
changelog:
    git cliff {{ CLIFF_OPTS }} --unreleased

[doc("Bump the version from the commits, update CHANGELOG.md, tag, and push (starts the release build)")]
[group("release")]
release VERSION="": test
    #!/usr/bin/env bash
    set -euo pipefail
    version="{{ VERSION }}"
    if [ -z "$version" ]; then version=$(git cliff {{ CLIFF_OPTS }} --bumped-version); fi
    version="${version#v}"
    read -rp "Release v$version? [y/N] " yn
    [ "$yn" = "y" ] || { echo "Aborting."; exit 1; }
    sed -i "0,/^version = \".*\"/s//version = \"$version\"/" Cargo.toml
    cargo update --workspace --quiet
    git cliff {{ CLIFF_OPTS }} --tag "v$version" -o CHANGELOG.md
    jj commit -m "chore(release): v$version"
    jj tag set "v$version" -r @-
    jj bookmark set main -r @-
    jj git push --bookmark main
    git push origin "refs/tags/v$version"
