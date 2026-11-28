# Rust rewrite — progress log

Plan: [PLAN.md](PLAN.md). Branch: `rust`. Newest entries first within each phase.

| Phase | Scope | Status |
|---|---|---|
| 0 | Workspace scaffold, CI, GUI spike (Ely + GPUI Kit on gpui-pre 0.3.14) | in progress |
| 1 | tata-core: config, rubric, aliases, scoring, SQLite store | not started |
| 2 | tata-canvas: client + fetch | not started |
| 3 | tata-convert: ipynb/html/office/pdf → md, screenshots | not started |
| 4 | tata-llm + tata-pipeline + CLI | not started |
| 5 | tata-app core UX: onboarding, shell, assignment page, review, settings | not started |
| 6 | tata-plagiarism + view | not started |
| 7 | exam, publish, analyze, rubric gen, library editors | not started |
| 8 | packaging (cargo-dist), docs, remove Python | not started |

## Phase 0

- 2026-11-28 — Plan approved; docs/rust/ created.

## Open risks / notes

- Ely is "early" (no stable crate API); pinned to a git rev. crates.io `ely-core 0.2.0` targets gpui-pre 0.3.10, incompatible with GPUI Kit 0.11 (0.3.14) — must use git.
- Disk: `/home` is 97 % full (~124 GB free); gpui debug builds are large — watch `target/`.
