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

[doc("Regenerate the macOS app icon from assets/logo.svg (needs rsvg-convert, magick, png2icns)")]
[group("release")]
icons:
    #!/usr/bin/env bash
    set -euo pipefail
    tmp=$(mktemp -d)
    # macOS icons keep a margin around the tile (824 of 1024 px).
    for size in 16 32 48 128 256 512 1024; do
        inner=$(( size * 824 / 1024 ))
        rsvg-convert -w "$inner" -h "$inner" assets/logo.svg -o "$tmp/inner.png"
        magick "$tmp/inner.png" -background none -gravity center -extent "${size}x${size}" "$tmp/icon_${size}.png"
    done
    png2icns assets/macos/TATA.icns "$tmp"/icon_{16,32,48,128,256,512,1024}.png
    rm -rf "$tmp"

[doc("Refresh the bundled model catalog (models.dev, trimmed to OpenAI-compatible providers)")]
[group("release")]
presets:
    curl -sSf --max-time 120 https://models.dev/api.json \
      | jq -c '({"openai":1,"anthropic":1,"google":1,"groq":1,"mistral":1,"xai":1,"cerebras":1}) as $over \
          | with_entries(select(.value.api != null or $over[.key] != null)) \
          | map_values(.models |= map_values({id, name, attachment, tool_call, structured_output, modalities, limit}))' \
      | gzip -9 > crates/tata-llm/assets/models-dev.json.gz

[doc("Preview the release notes since the last version")]
[group("release")]
changelog:
    git cliff {{ CLIFF_OPTS }} --unreleased

[doc("Bump the version, update CHANGELOG.md, commit, and push main (starts CI and the release cache)")]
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
    typos CHANGELOG.md
    jj commit -m "chore(release): v$version"
    jj bookmark set main -r @-
    jj git push --bookmark main
    echo "Pushed main. Wait for CI and Release cache, then run: just tag"

[doc("Tag the version on main and push the tag (starts the release and packaging workflows)")]
[group("release")]
tag:
    #!/usr/bin/env bash
    set -euo pipefail
    version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
    jj tag set "v$version" -r main
    git push origin "refs/tags/v$version"
