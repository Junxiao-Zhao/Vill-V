# Vill-V Repository Map (Development)

This file governs **developing the Vill-V repository** itself. For running multi-agent orchestration on a project, follow [`skills/villv/SKILL.md`](skills/villv/SKILL.md).

## Verification & Smoke Path

Run formatting, strict lints, and all Rust + Python integration tests (requires `rustfmt`, `clippy`, and `python3` on `PATH`):

```bash
cargo fmt --all -- --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked
```

For read-only audits, run checks inside an isolated `/tmp` `git archive HEAD` copy with a temporary `CARGO_TARGET_DIR`. For an end-to-end CLI smoke check using the POSIX launcher, run the Bash sequence in [`README.md` (`CLI Quick Start`)](README.md#cli-quick-start) in a temporary `--state` directory.

## Module Layout & Dependency Direction

Keep dependencies strictly acyclic and unidirectional:

```text
main -> lib -> cli -> ops -> guardrail -> db -> {model, protocol} -> error
                       └─ trace -> resource -> resource/legacy (read-only v4)
```

- `src/model.rs` & `src/ops/resource.rs`: parse untrusted CLI/JSON inputs once at the boundary (`deny_unknown_fields`, strict typed values); do not duplicate checks across internal functions.
- `src/ops/resource/legacy.rs`: read-only projection for published `v4` resource tables (`v3` runs have no resource tables and return empty projections in `ops/resource.rs`).
- `tests/disclosure_audit.rs`: mechanically enforces doc byte budgets, local links/anchors, top-level + nested subcommand parity, error/warning code parity, launcher version parity, and reverse-disclosure CLI diagnostics.

## Non-Mechanized Invariants

1. **Staged-only pre-commit hook**: `.githooks/pre-commit` formats only staged `.rs` blobs and leaves working files untouched; run `cargo fmt --all` before staging to avoid post-commit diff drift.
2. **Progressive-disclosure budgets**: `skills/villv/references/cli-reference.md` and `skills/review-loop/SKILL.md` are near their 21 KB cap. Push new input/error guidance into CLI `--help`, self-healing errors, and `tests/disclosure_audit.rs` rather than expanding prose; prune superseded sentences when mechanizing a rule.
3. **Model/vendor neutrality**: Keep public docs, skills, and tests free of personal paths and concrete vendor model IDs.
4. **SQLite schema discipline**: `CURRENT_SCHEMA_VERSION` writes must enforce integrity in DDL (`PRAGMA foreign_keys = ON`, `CHECK`, `UNIQUE`); keep published older schemas (`v3`..`CURRENT`) readable via immutable read-only opens without auto-migrating on read.
