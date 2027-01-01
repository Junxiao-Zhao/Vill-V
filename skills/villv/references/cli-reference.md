# Vill-V CLI & Protocol Reference

Reference for `vlv` (`0.1.0-beta.6`, SQLite `user_version = 4`, additive envelope `vlv_schema: "vlv/v0.1.0-beta.1"`). Exact flags and JSON input schemas live in `vlv <command> --help` — this file documents only launcher/version compatibility, non-obvious semantics, write-fence axioms, scheduling predicates, and error reactions. Entry: [../SKILL.md](../SKILL.md); execution loop: [execution.md](execution.md); topology & Flows A–D: [../adapters.md](../adapters.md).

## 1. Version, Launcher & Environment Variables

### Version Compatibility Matrix

| CLI Version | SQLite `user_version` | `vlv_schema` | Compatibility & Continuation |
| :--- | :---: | :--- | :--- |
| `0.1.0-beta.1` | `2` | `vlv/v0.1.0-beta.1` | Isolated v2 schema; continue in original `--state <dir>` with preserved Beta.1 pair. |
| `0.1.0-beta.2` | `3` | `vlv/v0.1.0-beta.1` | v3 schema; continues under Beta.2–Beta.4 pairs. |
| `0.1.0-beta.3` | `3` | `vlv/v0.1.0-beta.1` | Adds `show --brief`; continues under Beta.2–Beta.4 pairs. |
| `0.1.0-beta.4` | `3` | `vlv/v0.1.0-beta.1` | Adds built-in `trace` (JSON & `--html`); writes against v3 runs stay on Beta.4 pair. |
| `0.1.0-beta.5` | `4` | `vlv/v0.1.0-beta.1` | New runs use v4 (`vlv resource`, `run_active_nodes`, trace resource summaries). Reads v3 DBs read-only without migrating; rejects v2 / unknown schemas. |
| `0.1.0-beta.6` | `4` | `vlv/v0.1.0-beta.1` | Adds opt-in `--wait` to `resource acquire` and `resource select --acquire`. Same database compatibility as Beta.5. |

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
| `resource` | Schema v4 pool & slot leasing (`set`, `status`, `select`, `acquire`, `release`, `cooldown`, `recover`) — see [Resource Pool Commands (`vlv resource`)](#resource-pool-commands-vlv-resource). |

### Input Schemas & Single-Body Artifacts

- **Canonical keys & `deny_unknown_fields`**: Primary keys are `node_id`, `run_id`, `ask_id`, `note_id`, `event_seq` (no nested `node` wrapper); user-supplied `inputs`, `outputs`, `score`, note `content`, and raw event `data` stay opaque. `Contract` requires non-blank `goal`; `ReportPayload` requires `status` (`done|failed`) and non-blank `summary` (`outputs`/`escalations`/`followups` default `[]`, `score` defaults `null`).
- **Single-body artifacts**: Write long reports once to an attempt-scoped path outside worktrees (e.g., `$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/<file>.md`; CLI does not manage dirs/retention), then pass a concise `summary` and the path in `report --file`.

### Resource Pool Commands (`vlv resource`)

Execution resources (`provider`, `model`, `quota_group`, `tier`, `quota_class`, `options`) and generic concurrency slots (e.g. `heavy-build`) share one flat `resources` pool and node-lifecycle-bound `resource_leases` table. Cooldown expiry is evaluated purely from UTC timestamps inside SQLite transactions (no daemon/timers). Run `vlv resource <subcmd> --help` for flags.

```json
{
  "tier_order": ["light", "standard", "strong"],
  "providers": { "prov_a": { "disabled": false, "priority": 10, "denylist": ["*legacy*"] } },
  "resources": {
    "prov-a-model": { "provider": "prov_a", "model": "model-x", "quota_group": "prov-a-q", "tier": "strong", "quota_class": "normal", "capacity": 2, "options": {} },
    "heavy-build": { "capacity": 2 }
  },
  "roles": {
    "reviewer": { "min_tier": "strong", "prefer": ["model-x"], "recommended_effort": "high", "allow_scarce": false, "heterogeneous": true, "on_exhausted": "pause_wait" }
  }
}
```

- **Policy validation (`resource set`, `active` `root` only)**: Atomically replaces `tier_order`, `providers`, `resources`, and `roles` (`deny_unknown_fields`); rejects removing any resource with active leases (`CONFLICT`, exit `5`); preserves dynamic cooldowns on retained resources unless `--reset-health` is passed. `tier_order` defaults to `["light", "standard", "strong"]` (ascending rank; override explicitly if using custom tiers). Each provider allows `allowlist` XOR `denylist` (glob patterns on `model`), optional `disabled: true`, and `priority` (integer, default `100`, lower runs first); each resource allows `allowed_roles` XOR `disallowed_roles`.
- **Orthogonal model × provider selection (`resource select`)**: `roles.<role>.prefer[]` accepts exact `resource_id`s or `model` names (unmatched entries fail `resource set` with `USAGE_ERROR`). Model entries expand dynamically at `select` time ordered by `(provider.priority ASC, available_slots DESC, active_leases ASC, capacity DESC, resource_id ASC)`. Eligibility filters enforce provider `disabled`/filter, resource `allowed_roles`/`disallowed_roles`, `min_tier` (candidate `tier` rank in `tier_order` must be `>= min_tier` rank; missing/unranked tier is rejected), `allow_scarce` (default `false`; excludes `quota_class: "scarce"` unless `true`), and `--exclude`/`--exclude-model`. With `--acquire`, selects and acquires the primary resource plus all `--also` slots atomically in one SQLite `IMMEDIATE` transaction (all-or-nothing; writes zero leases on failure).
- **Bounded atomic `--wait` (`resource acquire`, `resource select --acquire`)**: Omitting `--wait` keeps immediate single-shot behavior (same error order, codes, details, and JSON without `waited_ms`). `--wait` (15-minute budget, 250 ms poll; `select` requires `--acquire`) retries transient capacity, probing-slot, and short-cooldown blockers in a sleep loop outside any transaction, with a coherent `Deferred` read preflight and fresh revalidation + all-or-nothing acquisition in one `BEGIN IMMEDIATE` write tx (zero leases on rollback). Fail fast (no sleep, no `wait_timed_out`) on fatal states: missing resource, holder lease collision, invalid actor/attempt/status/run-scope, incompatible probing-scope bundle, or long cooldown; `select` prefers a ready fallback over a waitable candidate and fails fast when none is ready/waitable. Success adds `waited_ms`; blocked/timeout errors return the blocked error with `wait_timed_out: true` on timeout, `waited_ms`, `skipped[]` for the skipped primary, and `blocked_by`/`holders`/`cooldown_until` for an applicable `--also` blocker. Long cooldowns observed while the remaining budget is positive fail fast without `wait_timed_out`; any still-live cooldown observed after an admitted retry exhausts the budget exits as timeout (`wait_timed_out: true`, `waited_ms`). SQLite `BUSY`/`LOCKED` is not retried.
- **Advisory effort vs. required options**: `recommended_effort` on a role is an advisory hint callers map to their harness effort option (overridable per complexity); keys pinned in `selected.options` are resource prerequisites and take precedence.
- **3-scope cooldown & `probing` cap=1 (`cooldown` / `recover`)**: Keyed by `(scope_type, scope_id)` across `resource`, `quota_group`, and `provider` (`cooldown --scope auto` resolves a resource with `quota_group` to that group; `recover --scope auto` on a resource matches an existing cooldown first—unexpired over expired, then `resource` > `quota_group` > `provider`—before falling back). Strictest matching scope wins: `cooldown` (`now < cooldown_until`, effective capacity `0`) > `probing` (`now >= cooldown_until`, **total active leases across the probing scope capped at `1`**) > `available`. Any `active` node may set cooldown (`--for` composite duration or future RFC3339 `--until`) and may `recover` once `probing`; only `root` may clear an unexpired cooldown.
- **Same-transaction auto-release**: `report`, `fail`, `cancel`, and `retry` release all leases held by affected nodes atomically (`resource_released`).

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

- **Warnings**: `NOTIFY_HOOK_FAILED`, `ROOT_RUN_NOTE_ON_CHILD`, `NOTES_TRUNCATED`, `IDEMPOTENT_REUSE_NON_PENDING`, `RECLAIMED_ACTIVE_NODE`, `NO_ACTIVE_RUNS`, `PARENT_OPEN_ASKS_BLOCKING`, `DEPENDENCY_NOT_FOUND`.

| Error `code` | Exit | Protocol Reaction (CLI `error.message` gives exact command context) |
| :--- | :---: | :--- |
| `USAGE_ERROR` | `2` | Fix flags/JSON — **except** if non-`root` lost `--attempt`: end turn for parent recovery (never copy from `show`/`next`). |
| `NOT_READY` | `3` | Open asks (`details.open_ask_ids`) or unmet `--after`/`broken_dep`: end turn for asks (`root` checks `tree` + `answer`) or repair deps (`amend`/`cancel`). |
| `INVALID_STATUS` | `3` | Action forbidden in current status; inspect `show`/`tree`. |
| `ACTIVE_DESCENDANTS` | `3` | Blocked by live descendants (`details.active_descendants`); wait, `cancel`, or `fail --cascade`. |
| `ACTIVE_RUN_EXISTS` | `3` | Candidate run exists in `--state`; inspect via `tree`/`show` or pass `--new-run`. |
| `BUDGET_EXCEEDED` | `3` | Depth/children/retries ceiling hit; stop expanding, `cancel`, or escalate. |
| `GUARDRAIL_VIOLATION` | `3` | Admission, mount, `--supersedes` scope/author, or non-`root` early `recover` violation. |
| `RESOURCE_EXHAUSTED` | `3` | No eligible resource or `--also` slot for `select`; honor `details.on_exhausted` and `next_cooldown_expiry` (never degrade protected roles). |
| `CAPACITY_EXHAUSTED` | `3` | `acquire` hit capacity or probing cap `1`; inspect `details.holders[]` (or whole-run `resource status --run <run_id>` when shared probing blocks a sibling) and wait, or on a multi-resource probing batch (`details.scope_id`) retry with at most `1` resource within that scope. |
| `RESOURCE_COOLDOWN` | `3` | `acquire` targeted an unexpired cooldown; wait until `details.cooldown_until`. |
| `DEPENDENCY_CYCLE` | `3` | Cycle in `--after`/`--add-after`/`retry` (`details.cycle_nodes`); fix edges via `amend`. |
| `AMBIGUOUS_ACTIVE_RUN` | `3` | `>= 2` candidate runs; pass explicit `<root_id>` / `--run` / `--node`. |
| `UNSUPPORTED_SCHEMA_VERSION` | `3` | Incompatible DB schema; open with matching launcher/binary pair (see §1). |
| `DATABASE_ERROR` | `3` | SQLite/integrity failure; inspect `details` and DB health. |
| `IO_ERROR` | `3` | Filesystem/path error (`--state`, cwd, or `trace --html`); fix path/permissions. |
| `NOT_FOUND` | `4` | Missing DB or entity (`run`/`node`/`ask`/`note`/`resource`/`role`/`target`); verify via `tree`/`show`/`note list`/`resource status`. |
| `CONFLICT` | `5` | `expected_attempt` -> lease lost, **stop turn**; `expected_target_attempt` -> discard stale `fail`; `expected_contract_version` -> `show`, align, re-submit; `sqlite_error` -> bounded backoff retry; also existing `--html` target, non-`open` ask, superseded note, `--key`/lease collision, or removing leased resources in `resource set`. |

### Exit Codes

`0`: Success · `1`: Launcher failure · `2`: `USAGE_ERROR` · `3`: Rule/storage rejection · `4`: `NOT_FOUND` · `5`: `CONFLICT`
