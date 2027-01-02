# Vill-V CLI & Protocol Reference

Reference for `vlv` (`0.1.0-beta.7`, SQLite `user_version = 5`, envelope `vlv/v0.1.0-beta.1`). See `vlv <command> --help` for flags. Entry: [../SKILL.md](../SKILL.md); execution loop: [execution.md](execution.md); topology & Flows A–D: [../adapters.md](../adapters.md).

## 1. Version, Launcher & Environment Variables

### Version Compatibility Matrix

| CLI Version | SQLite `user_version` | `vlv_schema` | Compatibility & Continuation |
| :--- | :---: | :--- | :--- |
| `0.1.0-beta.1` | `2` | `vlv/v0.1.0-beta.1` | Isolated v2 schema; continue in original `--state <dir>` with preserved Beta.1 pair. |
| `0.1.0-beta.2` | `3` | `vlv/v0.1.0-beta.1` | v3 schema; continues under Beta.2–Beta.4 pairs. |
| `0.1.0-beta.3` | `3` | `vlv/v0.1.0-beta.1` | Adds `show --brief`; continues under Beta.2–Beta.4 pairs. |
| `0.1.0-beta.4` | `3` | `vlv/v0.1.0-beta.1` | Adds built-in `trace` (JSON & `--html`); writes against v3 runs stay on Beta.4 pair. |
| `0.1.0-beta.5` | `4` | `vlv/v0.1.0-beta.1` | New runs use v4 (`vlv resource`, `run_active_nodes`, trace resource summaries). Reads v3 DBs read-only without migrating; rejects v2 / unknown schemas. |
| `0.1.0-beta.6` | `4` | `vlv/v0.1.0-beta.1` | Adds opt-in resource waits. Same compatibility as Beta.5. |
| `0.1.0-beta.7` | `5` | `vlv/v0.1.0-beta.1` | Adds orthogonal model routes and external slots. Reads v3/v4 without migration. Use original pairs for writes and a fresh state directory for v5. |

- **Continuing existing runs**: Keep existing runs in their original `--state <dir>` with the paired launcher + binary (`VLV_BIN` if pointing to a preserved binary). If a `pending` node's saved brief points to an old launcher after switching pairs, recover read-only via `show <id> --brief`, verify initial-dispatch preconditions, and forward verbatim.
- **Launcher (`bin/vlv`, `bin/vlv.ps1`)**: Require exact version match, export `VLV_LAUNCHER`, and resolve in order: (1) `VLV_BIN` (fails fast on mismatch), (2) `PATH` (skips mismatches), (3) local `<repo>/target/{release,debug}/vlv` & `${CARGO_HOME:-$HOME/.cargo}/bin/vlv`, (4) stderr build/install hint (exit `1`). Launcher version failure exits `1` on stderr; incompatible DB schema returns JSON `UNSUPPORTED_SCHEMA_VERSION` (exit `3`).
- **Storage & env vars**: Bundled SQLite in WAL mode (`synchronous = NORMAL`). `VLV_STATE` is fallback when `--state` is omitted (briefs always pass `--state`); `VLV_NOTIFY` is fallback for `init --notify <cmd>` (5s post-commit timeout; sets `VLV_ASK_ID`, `VLV_NODE_ID`, `VLV_RUN_ID`, `VLV_QUESTION`, `VLV_STATE`; failure emits `NOTIFY_HOOK_FAILED` without rollback).

## 2. Commands & Non-Obvious Semantics

Run `vlv --help` or `vlv <command> --help` (including `vlv note <subcmd> --help` and `vlv resource <subcmd> --help`) for exact flags (see [Resource Pool Commands (`vlv resource`)](#resource-pool-commands-vlv-resource) for the `resource set` policy JSON shape). A **candidate run** is a non-terminal run whose root status is `active` or `failed`.

| Command | Non-Obvious Semantics & Pitfalls |
| :--- | :--- |
| `init` | Flat `data` (`parent_id: null`, `status: "active"`, `attempt: 1`, `contract_version: 1`). Fixes immutable `runs.max_depth` if `--max-depth` is set. Without `--new-run`, rejects `ACTIVE_RUN_EXISTS` only if a candidate run exists. |
| `spawn` | Requires `active` parent + `own_open_asks(parent) == 0`; repeatable `--after` (same run, non-`cancelled`, acyclic). Starts `pending` (`attempt: 0`, `contract_version: 1`). `--key` reuses non-`cancelled` child of same parent (`CONFLICT` on mismatch; if non-`pending`, returns `brief: null` + `IDEMPOTENT_REUSE_NON_PENDING`). |
| `resume` | Non-`root` CAS claim (`attempt += 1`; warns `RECLAIMED_ACTIVE_NODE` if `active` without `just_unblocked`/`needs_attention`). Returns own **`answered` asks only** (retaining `ask.attempt`) and `NoteIndex[]` (no `content`). |
| `show` | Read-only across all 5 statuses; returns all own asks and `NoteIndex[]` (no `content`). `--full` expands child `last_report`, note `content`, `recent_events[]` (max `5`), and `subtree_asks_summary`. `--brief` adds `format_brief` for `pending` nodes (`null` otherwise); read-only recovery is never a claim. |
| `tree` | Defaults to candidate runs (`NO_ACTIVE_RUNS` warning when only terminal runs exist); pass `--all` to include terminal runs. Surfaces `open_asks[]` across the run. |
| `trace` | Read-only single-transaction snapshot requiring explicit `--run <run_id>` (works on read-only DB/dir; omits `notify_cmd`; never reads external files). `--html <file>` writes a self-contained offline report only to a **new** path (`CONFLICT`, exit `5` if target exists) and prints a JSON export receipt. Snapshots contain full task prose/notes/paths — treat with the same sensitivity as the state DB. |
| `next` | Omits `<parent>` -> selects sole candidate run's `root` (`>= 2` -> `AMBIGUOUS_ACTIVE_RUN`). Returns `run_active_nodes` (global non-`root` `active` count), `can_report_done`, and 4 buckets (`ready_to_start` withheld with `PARENT_OPEN_ASKS_BLOCKING` if `parent_open_asks > 0`); `explain.blockers[]` appears only with `--explain`. |
| `report` | Persists `last_report` + `last_report_attempt = attempt` and atomically releases all leases held by `self` (`released_leases[]`). Non-`root` `done` needs `--attempt` + `--contract-version` and zero blocking descendants/subtree asks; `failed` auto-cancels own open asks and rejects `pending \| active` descendants. `root` omits `--contract-version`. |
| `fail` | Strict ancestor marks `pending \| active` non-`root` `failed`, cancels own open asks, and atomically releases leases on `target` + `--cascade` descendants (`--target-attempt` fences target; `--attempt` fences actor). Without `--cascade`, live descendants raise `ACTIVE_DESCENDANTS`. |
| `retry` | Resets `failed` non-`root` -> `pending` (or `failed` `root` -> `active`), increments `retry_count` & `attempt`, checks `max_retries`, verifies active ancestors & acyclicity, and defensively releases residual leases. |
| `cancel` | Strict ancestor (or `root` on self) cascades `cancelled` to non-terminal subtree, closes subtree open asks, atomically releases leases, and returns `affected_dependents[]`. Rejects `done \| cancelled`. |
| `amend` | Actor must be direct parent or `root`. `--contract` bumps `contract_version += 1` (cannot exceed immutable `runs.max_depth`; `--expected-contract-version` is optimistic lock). `--drop-after`/`--add-after` (`pending \| failed` only) run drop (`DEPENDENCY_NOT_FOUND` warning if absent) -> add -> cycle check without bumping `contract_version`. |
| `ask` | Keeps node `active`, records `attempt = node.attempt`, and fires optional notify hook post-commit. Allowed even when `own_open_asks > 0`. |
| `answer` | `active` `root` only; transitions `open` ask -> `answered` without mutating node status or creating a note. Non-`open` ask raises `CONFLICT`. |
| `note` | `note add`: `--content` is a literal string (`--content -` stores `-`; only file flags read stdin). Non-`root` mounts only on self; `root` may mount on any `pending \| active \| failed` node (or supersede an existing `run` note on a terminal mount). `--supersedes` requires `root` or original author on the exact same `run_id`, `scope`, and mount `node_id` (mismatch -> `GUARDRAIL_VIOLATION`, already superseded -> `CONFLICT`). `note list`: omitting `--node` returns `run` notes only (`--scope subtree` requires `--node`); with `--node <X>` (when `--scope` is omitted), returns `run` notes + `subtree` notes on `X` and ancestors (never descendants — query `--node <child> --scope subtree` to read a child's `subtree` notes). |
| `resource` | Resource pools and slot leasing (`set`, `status`, `acquire`, `release`, `cooldown`, `recover`) — see [Resource Pool Commands (`vlv resource`)](#resource-pool-commands-vlv-resource). |

### Input Schemas & Single-Body Artifacts

- **Canonical keys & `deny_unknown_fields`**: Primary keys are `node_id`, `run_id`, `ask_id`, `note_id`, `event_seq` (no nested `node` wrapper); user-supplied `inputs`, `outputs`, `score`, note `content`, and raw event `data` stay opaque. `Contract` requires non-blank `goal`; `ReportPayload` requires `status` (`done|failed`) and non-blank `summary` (`outputs`/`escalations`/`followups` default `[]`, `score` defaults `null`).
- **Single-body artifacts**: Write long reports once to an attempt-scoped path outside worktrees (e.g., `$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/<file>.md`; CLI does not manage dirs/retention), then pass a concise `summary` and the path in `report --file`.

### Resource Pool Commands (`vlv resource`)

Model leases use role-selected routes. External concurrency leases use named slots. Both are tied to nodes.

```json
{
  "quota_groups": {
    "pool-a": { "provider": "host-a", "weight": 3, "effort_key": "effort" },
    "pool-b": { "provider": "host-b" }
  },
  "models": {
    "model-x": { "tier": "strong", "routes": {
      "pool-a": { "capacity": 2, "cost_factor": 2 },
      "pool-b": { "capacity": 1, "dispatch_model": "host-model-x" }
    }}
  },
  "roles": {
    "reviewer": { "min_tier": "strong", "prefer": [["model-x"]], "recommended_effort": "high",
      "overrides": { "pool-b/model-x": { "effort": "high" } } }
  },
  "slots": { "heavy-build": { "capacity": 2 } }
}
```

- **`set --file <FILE|-> --as <root>`** replaces policy atomically. Routes are named `<quota_group>/<model_id>`. Route, pool, provider and slot names occupy disjoint namespaces. Pools can be disabled or unreferenced. Tiers default to `["light","standard","strong"]`. Removing a leased target or changing a leased route's provider or dispatch model returns `CONFLICT`. Retained cooldowns survive unless `--reset-health` is passed. Replace v4 policy JSON before starting a fresh v5 run.
- **`status [--run <run>] [--route <id>] [--slot <id>] [--node <holder>]`** shows policy, health and leases. Route and slot filters take the union, then the holder filter intersects it. Capacity counts all run leases. Published v3/v4 databases retain their historical read-only projection and reject the typed filters.
- **`acquire [--role <role>] [--slot <id>]... --for <child> --as <actor>`** commits one model route and/or slots atomically. For a role, only a direct parent or root may borrow for a pending or active non-root child, with explicit `--for` and no self-borrowing. Each node can hold one model route. Slot-only calls may also borrow for self and default `--for` to the actor. `--dry-run` checks the same live eligibility and slot capacity without leasing, ignores `--as`, rejects `--for`, `--wait` and `--attempt`, and needs v5.
- **Routing** draws from the first available `prefer` group, with the first eligible route per pool weighted by pool weight divided by route cost. Both default to 1. A preference token is an exact route or a logical model expanded in pool order. Each route may appear once per role. Filters include disabled pools, model role globs, `min_tier`, `allow_scarce`, and exclusions. `--exclude` uses exact route IDs. `--exclude-model` excludes all routes of every logical model whose ID or dispatch model matches the token exactly. Unknown tokens emit `UNMATCHED_EXCLUDE_MODEL` or appear in `details.unmatched_exclude_models` after snapshot-based failures.
- **Host dispatch** uses `route.provider_id`, `route.model` and `route.options`. Record `route.model_id` for cross-pool identity. Options merge role recommendation under the pool's `effort_key`, route defaults, model override, and exact route override in that order. Values are strings, booleans or finite numbers. A configured effort key takes a non-blank string. Top-level `recommended_effort` reflects the final effort value or role recommendation. Omit empty options if the host treats `{}` as clearing inherited options, as T3 Code does.
- **`--wait`** polls transient blockers outside transactions every 250 ms for up to 15 minutes. It pins the holder's attempt across preflight and the final write. The write transaction re-reads the latest policy, and missing slots, self-held slots or models, exhaustion from static filters, cooldowns longer than the remaining budget, and actor, holder or run errors all fail immediately; SQLite may wait up to 10s for a lock, and the resource wait loop does not retry `BUSY`/`LOCKED`. Ready fallbacks win over waiting. Check `skipped[].holders` for route contention and `blocked_by` for a full slot in a combined request. Successful waits return `waited_ms`. Timeouts include `wait_timed_out` and `waited_ms`.
- **`release --model [--slot <id>]...`**, **`release --slot <id>`** or **`release --all`** release actual matches, with `--for` defaulting to self. Roll back a failed launch using its actual leased targets and original holder. An empty match writes no event. `report`, `fail`, `cancel` and `retry` release both lease kinds in the same transaction.
- **`cooldown` / `recover`** cover route, quota group or provider. Slots reject both commands. Auto cooldown on a route targets its pool, while auto recover on a route prefers unexpired coverage and then route > pool > provider. Unexpired cooldowns block leasing and only root may clear them early. Expired cooldowns allow one probing lease across the covered routes.

### `NoteIndex` vs. Bodies & `latest_external_note_id`

- **`NoteIndex` rule**: Default `show` and `resume` return `NoteIndex` **without `content` — even when `omitted_notes == 0`**. Read required topics via `vlv note list --node <self> --topic "<tag>"` (raise `--limit` to `total_matching` on `NOTES_TRUNCATED`; pass `--include-superseded` for history).
- **`latest_external_note_id` / `parent_latest_external_note_id`**: Relative to node `X` in the same `run_id`, takes visible `run` notes + `subtree` notes on `X`/ancestors, excludes superseded notes and notes authored by `X`, and selects newest by `rowid DESC` (`null` if none), regardless of `--notes-limit`.
- **Key boundaries**: Session-local equality hint only (no cursor, ACK, wakeup, or gating effect). Descendant `subtree` notes (such as `breaker:*`) and sibling `subtree` notes do **not** change `X`'s hint; `root` answering an `ask` does not change it; when a reader authors a superseding note replacing its latest external note (e.g., `root` superseding another author's note), that author's own hint falls back to the prior external note or `null`, while other readers see the replacement as their newest external note.

## 3. Actor Admission, Write Fences & Open-Ask Axioms

1. **Mandatory `--as <actor>` & same-run**: Every write except `init` requires `--as <actor>` with `actor.run_id == target.run_id`.
2. **Terminal & `pending` / `failed` gates**: `done | cancelled` actors reject all writes (exception: `active` `root` may `--supersedes` an existing `run` note on a terminal mount). `pending` non-`root` allows only `resume`. `failed` non-`root` rejects writes; `failed` `root` allows only `retry` and `cancel` on self.
3. **Attempt fences**: Non-`root` writes outside `resume` require `active` + `--attempt <n>` (`root` optional, validated if passed). `resume` enforces CAS `--attempt <expected>` (`attempt += 1`). `fail --target-attempt <n>` fences the **target** against stale callbacks; `--attempt` on `cancel`/`retry`/`amend` fences the **actor** only.
4. **Open-ask gates**: Non-`root` with `own_open_asks > 0` allows only `ask`, `note add <self>`, `report <self> --status failed`, `resource release`, `resource cooldown`, or `resource recover` (others fail `NOT_READY`). `root` is never blocked from `answer` on its own open ask. Both `spawn` and `resume` require `parent.status == active && own_open_asks(parent) == 0` (`resume` also requires `own_blockers_empty(node)`).

## 4. Budgets & Scheduling Predicates

| Budget Key | Enforcement (`BUDGET_EXCEEDED`, exit `3`) |
| :--- | :--- |
| `max_depth` | `child.depth <= min(a.depth + a.budget.max_depth)` across ancestors `a`, AND `<= runs.max_depth` if set. |
| `max_children` | Parent's non-`cancelled` direct children `< min(limit)` across parent and ancestors. |
| `max_retries` | Before `retry`, `retry_count < min(a.budget.max_retries)` across ancestors incl. target. |

- **`own_blockers_empty(x)`**: `own_open_asks(x) == 0` AND all `--after` deps of `x` are `done`.
- **`just_unblocked(x)`**: `x.status == active && own_blockers_empty(x)` and an `answered` ask exists for `(x, x.attempt)` (clears when `resume` increments `attempt`).
- **`needs_attention(x)`**: `own_blockers_empty(x)`, `>= 1` direct child, AND any child is in `ready_to_start`, `failed`/`broken_dep`, `active && (just_unblocked || needs_attention)`, or all children are `done | cancelled`.
- **`can_report_done`**: `P.status == active`, `0` subtree open asks, and zero `pending | active | failed` descendants. `last_report_attempt < attempt` indicates a report from a prior attempt.

## 5. JSON Envelopes, Warnings, Error Codes & Exit Codes

Commands emit one `vlv/v0.1.0-beta.1` JSON envelope on stdout (`{"vlv_schema","ok","command","data","warnings"}` on success; `{"vlv_schema","ok":false,"command","error":{"code","exit_code","message","details"}}` on error). Plain text occurs only on `--help`/`--version`, bare TTY `vlv` (exit `2`), and launcher failure (stderr, exit `1`).

- **Warnings**: `NOTIFY_HOOK_FAILED`, `ROOT_RUN_NOTE_ON_CHILD`, `NOTES_TRUNCATED`, `IDEMPOTENT_REUSE_NON_PENDING`, `RECLAIMED_ACTIVE_NODE`, `NO_ACTIVE_RUNS`, `PARENT_OPEN_ASKS_BLOCKING`, `DEPENDENCY_NOT_FOUND`, `UNMATCHED_EXCLUDE_MODEL`.

| Error `code` | Exit | Protocol Reaction (CLI `error.message` gives exact command context) |
| :--- | :---: | :--- |
| `USAGE_ERROR` | `2` | Fix flags/JSON — **except** if non-`root` lost `--attempt`: end turn for parent recovery (never copy from `show`/`next`). |
| `NOT_READY` | `3` | Open asks (`details.open_ask_ids`) or unmet `--after`/`broken_dep`: end turn for asks (`root` checks `tree` + `answer`) or repair deps (`amend`/`cancel`). |
| `INVALID_STATUS` | `3` | Action forbidden in current status; inspect `show`/`tree`. |
| `ACTIVE_DESCENDANTS` | `3` | Blocked by live descendants (`details.active_descendants`); wait, `cancel`, or `fail --cascade`. |
| `ACTIVE_RUN_EXISTS` | `3` | Candidate run exists in `--state`; inspect via `tree`/`show` or pass `--new-run`. |
| `BUDGET_EXCEEDED` | `3` | Depth/children/retries ceiling hit; stop expanding, `cancel`, or escalate. |
| `GUARDRAIL_VIOLATION` | `3` | Admission, mount, `--supersedes` scope/author, or non-`root` early `recover` violation. |
| `RESOURCE_EXHAUSTED` | `3` | No eligible available model route. Honor `details.on_exhausted` and inspect `skipped` / `next_cooldown_expiry`. |
| `CAPACITY_EXHAUSTED` | `3` | Slot capacity reached. Inspect `details.holders` and `blocked_by` for combined requests. |
| `DEPENDENCY_CYCLE` | `3` | Cycle in `--after`/`--add-after`/`retry` (`details.cycle_nodes`); fix edges via `amend`. |
| `AMBIGUOUS_ACTIVE_RUN` | `3` | `>= 2` candidate runs; pass explicit `<root_id>` / `--run` / `--node`. |
| `UNSUPPORTED_SCHEMA_VERSION` | `3` | Incompatible DB schema; open with matching launcher/binary pair (see §1). |
| `DATABASE_ERROR` | `3` | SQLite/integrity failure; inspect `details` and DB health. |
| `IO_ERROR` | `3` | Filesystem/path error (`--state`, cwd, or `trace --html`); fix path/permissions. |
| `NOT_FOUND` | `4` | Missing DB or entity (`run`/`node`/`ask`/`note`/`resource`/`role`/`target`); verify via `tree`/`show`/`note list`/`resource status`. |
| `CONFLICT` | `5` | `expected_attempt` -> lease lost, **stop turn**; `expected_target_attempt` -> discard stale `fail`; `expected_contract_version` -> `show`, align, re-submit; `sqlite_error` -> bounded backoff retry; also existing `--html` target, non-`open` ask, superseded note, `--key`/lease collision, a changed holder attempt, or removing or rebinding leased targets in `resource set`. |

### Exit Codes

`0`: Success · `1`: Launcher failure · `2`: `USAGE_ERROR` · `3`: Rule/storage rejection · `4`: `NOT_FOUND` · `5`: `CONFLICT`
