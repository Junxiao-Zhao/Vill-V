# Vill-V CLI & Protocol Reference

Reference for `vlv` (`0.1.0-beta.5`; JSON envelope `vlv_schema: "vlv/v0.1.0-beta.1"`, unchanged since beta.1 for additive compatibility): version compatibility, legacy continuation, launcher lookup, SQLite storage, flags, 23 command output shapes (incl. `resource` pools/cooldowns/leases), `NoteIndex` & `latest_external_note_id` rules, note permissions, write-fence axioms, scheduling predicates, warnings, errors, and exit codes. Family entry: [../SKILL.md](../SKILL.md); shared execution protocol: [execution.md](execution.md); topology & Flows A–D: [../adapters.md](../adapters.md).

## 1. Version, Launcher & Environment Variables

### Version Compatibility Matrix

| CLI Version | SQLite `user_version` | `vlv_schema` | `show --brief` | `trace` | Launcher Accepts | Continuation & Compatibility |
| :--- | :---: | :--- | :---: | :---: | :--- | :--- |
| `0.1.0-beta.1` | `2` | `vlv/v0.1.0-beta.1` | No | No | Exact `0.1.0-beta.1` | Isolated from v3 (no migration); keep in original `--state <dir>` with paired Beta.1 launcher + binary. |
| `0.1.0-beta.2` | `3` | `vlv/v0.1.0-beta.1` | Updated builds only | No | Exact `0.1.0-beta.2` | Same v3 schema as Beta.3 and Beta.4; continues in place under Beta.3/Beta.4 pair. Rejects v2. |
| `0.1.0-beta.3` | `3` | `vlv/v0.1.0-beta.1` | Yes | No | Exact `0.1.0-beta.3` | Continues Beta.2/Beta.3 v3 runs in place, continues under Beta.4 pair, and remains readable by Beta.2 pair. Rejects v2 / unknown schemas. |
| `0.1.0-beta.4` | `3` | `vlv/v0.1.0-beta.1` | Yes | Yes (JSON & `--html`) | Exact `0.1.0-beta.4` | Continues Beta.2/Beta.3/Beta.4 v3 runs in place and remains readable by Beta.2/Beta.3 pairs; adds read-only `trace` replacing retired `tools/vlv-trace-html.py`. Writes against v3 DBs continue under paired `0.1.0-beta.4` binaries. Rejects v2 / unknown schemas. |
| `0.1.0-beta.5` | `4` | `vlv/v0.1.0-beta.1` | Yes | Yes (JSON & `--html`, incl. resources) | Exact `0.1.0-beta.5` | New runs start on v4 (`vlv resource` pools/cooldowns/leases, `run_active_nodes` in `next`, trace resource summaries). Reads v3 DBs read-only (`show`, `tree`, `trace`, `next`, `note list`, `resource status`, read-only `resource select`) without mutating them (empty resource summaries); writes against v3 continue under paired `0.1.0-beta.4`. Rejects v2 / unknown schemas. |

### Continuing Existing Runs

- **v4 (`0.1.0-beta.5`)**: Continue in the original `--state <dir>` with the paired `0.1.0-beta.5` launcher and binary.
- **v3 (`0.1.0-beta.2`–`0.1.0-beta.4`)**: `0.1.0-beta.5` reads v3 databases read-only (`show`, `tree`, `trace`, `next`, `note list`, `resource status`, read-only `resource select`) without migrating or mutating them. To continue writing to a v3 run, keep it in its original `--state <dir>` with the paired `0.1.0-beta.4` launcher and binary (see matrix above). If a `pending` node's saved brief still points to an old launcher after switching pairs, run `show <id> --brief` with the target pair against the original `--state <dir>`, verify initial-dispatch preconditions, and forward the new brief verbatim (do not edit briefs or claim twice).
- **v2**: Keep the run in its original `--state <dir>` with the preserved Beta.1 launcher and binary (set `VLV_LAUNCHER` too if an external caller resolves it):

```bash
# POSIX: continue a v2 run with the preserved Beta.1 pair
VLV_BIN=/abs/path/to/beta1/vlv /abs/path/to/beta1/skills/villv/bin/vlv --state /abs/path/to/v2-state tree
```

```powershell
# Windows (pwsh 7.3+): continue a v2 run with the preserved Beta.1 pair
$env:VLV_BIN = 'C:\path\to\beta1\vlv.exe'
& 'C:\path\to\beta1\skills\villv\bin\vlv.ps1' --state C:\path\to\v2-state tree
```

- **Failure distinction**: Launcher version failure prints to **stderr with exit `1`** before `vlv` runs, and occurs only when an explicit `VLV_BIN` fails validation or when candidate lookup is exhausted (`PATH` skips mismatches). A paired launcher + binary opening an incompatible DB schema returns JSON **`UNSUPPORTED_SCHEMA_VERSION` with exit `3`**.

### Storage (`SQLite WAL`)

- Bundled SQLite in WAL mode (`synchronous = NORMAL`: survives process crashes, though it does not guarantee the very last committed transaction on sudden OS/machine power loss).

### Launcher (`bin/vlv`, `bin/vlv.ps1`) & Environment Variables

- **Launcher (`bin/vlv`, `bin/vlv.ps1`)**: Run via `<SKILL_DIR>/bin/vlv --state <dir> ...` (POSIX `sh`) or `<SKILL_DIR>/bin/vlv.ps1 --state <dir> ...` (Windows `pwsh` 7.3+). Pass `--state <dir>` explicitly (`VLV_STATE` fallback only) and `--as <actor>` on writes except `init` (no actor env var). Only `root` answers asks (`--as <root_node_id>`). Launchers require the exact matching version per the matrix above (allowing valid SemVer build metadata and `vlv ` / `villv ` prefix), suppress `--version` noise, export `VLV_LAUNCHER`, and resolve in order:
  1. `VLV_BIN`: Explicit override; fails fast to stderr (exit `1`) if missing, non-executable, self-referential, or version-mismatched.
  2. `PATH` scan: Skips non-matching binaries and continues searching.
  3. Local Cargo & Cargo bin: `<repo_root>/target/release/vlv`, `<repo_root>/target/debug/vlv`, and `${CARGO_HOME:-$HOME/.cargo}/bin/vlv` (`.exe` on Windows).
  4. Fallback error: Prints `cargo install --path .`, `cargo build --release`, and `VLV_BIN` instructions to stderr and exits `1`.
- **Environment variables**:
  - `VLV_LAUNCHER`: Exported by `bin/vlv` / `bin/vlv.ps1` with the launcher's canonical absolute path.
  - `VLV_STATE`: Fallback `--state` dir when omitted (briefs MUST pass `--state <dir>`).
  - `VLV_BIN`: Explicit binary path override (use an absolute path across working dirs; must match the invoked launcher's version).
  - `VLV_NOTIFY`: Global `vlv ask` notify cmd (overridden by `init --notify <cmd>`). Read in **asking worker's env** — pass `init --notify <cmd>` if host strips child env vars.
- **Notify hook (`vlv ask`)**: Fires post-commit with a **5s timeout** (use absolute paths across worktrees) and 5 env vars: `VLV_ASK_ID`, `VLV_NODE_ID`, `VLV_RUN_ID`, `VLV_QUESTION`, `VLV_STATE`. Check `notify_triggered`, `notify_succeeded`, and `warnings` (`NOTIFY_HOOK_FAILED`); hook failure never rolls back the ask.

## 2. All 15 Commands & Flags

`0.1.0-beta.5` adds the `resource` command group (`7` subcommands), bringing the CLI to 16 top-level commands and 23 `command` output names (`note` splits into `note add` and `note list`; `resource` splits into `resource set`, `status`, `select`, `acquire`, `release`, `cooldown`, `recover`). For `show --brief` support, see the [Version Compatibility Matrix](#version-compatibility-matrix); on older builds, check `show --help` and keep using saved `spawn` receipts if unsupported.

| Group | Command | Exact Flags |
| :--- | :--- | :--- |
| **Lifecycle & Views (6)** | `init` | `init --goal "<g>" [--workspace <dir>] [--max-depth <n>] [--max-children <n>] [--max-retries <n>] [--notify <cmd>] [--new-run] [--contract <file\|->]` |
| | `spawn` | `spawn <parent> (--contract <f\|-> \| --goal "<g>" [--scope "<s>"] [--acceptance "<a>"] [--max-depth <n>] [--max-children <n>] [--max-retries <n>]) [--after <id>]... [--key <idem>] --as <parent> [--attempt <n>]` |
| | `resume` | `resume <id> --attempt <expected> [--notes-limit <n>] --as <id>` |
| | `show` | `show <id> [--full] [--brief] [--notes-limit <n>]` |
| | `tree` | `tree [--run <run_id>] [--node <node_id>] [--all]` |
| | `trace` | `trace --run <run_id> [--html <file>]` |
| **Scheduling & Transitions (6)** | `next` | `next [<parent>] [--explain]` |
| | `report` | `report <self> (--file <path\|-> \| --status <done\|failed> --summary "<t>" [--output <s>]...) --as <self> [--attempt <n>] [--contract-version <v>]` |
| | `fail` | `fail <target> [--target-attempt <n>] [--cascade] [--reason "<t>"] --as <ancestor> [--attempt <n>]` |
| | `retry` | `retry <target> [--reason "<t>"] --as <actor> [--attempt <n>]` |
| | `cancel` | `cancel <target> [--reason "<t>"] --as <actor> [--attempt <n>]` |
| | `amend` | `amend <target> [--contract <f\|->] [--expected-contract-version <v>] [--drop-after <id>]... [--add-after <id>]... --as <parent_or_root> [--attempt <n>]` |
| **HITL & Knowledge (3)** | `ask` | `ask <self> --question "<q>" [--option "<o>"]... [--context-ref "<r>"]... --as <self> [--attempt <n>]` |
| | `answer` | `answer <ask_id> [--attempt <n>] --text "<t>" [--option "<o>"] [--artifact "<r>"]... [--rationale "<r>"] --as <root>` |
| | `note` | `note add <node> --content "<t>" [--scope run\|subtree] [--topic "<tag>"] [--supersedes <id>] --as <actor> [--attempt <n>]` / `note list [--run <run_id>] [--node <node_id>] [--scope run\|subtree] [--topic "<tag>"] [--include-superseded] [--limit <n>]` |
| **Resource Pools (1)** | `resource` | `resource <set\|status\|select\|acquire\|release\|cooldown\|recover> ...` — see [Resource Pool Commands (`vlv resource`)](#resource-pool-commands-vlv-resource) |

### Unified Primary Keys & Input Schemas

- **Canonical keys & opaque data**: Output primary keys are `node_id`, `run_id`, `ask_id`, `note_id`, and `event_seq` (`root_node_id`, `parent_id`, `author_node_id`, `supersedes_note_id` preserved). User-submitted `inputs`, `outputs`, `score`, note `content`, and raw event `data` are opaque and never recursively renamed. No legacy aliases or nested `node` wrappers exist.
- **Input schemas (`deny_unknown_fields`)**:
  - `Contract`: `goal` (non-blank string per `trim()`), `scope` (`""`), `acceptance` (`""`), `budget` (`{max_depth, max_children, max_retries}` `u32 | null`), `inputs` (`array`). `init` `--goal`/`--max-*` override `--contract`; `spawn` `--contract` conflicts with inline flags.
  - `ReportPayload`: `status` (`"done" | "failed"`), `summary` (non-blank string per `trim()`), `outputs` (`array`, optional on input, defaults `[]`), optional `score` (`null`), `escalations` (`[]`), `followups` (`[]`). When non-null, output `last_report` materializes all 6 keys. Before any report is submitted, both `last_report` and `last_report_attempt` are `null` in `resume`, `show`, `show --full`, and `FullChild`.
  - **Single-body artifact input**: Write long reports once to an assigned persistent path per attempt (e.g., `$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/<file>.md`, skill convention only — CLI does not create dirs, copy, scan, or manage retention), then pass a concise `summary` and the persistent path in `report --file`:

```json
{
  "status": "done",
  "summary": "Round 2 review complete; 2 Medium items remain.",
  "outputs": ["/state/artifacts/run1/n17/1/review.md"]
}
```

### Exact `data` Output Shapes (All 23 `command` Values)

Let field sets **`N`** = `node_id, run_id, parent_id, status, attempt, contract_version`, **`R`** = `N + retry_count, contract, last_report, last_report_attempt, asks[], direct_children[], notes[], omitted_notes, latest_external_note_id`, and **`W`** = `node_id, event_seq, status` (expanded flat into `data`, never nested as `N`/`R`/`W` objects):

A **candidate run** is a non-terminal run whose root status is `active` or `failed`. `AskSummary` contains `ask_id`, `node_id`, `attempt`, `question`, and `answer_text`; a full `Ask` additionally contains `run_id`, `status`, `options[]`, `context_refs[]`, `selected_option`, `artifact_refs[]`, `rationale`, `created_at`, and `answered_at`.

| `command` | Exact `data` Fields | Value Constraints & Behavioral Specifics |
| :--- | :--- | :--- |
| `init` | `N, contract` | Flat (`parent_id: null`, `status: "active"`, `attempt: 1`, `contract_version: 1`, merged `contract`); no `root_node_id` or `node` wrapper. Fixes `runs.max_depth` if `--max-depth` is set. Without `--new-run`, rejects `ACTIVE_RUN_EXISTS` only if at least one candidate run exists; the first init needs no `--new-run`. |
| `spawn` | `N, idempotent_reused, brief` | Flat (no `contract` or `node` echo). Requires `active` parent + `own_open_asks(parent) == 0`; repeatable `--after <id>` (same run, non-`cancelled`, acyclic). Child starts `pending` (`attempt: 0`, `contract_version: 1`). `--key <idem>` reuses non-`cancelled` child of same parent (`CONFLICT` on contract/dependency mismatch; when `status != "pending"`, `idempotent_reused: true`, `brief: null`, warning `IDEMPOTENT_REUSE_NON_PENDING`). |
| `resume` | `R` | Non-`root` CAS claim (`attempt += 1`; warns `RECLAIMED_ACTIVE_NODE` if `active` and neither `just_unblocked` nor `needs_attention`). Constraints: `parent_id` non-null, `status: "active"`, `attempt >= 1`, `asks[]` has **own `answered` asks only** (retaining `ask.attempt`), `direct_children[]` is `Child[]`, `notes[]` is `NoteIndex[]` (no `content`, `superseded: false`, `--notes-limit` default `10`). Omits `recent_events`, `subtree_asks_summary`, `deps`, timestamps. |
| `show` | Default: `R, depth, created_at, updated_at, claimed_at, deps[]` · `--full`: `+ recent_events[], subtree_asks_summary` · `--brief`: `+ brief` | Pure read-only (all 5 statuses, `attempt >= 0`, `parent_id` nullable for `root`, own `asks[]` of all statuses `open\|answered\|cancelled`). `deps[]` is `Dependency[]` (`{node_id, status, goal}`). **Default**: `Child[]` (`{node_id, status, goal, attempt, contract_version}`) and `NoteIndex[]` (no `content`), omits `recent_events` & `subtree_asks_summary`. **`--full`**: upgrades `direct_children[]` to `FullChild[]` (`Child + last_report, last_report_attempt`), upgrades `notes[]` to `Note[]` (`+ content`, still `superseded: false` & `--notes-limit` default `10`), adds `recent_events[]` (max `5`, `{event_seq, run_id, node_id, event_type, actor_node_id, created_at, data}`) and `subtree_asks_summary` (`{open: AskSummary[], answered: AskSummary[]}` using `ask_id`, excluding self & `cancelled` nodes). **`--brief`** (opt-in; omitted without `--brief`, keeping default `show` and `show --full` compatible with `vlv/v0.1.0-beta.1` while `show --brief` is verified separately): adds `data.brief` via existing `format_brief` (`VLV_LAUNCHER` or `vlv`, state dir, `node_id`, `run_id`, `attempt`) for `pending` nodes and `null` for `active\|done\|failed\|cancelled` (incl. `root`). Zero extra queries or writes; composes with `--full` and `--notes-limit` (`NOTES_TRUNCATED` unchanged). Read-only fallback when the saved `spawn` receipt is lost (or points to an old launcher after switching pairs; see [Continuing Existing Runs](#continuing-existing-runs)) — separate from dispatch readiness (verify `contract`/`contract_version`, ownership, `next` `ready_to_start`, `parent_open_asks == 0`, and no live host unit; never guess `--key`, hand-craft commands, or treat read as claim). Never reads external files or dumps the DB. |
| `tree` | `runs[], tree[], open_asks[], status_counts` | `runs[]`: `{run_id, root_node_id, workspace, status}`. `tree[]`: `TreeNode` (`{node_id, run_id, parent_id, status, attempt, contract_version, depth, goal, dep_ids[], own_open_asks, children[]}`). `open_asks[]`: full `Ask[]` (`ask_id`, `status: "open"`). `status_counts`: `{}` when empty, else only present `NodeStatus` counts (`>= 1`). By default, `tree` shows candidate runs; `--all` includes terminal runs. Bare `tree` warns `NO_ACTIVE_RUNS` when there are no candidate runs and only terminal runs exist. |
| `trace` | Default (JSON): `source, observed_at, run, window, tree, summary, resources[], branches[], nodes[], dependencies[], amendments[], asks[], notes[], events[]` · `--html <file>`: `format, html_path, bytes_written, source, observed_at, run, window, counts` | Without `--html`, emits the full read-only JSON snapshot unchanged. Read-only single SQLite transaction (works on read-only DB/dir via immutable URI fallback; global `--as` ignored). Requires explicit `--run <run_id>` (missing -> `USAGE_ERROR`, exit `2`; discover runs with `tree --all`). `source`: `{state_dir, db_path, schema_version}`. `observed_at`: UTC execution metadata (never used for durations). `run`: `{run_id, root_node_id, root_status, workspace, max_depth, created_at}` (explicitly omits `notify_cmd`). `window`: `{start_at, last_event_seq, last_event_at, cutoff_at, wall_ms, duration_unit: "ms"}` (`last_event_seq` `i64` and `last_event_at` `string` non-null required; `cutoff_at` is the max recorded timestamp across `run.created_at`, `events.created_at`, `nodes.updated_at`, `asks.created_at`, `asks.answered_at`, `notes.created_at`; `duration_unit: "ms"` applies to all `*_ms` fields). `tree`: `{shape, max_depth, leaf_depths[], total_nodes, total_leaves, non_root_nodes, non_root_leaves, status_counts}` (`shape`: `"single_root" \| "flat" \| "nested" \| "mixed_depth"`). `resources[]`: current resource pool snapshot (empty `[]` on v3 DBs or runs without configured pools; same per-resource fields as `resource status`). `summary`: `leaf_outcomes` (`denominator_unit: "non_root_leaf_nodes"`, `total_leaves`, 8 mutually exclusive buckets `done_first_pass`, `done_after_reclaim`, `done_after_retry`, `active`, `pending`, `failed`, `cancelled_unclaimed`, `cancelled_after_claim`, plus `done_total`; `total_leaves: 0` on single-root), `leaf_claim_intervals` (`scope: "non_root_leaf_claim_intervals"`, `total_intervals`, `total_duration_ms`, `by_outcome` `{count, duration_ms}` across all 7 factual outcomes: `reported_done`, `reported_failed_with_outputs`, `reported_failed_without_outputs`, `failed_by_ancestor`, `cancelled`, `reclaimed`, `open`), `open_claim_interval_count` (all claimed nodes, containers and leaves), `claim_concurrency` (`scope: "non_root_leaf_claim_intervals"`, `{peak, peak_at, peak_offset_ms}`, half-open `[start_offset_ms, end_offset_ms)` sweep-line over positive-duration intervals with ends before starts at identical timestamps; claim-interval concurrency, not host session concurrency), `longest_branch` (`null` or `{node_id, wall_ms, is_open}`, not `critical_path`), `asks` (`total, open, answered, cancelled, wait_aggregation: "per_ask_sum", total_wait_ms, answered_wait_ms, open_wait_ms, cancelled_wait_ms`, distinct from per-interval union `ask_wait_ms`), `notes` (`total, active, superseded, ancestor_mounted` by tree relation), `amendments` (`total, contract_amended, deps_amended`), `dependencies` (`current_edges`), `events` (`total`), `retries` (`total_node_retries, nodes_retried`), `resources` (`{configured_resources, active_leases, active_cooldowns, unleased_claimed_leaves, per_resource[], cooldown_intervals[]}` where each `per_resource` entry has `{resource_id, capacity, peak_leases, total_acquisitions, cooldown_count}` and each `cooldown_intervals` entry has `{scope_type, scope_id, started_at, start_offset_ms, ended_at, end_offset_ms, duration_ms, reason}`). `branches[]`: `depth == 1` children (`[]` on single-root) with `node_id, idempotency_key, goal, status, attempt, contract_version, is_leaf, descendant_count, created_offset_ms, span_end_offset_ms, wall_ms, is_open, retry_total, ancestor_note_count, amendment_count, leaf_outcomes, leaf_claim_intervals` (`span_end_offset_ms` = `updated_offset_ms` when terminal, else `window.wall_ms` with `is_open: true`; when `is_leaf: true`, leaf set is `[branch]` with `total_leaves: 1`). `nodes[]`: all run nodes in `rowid` order (`node_id, run_id, parent_id, depth, branch_id, child_ids[], is_root, is_leaf, status, attempt, retry_count, contract_version, idempotency_key, contract, last_report, last_report_attempt, last_report_matches_current_attempt, claimed_at, created_at, updated_at, created_offset_ms, updated_offset_ms, dep_ids[], claim_count, intervals[], contract_revisions[], report_revisions[]`); `intervals[]` (`{attempt, start_event_seq, started_at, start_offset_ms, end_event_seq, ended_at, end_offset_ms, duration_ms, outcome, has_registered_outputs, ask_wait_ms}` with unioned ask overlap on `(node_id, attempt)` clamped to interval; open intervals use `outcome: "open"`, `end_event_seq: null`, `ended_at: null`, `end_offset_ms: window.wall_ms`); `contract_revisions[]` (`{event_seq, contract_version, event_type, actor_node_id, created_at}`) and `report_revisions[]` (`{event_seq, attempt, contract_version, status, has_registered_outputs, created_at}`) reference full payloads in `events[]` (no synthetic fallback). `dependencies[]`: `{node_id, depends_on_node_id}` ordered by `(node_id, depends_on_node_id)`. `amendments[]`: chronological `contract_amended`/`deps_amended` (`event_seq, node_id, actor_node_id, actor_relation, relation_hops, event_type, contract_version, add_after[], drop_after[], created_at, offset_ms`). `asks[]`: full `Ask` fields plus `created_offset_ms, ended_at, end_offset_ms, wait_ms` (`ended_at` is `answered_at` when answered, cancelling event timestamp when cancelled, `null` when open). `notes[]`: full `Note` fields (including superseded) plus `superseded_by_note_id, author_relation ("self" \| "ancestor"), relation_hops, created_offset_ms`. `events[]`: all run events untruncated in `seq ASC` order (`event_seq, run_id, node_id, event_type, actor_node_id, created_at, offset_ms, data`), including resource lifecycle events (`resource_policy_set`, `resource_acquired`, `resource_released`, `resource_cooldown`, `resource_recovered`). Opaque fields and nested keys follow standard `vlv` JSON value semantics (lossless arbitrary-precision float round-tripping is not guaranteed). **`--html <file>` (offline export)**: writes a self-contained offline English HTML report embedding the exact same snapshot — including the **Resource Pools & Cooldowns** panel (`#resources-panel`, displayed whenever resources, per-resource stats, or cooldown intervals are present) — to a **new** file (no Python or external network resources at runtime; interactive timezone and idle-gap folding controls affect display only and never alter raw durations; `-` is not treated as stdout) and emits a standard `vlv/v0.1.0-beta.1` JSON export receipt on stdout (see [Trace HTML Export Receipt](#trace-html-export-receipt)). While the embedded JSON payload preserves exact integer tokens, viewing and searching opaque integers outside JS `±Number.MAX_SAFE_INTEGER` verbatim in the browser requires native `JSON.parse` reviver `context.source` and `JSON.rawJSON`. DB/run validation runs before file creation, so `NOT_FOUND`, `UNSUPPORTED_SCHEMA_VERSION`, and `DATABASE_ERROR` create no file; an existing target path (file, directory, symlink, or DB) returns `CONFLICT` (exit `5`, never overwrites); empty `--html ""` returns `USAGE_ERROR` (exit `2`); a missing parent dir or other filesystem failure returns `IO_ERROR` (exit `3`; if write/flush fails partway, the newly created file may be incomplete). Errors: missing DB/state dir or unknown `--run` -> `NOT_FOUND` (exit `4`, does not create DB or dir); unsupported schema (`< 3` or `> 4`) -> `UNSUPPORTED_SCHEMA_VERSION` (exit `3`); malformed timestamps, missing run event history, cancelled ask without cancelling event, or missing required event payload fields -> `DATABASE_ERROR` (exit `3`, no synthetic fallbacks). Never reads external files referenced in `inputs`/`outputs`/`artifact_refs`/`context_refs`, and never executes or exports `notify_cmd`. **Sensitivity**: full snapshots (both exported JSON and embedded HTML) contain task prose, notes, asks, and local paths — handle them with the same access-control sensitivity as the raw state DB and source materials. |
| `next` | `parent_id, parent_status, parent_attempt, parent_contract_version, parent_latest_external_note_id, parent_open_asks, run_active_nodes, can_report_done, ready_to_start[], active[], needs_action[], waiting_deps[]` (`+ explain` if `--explain`) | With `<parent>` omitted, selects the sole candidate run's `root` (`>= 2` candidate runs -> `AMBIGUOUS_ACTIVE_RUN`; `0` -> 5 nullable `parent_*` fields `null`, `parent_open_asks: 0`, `run_active_nodes: 0`, `can_report_done: false`, all 4 buckets `[]`, and `explain: {blockers: []}` if `--explain`). A sole `failed` root is selected and, like any existing non-`active` explicit `<parent>`, returns its actual `parent_*` fields, `parent_open_asks: 0`, `run_active_nodes`, `can_report_done: false`, empty buckets, and `explain: {blockers: []}` if `--explain`. An explicit nonexistent `<parent>` returns `NOT_FOUND`. `run_active_nodes` counts non-`root` `active` nodes across the entire run (global in-flight WIP visibility). `ready_to_start[]`: `{node_id, status: "pending", goal, attempt, contract_version}` (withheld with `PARENT_OPEN_ASKS_BLOCKING` if `parent_open_asks > 0`). `active[]`: `{node_id, status: "active", goal, attempt, contract_version, has_children, own_open_asks, subtree_open_asks, resumable, just_unblocked, needs_attention}`. `needs_action[]`: `failed` (`{node_id, status: "failed", goal, attempt, contract_version, reason: "failed"}`, no `unsatisfied_deps`) or `broken_dep` (`{node_id, status: "pending", goal, attempt, contract_version, reason: "broken_dep", unsatisfied_deps[]}`). `waiting_deps[]`: `{node_id, status: "pending", goal, attempt, contract_version, unsatisfied_deps[]}`. `explain.blockers[]` (`{node_id, status, open_ask_ids[], unsatisfied_deps[], has_cancelled_dep, in_subtree}`) is emitted **only** when `--explain` is passed. |
| `report` | `W, attempt, last_report_attempt, cancelled_asks[], released_leases[]` | Persists `last_report` and sets `last_report_attempt` to the node's current `attempt` (`>= 1`). Atomically releases all `resource_leases` held by `self` inside the same transaction (`released_leases[]`, event `resource_released` with reason `"node_done"` or `"node_failed"`). Non-`root` `done` needs `--attempt` + `--contract-version` (blocked by subtree open asks or `pending \| active \| failed` descendants). Non-`root` `failed` needs `--attempt`, auto-cancels own open asks (`cancelled_asks[]`), and rejects `pending \| active` descendants. `root` omits `--contract-version` and optional `--attempt`. |
| `fail` | `W, cancelled_descendants[], cancelled_asks[], affected_dependents[], released_leases[]` | Strict ancestor sets `pending \| active` non-`root` to `failed`, cancels own open asks (`cancelled_asks[]`), and checks `--target-attempt <n>` against the target's current attempt (actor `--attempt` checks actor only). `--cascade` cancels `pending \| active \| failed` strict descendants (`cancelled_descendants[]`, excluding target) + their open asks; else `ACTIVE_DESCENDANTS`. Atomically releases leases held by `target` and all `cancelled_descendants` (`released_leases[]`, event `resource_released`, reason `"node_failed"`). `affected_dependents[]` lists non-terminal nodes directly depending on newly cancelled nodes. |
| `retry` | `W, attempt, retry_count, released_leases[]` | Resets `failed` non-`root` -> `pending` (or `failed` `root` -> `active`), checks `max_retries`, increments `retry_count += 1` (`>= 1`) & `attempt += 1` (`>= 1`), defensively releases any residual leases on `target` (`released_leases[]`, event `resource_released`, reason `"node_retried"`), and verifies active ancestors & acyclicity. `--attempt <n>` checks actor only. |
| `cancel` | `W, cancelled_nodes[], cancelled_asks[], affected_dependents[], released_leases[]` | Strict ancestor or `root` on self cancels target + non-terminal subtree (`cancelled_nodes[]` min `1`, includes target) + subtree open asks; atomically releases leases for all `cancelled_nodes` (`released_leases[]`, event `resource_released`); rejects `done \| cancelled`. `--attempt <n>` checks actor only. |
| `amend` | `W, contract_version` | Actor MUST be `target.parent_id` or `run.root_node_id`; needs `>= 1` of `--contract`, `--drop-after`, `--add-after`. `--attempt <n>` checks actor only. `--contract` (`pending \| active \| failed`) increments `contract_version += 1` + logs snapshot (`--expected-contract-version <v>` is optimistic lock; only when `runs.max_depth == Some(M)`, setting `root` `max_depth` to `null` or `target.depth + new_max_depth > M` raises `BUDGET_EXCEEDED`; when `runs.max_depth` is unset, `root` may submit `null` `max_depth`). `--drop-after`/`--add-after` (`pending \| failed` only) run drop (`DEPENDENCY_NOT_FOUND` warning if absent) -> add (same run, non-self-loop, non-`cancelled`) -> cycle check without bumping `contract_version`. |
| `ask` | `node_id, event_seq, ask_id, status, attempt, notify_triggered, notify_succeeded` | Keeps `active`, `status: "open"`, and sets `attempt` to the node's current `attempt` (`>= 1`); allowed when `own_open_asks > 0`. If `notify_triggered == false`, `notify_succeeded == false`. |
| `answer` | `node_id, event_seq, ask_id, status` | `root` (`active`, optional `--attempt`) sets ask `status: "answered"`; `node_id` is the asking node. Rejects non-`open` asks (`CONFLICT`). Does not mutate node statuses or create a Note. |
| `note add` | `note_id, run_id, node_id, author_node_id, scope, topic, supersedes_note_id, event_seq` | Pass `--content` as one literal argument (e.g., `--content "$json"`; `--content -` stores `-`, only file flags such as `report --file -` read stdin). Defaults `--scope run` (`root` on non-`root` warns `ROOT_RUN_NOTE_ON_CHILD`); `--scope subtree` limits visibility to mount `node_id` + descendants. **Mounting & permissions**: `author_node_id = actor`; non-`root` actors may mount ONLY on themselves (`actor == target`); only `root` may mount on another node in the same run. Target must be `pending \| active \| failed` (exception: an `active` `root` may supersede an existing `run`-scoped note on a `done \| cancelled` mount). `--supersedes <old_id>` allowed ONLY for `root` or original `author_node_id`, same `run_id`, `scope`, and mount `node_id` (mismatch -> `GUARDRAIL_VIOLATION`, NOT `CONFLICT`; already superseded -> `CONFLICT`). No `content` echo. |
| `note list` | `notes[], total_matching, omitted_notes` | `notes[]` is `Note[]` (each with `note_id` & `content`; default `--limit 50`). **Visibility**: omitting `--node` returns same-run `run`-scoped notes only (`--scope subtree` requires `--node`, else `USAGE_ERROR`; `>= 2` candidate runs without `--run`/`--node` -> `AMBIGUOUS_ACTIVE_RUN`). With `--node <X>`, omitting `--scope` returns same-run `run`-scoped notes plus `subtree`-scoped notes mounted on `X` or `X`'s ancestors; explicit `--scope run\|subtree` filters that visible union (never descendants' `subtree` notes — query `note list --node <child> --scope subtree` to read a child's `subtree` notes). On `NOTES_TRUNCATED`, raise `--limit` to `total_matching` or filter `--topic`. |

### Resource Pool Commands (`vlv resource`)

Available on schema v4 (`0.1.0-beta.5+`). Execution resources (opaque `provider`, `model`, `quota_group`, `tier`, `quota_class`, `options`) and generic concurrency slots (e.g., `mr-slot`, `heavy-build`, `review-window`) share one flat `resources` pool and one node-lifecycle-bound `resource_leases` table. `vlv` stores zero host handles and runs no timers — cooldown expiry is evaluated purely at read/write time from UTC wall-clock timestamps inside SQLite transactions.

| Subcommand | Exact Flags | Actor / Gate | Exact `data` Fields & Semantics |
| :--- | :--- | :--- | :--- |
| `resource set` | `resource set --file <path\|-> [--run <run_id>] [--reset-health] [--attempt <n>] --as <root>` | `active` `root` only | `run_id, tier_order[], provider_count, resource_count, role_count, reset_health, cleared_cooldowns, event_seq`. Atomically replaces `resource_providers`, `resources`, and `resource_roles` from JSON (`deny_unknown_fields`). Rejects removing resources with active leases (`CONFLICT`, exit `5`). Preserves dynamic `resource_cooldowns` on retained resources unless `--reset-health` is passed. Emits `resource_policy_set`. |
| `resource status` | `resource status [--run <run_id>] [--resource <res_id>] [--node <holder_id>]` | Read-only (any actor; works on v3 returning empty lists) | `run_id, run_active_nodes, tier_order[], providers[], resources[], cooldowns[], roles[]`. Each entry in `resources[]` includes `resource_id, provider_id, model, quota_group, tier, quota_class, options, health (available\|cooldown\|probing), cooldown_until, remaining_ms, capacity, effective_capacity, active_leases, available_slots, provider_blocked, provider_block_reason, holders[], updated_at`. |
| `resource select` | `resource select --role <role> [--exclude <res_id>]... [--exclude-model <model>]... [--acquire [--for <node_id>] [--also <res_id>]... --as <actor> [--attempt <n>]] [--run <run_id>]` | Read-only without `--acquire`; `active` self, direct parent, or `root` with `--acquire` | `run_id, role, recommended_effort, selected{resource_id, provider_id, model, quota_group, tier, quota_class, options, health, effective_capacity, available_slots}, acquired, holder_node_id (if acquired), leases[], skipped[]`. Evaluates `role.prefer[]` against provider `disabled`/allowlist/denylist, resource `allowed_roles`/`disallowed_roles`, `min_tier`, `allow_scarce`, `--exclude*` (heterogeneous filtering), effective health, and available slots. With `--acquire`, selects and acquires the primary resource **plus all `--also` slots atomically** in one SQLite `IMMEDIATE` transaction (all-or-nothing; writes zero leases and returns `RESOURCE_EXHAUSTED`, exit `3`, with `skipped[]`, `on_exhausted`, and `next_cooldown_expiry` on failure). |
| `resource acquire` | `resource acquire <res_id>... [--for <node_id>] [--attempt <n>] --as <actor>` | `active` self, direct parent, or `root` | `run_id, holder_node_id, leases[]`. Atomically acquires 1+ named resources for `holder` (`--for` defaults to `actor`). Parent pre-dispatch acquisition for a `pending` child requires `own_open_asks(actor) == 0`. Rejects `cooldown` (`RESOURCE_COOLDOWN`, exit `3`), full capacity or probing contention (`CAPACITY_EXHAUSTED`, exit `3`), and duplicate lease by same holder (`CONFLICT`, exit `5`). Emits `resource_acquired`. |
| `resource release` | `resource release ([<res_id>...] \| --all) [--for <node_id>] [--attempt <n>] --as <actor>` | `active` self, direct parent, or `root` | `run_id, holder_node_id, released_leases[]`. Releases specified leases or `--all` held by `holder` (used after a short-lived slot finishes or to roll back pre-dispatch leases when host launch fails). Emits `resource_released` (`reason: "explicit_release"`). |
| `resource cooldown` | `resource cooldown <target> [--scope auto\|resource\|quota-group\|provider] (--until <RFC3339> \| --for <dur>) --reason "<t>" [--evidence "<r>"] [--attempt <n>] --as <actor>` | Any `active` node in run | `run_id, scope_type, scope_id, health_state, cooldown_until, remaining_ms, reason, evidence, affected_resources[], event_seq`. `--scope auto` (default) resolves a resource with `quota_group` to that shared `quota_group`, otherwise to `resource`, then checks matching `quota_group` or `provider`. `--for` accepts strictly positive composite durations (`90s`, `30m`, `2h22m`, `1d12h`; units `d`, `h`, `m`, `s`, `ms`, no duplicate units); `--until` requires a future RFC3339 timestamp with timezone. Passing both/neither or malformed/past values returns `USAGE_ERROR` (exit `2`). Emits `resource_cooldown`. |
| `resource recover` | `resource recover <target> [--scope auto\|resource\|quota-group\|provider] [--reason "<t>"] [--attempt <n>] --as <actor>` | `root` anytime; any `active` node only when effective state is `probing` | `run_id, scope_type, scope_id, health_state, cleared_from (when changed), already_available, affected_resources[], event_seq (when changed)`. Clears `cooldown`/`probing` back to `available`, restoring full `capacity`. Non-`root` attempting to clear an unexpired cooldown fails with `GUARDRAIL_VIOLATION` (exit `3`). Emits `resource_recovered`. |

**Key policy & health invariants:**
- **Allowlist XOR denylist & whole-provider disable**: Each provider accepts optional `disabled: true` (blocks all resources under that provider), optional `priority` (integer, default `100`, lower runs first when multiple providers offer the same model), and at most one of `allowlist` or `denylist` (glob patterns `*`, `?` against `model`); each resource accepts at most one of `allowed_roles` or `disallowed_roles` (glob patterns against `role_name`). Specifying both in either pair fails with `USAGE_ERROR` (exit `2`). Unknown JSON fields are rejected (`deny_unknown_fields`).
- **Orthogonal model × provider preference**: `resource_providers.priority` (default `100`, persisted and shown in `resource status`) ranks providers independently of `roles.<role>.prefer[]` (persisted losslessly; `resource status` also reports live `resolved_prefer[]`). Each entry in `prefer[]` may name either an exact `resource_id` (pinned directly) or a `model` name; unmatched entries fail `resource set` with `USAGE_ERROR` (exit `2`). At `resource select` time, model entries expand dynamically across all matching resources ordered by `(provider.priority ASC, available_slots DESC, active_leases ASC, capacity DESC, resource_id ASC)` — strictly honoring higher-priority providers while automatically load-balancing across equal-priority peers.
- **Tier ordering**: Optional run-level `tier_order` (default `["light", "standard", "strong"]`) governs `role.min_tier` comparisons.
- **Advisory role effort (`recommended_effort`) vs. required `resource.options`**: Roles may specify an optional non-blank vendor-agnostic `recommended_effort` (e.g., `"low"`, `"medium"`, `"high"`), persisted on `resource_roles` and returned in `resource status` and `resource select`. Callers map this advisory hint to their harness's effort parameter and may override it per task complexity, keeping `resource.options` strictly for required provider switches or model-specific prerequisites. When a key is explicitly pinned in `selected.options`, that resource-level prerequisite takes precedence over `recommended_effort`.
- **3-scope cooldown & read-time `probing` cap=1**: Cooldowns are keyed by `(scope_type, scope_id)` across `resource`, `quota_group`, and `provider`. Effective health is the strictest matching scope: `cooldown` (`now < cooldown_until`, effective capacity `0`) > `probing` (`now >= cooldown_until`, **total active leases across all resources sharing that probing scope capped at `1`** to prevent thundering-herd retries) > `available`. Once a probe succeeds, `resource recover` clears the record to restore full capacity.
- **Same-transaction terminal auto-release**: `report` (`done`/`failed`), `fail` (incl. `--cascade` descendants), `cancel` (all `cancelled_nodes`), and `retry` (defensive cleanup) release leases atomically inside their write transaction and emit `resource_released`.

### Trace HTML Export Receipt

With `trace --run <run_id> --html <file>`, stdout emits the standard `vlv/v0.1.0-beta.1` envelope (`command: "trace"`, `ok: true`, `warnings: []`) with `data`:

```json
{
  "format": "html",
  "html_path": "/abs/path/to/report.html",
  "bytes_written": 12345,
  "source": { "state_dir": "...", "db_path": "...", "schema_version": 4 },
  "observed_at": "2026-12-22T03:00:00.000Z",
  "run": { "run_id": "run1", "root_node_id": "n1", "root_status": "done", "workspace": "...", "max_depth": 2, "created_at": "..." },
  "window": { "start_at": "...", "last_event_seq": 130, "last_event_at": "...", "cutoff_at": "...", "wall_ms": 12345, "duration_unit": "ms" },
  "counts": { "nodes": 21, "events": 130, "notes": 10, "asks": 0, "dependencies": 0, "amendments": 0, "resources": 0 }
}
```

### Migrating from tools/vlv-trace-html.py

The standalone Python exporter `tools/vlv-trace-html.py` has been retired in `0.1.0-beta.4` and replaced by built-in `vlv trace`.

Before (retired):

```bash
python3 tools/vlv-trace-html.py "$STATE/villv.db" "$STATE/trace.html" [--run "$RUN_ID"] [--utc | --tz-offset 8] [--gap-minutes 30]
```

After (POSIX):

```bash
"$VLV" --state "$STATE" tree --all
"$VLV" --state "$STATE" trace --run "$RUN_ID"
"$VLV" --state "$STATE" trace --run "$RUN_ID" --html "$STATE/trace.html"
```

After (Windows, `pwsh 7.3+`):

```powershell
& 'C:\path\to\skills\villv\bin\vlv.ps1' --state C:\path\to\state tree --all
& 'C:\path\to\skills\villv\bin\vlv.ps1' --state C:\path\to\state trace --run $RunId
& 'C:\path\to\skills\villv\bin\vlv.ps1' --state C:\path\to\state trace --run $RunId --html C:\path\to\state\trace.html
```

Key differences:
- **`--state <dir>` instead of a `.db` path**: For a standalone `.db` snapshot, copy it read-only into a temporary directory as `villv.db` and pass that directory to `--state`.
- **Explicit `--run <run_id>`**: Discover runs with `tree --all`; there is no implicit latest-run default.
- **Non-overwrite HTML output & receipt**: `--html <file>` writes only to a new file (`CONFLICT`, exit `5`, if the target already exists) and emits a JSON export receipt on stdout.
- **Interactive display controls**: Built-in HTML timezone (`Local` / `UTC` / custom offset) and display-only idle-gap folding replace `--utc`, `--tz-offset`, and `--gap-minutes`.
- **No Python or checkout required**: Run `trace` directly through the paired `vlv` launcher and binary.

### `NoteIndex` vs. Bodies & `latest_external_note_id`

- **`NoteIndex` rule**: Default `show` and `resume` return `NoteIndex` (`{note_id, run_id, node_id, author_node_id, scope, topic, supersedes_note_id, created_at, superseded: false}`) **without `content` — even when `omitted_notes == 0`**. Always read contract-required topics via `vlv note list --node <self> --topic "<tag>"` (raise `--limit` if `omitted_notes > 0`; pass `--include-superseded` for superseded history).
- **Exact definition (`latest_external_note_id` on `show X` / `resume X`, `parent_latest_external_note_id` on `next X`)**:
  Computed relative to node `X` (independent of caller, host, or `--as`) within the same `run_id`:
  1. Take `scope == "run"` notes plus `scope == "subtree"` notes mounted on `X` or `X`'s ancestors.
  2. Exclude any note targeted by a later `supersedes_note_id` (unfiltered by author or topic; the superseding note itself stays eligible).
  3. Exclude notes authored by `X` (`author_node_id == X`).
  4. Select the newest remaining `note_id` by insertion order (`rowid DESC`), or `null` if none — never sorted by timestamp or ID string, across all topics regardless of `--notes-limit`.
- **All 6 edge cases & capability boundaries**:
  1. *No external notes + `X` self-writes twice*: stays `null`.
  2. *Ancestor posts `run` note A, then `X` posts note B*: points to A, even if A falls outside `--notes-limit`.
  3. *Sibling posts `subtree` note, or descendant posts `breaker:*` on itself*: `X`'s hint does not change (parent reads `note list --node <child>` on callback).
  4. *External author supersedes A with C, or `root` legitimately supersedes across author/topic*: points to C as long as C is visible to X and `author_node_id != X` (existing same `run_id`, mount `node_id`, `scope`, and author rules apply).
  5. *`X` is `root` with external `run` notes A then B on different mounts; `root` supersedes B then A*: hint falls back from B to A, then `null` (`root`'s own superseding notes are excluded).
  6. *`root` answers an `ask`*: changes Ask state only; note hint is unchanged until a new note is written.
  - **Capability boundaries**: Session-local equality hint only — no persisted read cursor, no ACK, no wakeup, and no effect on `can_report_done`, `needs_attention`, or write admission. If an external note appears and is legitimately superseded by `X` between two queries, or if a non-latest note is superseded, the hint can revert or remain unchanged. Authoritative requirement changes use `amend --contract`; human decisions use `ask`/`answer`.

## 3. Actor Admission, Write Fences & Open-Ask Axioms

1. **Mandatory `--as <actor>` & same-run**: Every write except `init` needs `--as <actor>` and `actor.run_id == target.run_id`.
2. **`done | cancelled`**: Terminal actors always reject writes (`INVALID_STATUS`). Exception for terminal **mounts** only: an **active** `root` may call `note add <mount> --scope run --supersedes <old_id> --as <root>` on a `done | cancelled` mount for an existing `run`-scoped note.
3. **`pending` (non-`root`)**: Allows ONLY `resume <self> --attempt <expected> --as <self>` (`INVALID_STATUS` otherwise).
4. **`failed`**: Non-`root` `failed` actors reject writes; `failed` `root` allows ONLY `retry <root> --as <root>` and `cancel <root> --as <root>`.
5. **Unified write fence (actor vs. target)**: Outside `init`/`resume`, non-`root` writes require `actor.status == active` + `--attempt <n>` (missing -> `USAGE_ERROR`; mismatch -> `CONFLICT`). `root` may omit `--attempt` (validated if passed). `resume` (non-`root` only) enforces CAS `--attempt <expected>` (`USAGE_ERROR`/`CONFLICT`; match -> `attempt += 1`). Note that `fail --target-attempt <n>` fences the **target's** attempt against stale callbacks, whereas `--attempt <n>` on `cancel`, `retry`, and `amend` validates the **actor** only.
6. **Open-ask gates**:
   - **Non-`root`**: With `own_open_asks(actor) > 0`, allow ONLY `ask`, `note add <self>`, `report <self> --status failed`, `resource release`, `resource cooldown`, or `resource recover`; others fail `NOT_READY` (`details.open_ask_ids`).
   - **`root` self-unblock**: `root` is NOT blocked from `answer` on its own `open` ask (or `note add` / `cancel` / etc. per state rules).
   - **Parent gate (`spawn` & `resume`, ALL parents incl. `root`)**: `spawn` requires `parent.status == active && own_open_asks(parent) == 0`; `resume` requires `parent.status == active && own_open_asks(parent) == 0 && own_blockers_empty(node)`.

## 4. Budgets & Scheduling Predicates

| Budget Key | Enforcement (`BUDGET_EXCEEDED`, exit `3`) |
| :--- | :--- |
| `max_depth` | `child.depth <= min(a.depth + a.budget.max_depth)` across ancestors `a`, AND `<= runs.max_depth` if set. |
| `max_children` | Each parent's count of non-`cancelled` direct children must be below the smallest limit set on that parent or an ancestor before a new child may be registered. |
| `max_retries` | Before `retry` increments, `retry_count < min(a.budget.max_retries)` across ancestors incl. target. |

- **`own_blockers_empty(x)`**: `own_open_asks(x) == 0` AND all `--after` deps of `x` are `done`.
- **`just_unblocked(x)`**: `x.status == active && own_blockers_empty(x)` and `EXISTS` an `answered` ask with `(node_id = x.node_id, attempt = x.attempt)` (resets to `false` when `resume x` increments `x.attempt += 1`).
- **`needs_attention(x)`** (bottom-up over direct children `ch` of `x`): `true` iff **`own_blockers_empty(x)`**, `x` has `>= 1` direct child, AND: (1) `∃ ch` in `ready_to_start` (`pending && own_blockers_empty(ch)`), (2) `∃ ch` in `failed` or `broken_dep` (`pending && has_cancelled_dep(ch)`), (3) `∃ ch`: `ch.status == active && (just_unblocked(ch) || needs_attention(ch))`, or (4) `∀ ch`: `ch.status IN ('done', 'cancelled')`. Gated by `own_blockers_empty(x)`; unlike `just_unblocked`, not cleared merely by `resume` advancing `attempt`.
- **`can_report_done`**: `true` iff `P.status == active`, `0` subtree open asks, and zero `pending | active | failed` descendants.
- **Historical reports**: `last_report_attempt < attempt` means `last_report` is from a prior attempt.

## 5. JSON Envelopes, Warnings, Error Codes & Exit Codes

Commands emit one `vlv/v0.1.0-beta.1` JSON object on stdout (compact piped/non-TTY; pretty TTY). Plain text occurs only on `--help`/`-h`/`help`/`--version`/`-V`, bare `vlv` on TTY (help, exit `2`), and launcher resolution failure (stderr, exit `1`).

```json
{
  "vlv_schema": "vlv/v0.1.0-beta.1",
  "ok": true,
  "command": "next",
  "data": {
    "parent_id": "n3",
    "parent_status": "active",
    "parent_attempt": 1,
    "parent_contract_version": 2,
    "parent_latest_external_note_id": "note1",
    "parent_open_asks": 0,
    "run_active_nodes": 0,
    "can_report_done": true,
    "ready_to_start": [],
    "active": [],
    "needs_action": [],
    "waiting_deps": []
  },
  "warnings": []
}
```

```json
{
  "vlv_schema": "vlv/v0.1.0-beta.1",
  "ok": false,
  "command": "show",
  "error": {
    "code": "NOT_FOUND",
    "message": "node `n99` not found",
    "exit_code": 4,
    "details": {"entity": "node", "node_id": "n99"}
  }
}
```

- **Warnings**: `NOTIFY_HOOK_FAILED` (`ask`), `ROOT_RUN_NOTE_ON_CHILD` (`note add`), `NOTES_TRUNCATED` (`resume`/`show`/`note list`), `IDEMPOTENT_REUSE_NON_PENDING` (`spawn`), `RECLAIMED_ACTIVE_NODE` (`resume`), `NO_ACTIVE_RUNS` (`tree`), `PARENT_OPEN_ASKS_BLOCKING` (`next`), `DEPENDENCY_NOT_FOUND` (`amend --drop-after`).

| Error `code` | Exit | Meaning & Agent Reaction |
| :--- | :---: | :--- |
| `USAGE_ERROR` | `2` | Missing/invalid flags or `--contract`/`--file` JSON (`-` stdin). Fix syntax/input, **except** if non-`root` lost `--attempt`: end turn for parent recovery (never copy from `show`/`next`). |
| `NOT_READY` | `3` | `open_ask_ids`, unmet `--after`, or unready parent. End turn for asks (`root` inspects `tree` and records `vlv answer`) or `broken_dep` (`amend --drop-after`/`cancel`). |
| `INVALID_STATUS` | `3` | Forbidden in current state (`done`/`cancelled`, or `pending` outside `resume`). Inspect `show`/`tree`. |
| `ACTIVE_DESCENDANTS` | `3` | `report`/`fail` blocked by `pending \| active` (or `failed` on `report done`) descendants in `details.active_descendants`. Wait, `cancel`, or `fail --cascade`. |
| `ACTIVE_RUN_EXISTS` | `3` | `init` without `--new-run` while a candidate run exists. Inspect via `tree`/`show` or pass `--new-run`. |
| `BUDGET_EXCEEDED` | `3` | `max_depth`, `max_children`, `max_retries`, or `runs.max_depth` hit. Stop expanding, `cancel`, or escalate. |
| `GUARDRAIL_VIOLATION` | `3` | Actor/same-run admission failed, unauthorized `amend`/`note`/`resource set`, non-`root` `resource recover` on unexpired cooldown, or unauthorized `--supersedes` (wrong author, cross-run, or mismatched `scope`/mount `node_id` — NOT `CONFLICT`). |
| `RESOURCE_EXHAUSTED` | `3` | `resource select` (with or without `--acquire`) found no eligible available resource, or an `--also` slot was unavailable. Inspect `details.skipped[]`, `details.on_exhausted`, and `details.next_cooldown_expiry` (wait or escalate; never degrade protected roles). |
| `CAPACITY_EXHAUSTED` | `3` | `resource acquire` hit `active_leases >= effective_capacity` (or probing cap `1`). Inspect `details.resource_id`, `details.effective_capacity`, and `details.holders[]`. |
| `RESOURCE_COOLDOWN` | `3` | `resource acquire` targeted a resource currently in unexpired `cooldown`. Inspect `details.resource_id`, `details.cooldown_until`, and `details.remaining_ms`. |
| `DEPENDENCY_CYCLE` | `3` | Cycle in `--after`/`--add-after`/`retry` (`details.cycle_nodes`). Fix flags or repair edge via `amend`. |
| `AMBIGUOUS_ACTIVE_RUN` | `3` | `next` (no `<P>`) or `note list` (no `--run`/`--node`) with `>= 2` candidate runs. Pass `root_node_id` from `details.candidate_roots` (or `--run`/`--node`). |
| `UNSUPPORTED_SCHEMA_VERSION` | `3` | Incompatible DB schema — distinct from launcher failure (stderr, exit `1` on invalid `VLV_BIN` or exhausted lookup; `PATH` skips mismatches). Continue runs per [Continuing Existing Runs](#continuing-existing-runs) and the [Version Compatibility Matrix](#version-compatibility-matrix). |
| `DATABASE_ERROR` | `3` | SQLite storage failure. Check path/disk health and `details`. |
| `IO_ERROR` | `3` | Filesystem error outside JSON parsing (`--state <dir>`, cwd, or `trace --html <file>` output path/write failure; a newly created HTML file may be incomplete if write/flush fails partway). Fix path/permissions. |
| `NOT_FOUND` | `4` | Missing DB (`details.path`) or missing entity (`run_id`, `node_id`, `ask_id`, `note_id`, `resource_id`, `role_name`, or cooldown `target`). Verify via `tree`/`show`/`note list`/`resource status`. |
| `CONFLICT` | `5` | `details.expected_attempt` -> lease changed, **stop turn**; `details.expected_target_attempt` -> stale `fail`, **discard callback**; `details.expected_contract_version` -> `amend`/`report done` version mismatch, inspect `show`, align work, re-submit; `details.sqlite_error` -> DB busy/locked, **brief backoff with bounded command retries** (separate from `vlv retry` / `max_retries`). Also existing `trace --html <file>` target (file, directory, symlink, or DB — never overwrites), non-`open` ask, already-superseded note, `--key` collision, duplicate resource lease by same holder, and `resource set` removing a resource with active leases (`details.actively_leased_resources`). |

### Exit Codes

`0`: Success · `1`: Launcher failure · `2`: Usage error (`USAGE_ERROR` / bare TTY `vlv`) · `3`: Rule/storage rejection (`exit=3` codes above) · `4`: `NOT_FOUND` · `5`: `CONFLICT`
