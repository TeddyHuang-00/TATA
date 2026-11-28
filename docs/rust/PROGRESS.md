# Rust rewrite — progress log

Plan: [PLAN.md](PLAN.md). Branch: `rust`. Newest entries first within each phase.

| Phase | Scope | Status |
|---|---|---|
| 0 | Workspace scaffold, CI, GUI spike (Ely + GPUI Kit on gpui-pre 0.3.14) | ✅ done |
| 1 | tata-core: config, rubric, aliases, scoring, SQLite store | in progress |
| 2 | tata-canvas: client + fetch | not started |
| 3 | tata-convert: ipynb/html/office/pdf → md, screenshots | not started |
| 4 | tata-llm + tata-pipeline + CLI | not started |
| 5 | tata-app core UX: onboarding, shell, assignment page, review, settings | not started |
| 6 | tata-plagiarism + view | not started |
| 7 | exam, publish, analyze, rubric gen, library editors | not started |
| 8 | packaging (cargo-dist), docs, remove Python | not started |

## Phase 0 — done

- 2026-11-28 — CI (`.github/workflows/rust.yml`: fmt, clippy `-D warnings`, test on Linux/macOS/Windows + cargo-deny), `deny.toml`, `rust-toolchain.toml` (1.100.1), `just rs-check` / `just gui`.
  - deny: `unmaintained = "workspace"` because gpui drags in unmaintained transitive crates (zbus bits, rustybuzz, ttf-parser, paste, instant) we cannot replace.
- 2026-11-28 — Workspace + `tata-app` spike (`tata-gui` binary). **Ely (git rev `0f9d1c7`) + GPUI Kit 0.11 build together on gpui-pre 0.3.14** and render on Linux/niri/Vulkan. Depend on individual Ely crates (`ely-core` now), not the `ely-gpui-component` umbrella, which drags in ~30 crates. Debug profile builds deps at `opt-level = 2` (gpui is too slow unoptimized). Clean debug build ≈ 1.5 min.
- 2026-11-28 — Plan approved; docs/rust/ created.

## Phase 1

## Open risks / notes

- Screenshots on niri: `niri msg action screenshot-window --id <id> --path <abs>` (find id via `niri msg --json windows` + pid).

- Ely is "early" (no stable crate API); pinned to a git rev. crates.io `ely-core 0.2.0` targets gpui-pre 0.3.10, incompatible with GPUI Kit 0.11 (0.3.14) — must use git.
- Disk: `/home` is 97 % full (~124 GB free); gpui debug builds are large — watch `target/`.
