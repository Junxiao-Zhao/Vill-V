---
name: villv
description: Hierarchical multi-agent orchestration meta-skill using the vlv CLI for durable resumable node trees, dependency DAGs, exploration/review loops, shared notes, resource slots, and direct human-in-the-loop escalation.
---

# Vill-V — Hierarchical Multi-Agent Orchestration Kernel

`villv` separates durable orchestration state (`vlv` CLI) from execution units (harness threads and workers). All state transitions, budgets, dependencies, notes, resource slots, and human decisions live in `vlv`; agents make judgments and drive the active harness.

## 1. CLI Version & Launcher Convention

- **Required `vlv` CLI version**: `>=0.1.0, <0.2.0` (`0.1.0-*` pre-releases are rejected).
- **Mandatory invocation**: Invoke EVERY `vlv ...` command in this skill and in `patterns/*.md` through the loaded skill directory's platform launcher, passing `--state <dir>` explicitly (`VLV_STATE` is fallback only):
  - **POSIX**: `<SKILL_DIR>/bin/vlv --state <dir> <command> ...`
  - **Windows**: `<SKILL_DIR>/bin/vlv.ps1 --state <dir> <command> ...`
- Using the skill launcher ensures commands work from any working directory even when `vlv` is not on `PATH`. Throughout this document and `patterns/*.md`, `vlv ...` is shorthand for the platform launcher invocation above.
- **Runtime environment variables**:
  - `VLV_STATE`: Fallback state directory when `--state` is omitted (briefs MUST still pass `--state <dir>` explicitly).
  - `VLV_ACTOR`: Optional fallback for `--as <self_node_id>` on write commands.
  - `VLV_BIN`: Explicit override path to the `vlv` executable (must satisfy `>=0.1.0, <0.2.0`).

## 2. Entry Routing & Context Recovery

Select your entry command strictly by what you received:

1. **Node ID is present (in your brief or context)**:
   - MUST run `vlv --state <dir> resume <node> [--handle <h>] [--model <m>]` first.
   - **NEVER call `init`.**
2. **Compaction / amnesia recovery**:
   - Compaction summaries MUST always retain BOTH `<state_dir>` and `<node_id>` (plus optional `cursor` and active `ask` IDs if known):
     ```text
     [villv recovery] state_dir=<dir> node_id=<node>
     ```
   - Resume immediately with `vlv --state <state_dir> resume <node_id>`.
   - If `<node_id>` was lost during compaction, run `vlv --state <state_dir> locate [--workspace <cwd>] [--handle <h>] [--limit 5]` in the original state directory. `locate` filters out terminal nodes by default and ranks active nodes by deepest workspace prefix + most recent event, returning top-N candidates with one-line `goal` summaries; then `resume` your node.
   - **NEVER call `init`.**
3. **Fresh root launch (user starts directly with no node ID)**:
   - Run `vlv --state <dir> init --goal "<goal>" [--roles <roles.json>] [--notify <cmd>]`.
   - If an active run already exists for the workspace, `init` exits `3` and lists existing runs: switch to `resume` on the appropriate node; only pass `--new-run` if the user explicitly confirms a separate run.
   - `init` creates the root node with `handle: null`; if the root `thread` relies on direct proactive callbacks before suspending its turn, record its harness handle via `vlv --state <dir> bind <root_node> --handle <h>` (or `resume <root_node> --handle <h>`).

## 3. Node Kinds & Brief-as-Pointer

| Kind | Lifecycle | Can Spawn | Human Chat | Role |
| :--- | :--- | :--- | :--- | :--- |
| `thread` | Persistent, reusable | `thread` and `worker` | Direct | Holds context/decisions, orchestrates |
| `worker` | Ephemeral, one-shot | No (relay only by default) | None | Brief in -> report out |

- **Logical reconstruction**: Because state lives in `vlv`, a `thread` can always be reconstructed when its execution unit ends or disappears by having a new execution unit run `vlv --state <dir> resume <node>`. Warm thread reuse provides speed and direct human chat, not correctness.
- **Relay dispatch (default for `worker`)**: By default, a `worker` cannot spawn harness execution units directly. If a `worker` needs to decompose work, it calls `vlv spawn` to register `pending` children and yields execution without calling `vlv report` (leaving itself `running`). The nearest ancestor `thread` (or nearest capable ancestor execution unit when threads degrade; see `adapters.md`) picks up those `pending` children from `vlv wait` / `vlv next` and dispatches them; once the children settle, that capable ancestor dispatches a fresh execution unit with the planning worker's **same logical node ID** calling `vlv --state <dir> resume <node>` to synthesize child results and submit `vlv report`.
- **Brief-as-pointer**: Keep harness prompts minimal; all context lives in `vlv`. Pass only:
```text
Load skill `villv`.
State dir: <dir>
Logical node ID: <node> (pass `--as <node>` or set `VLV_ACTOR=<node>` on writes)
Role hint: <role_hint_or_none> | Pattern: <pattern_or_none>
First command: <SKILL_DIR>/bin/vlv --state <dir> resume <node> [--handle <h>] [--model <m>]
```

## 4. Contract & Fixed Budget Keys

Parents define a child's contract on `spawn` via `--contract <file.json>` (9 fields):

| Field | Purpose |
| :--- | :--- |
| `goal` | Target outcome to achieve |
| `scope` | Plain string or `{"description": "...", "paths": [...]}` (directory/file path prefixes compared by path components, not `/**` globs; `paths` triggers read-only `warnings` on prefix overlap with active siblings at `spawn`/`amend`) |
| `acceptance` | Concrete verification criteria for completion |
| `budget` | Resource and count limits (see enforced keys below) |
| `report` | Output requirements (defaults to Section 7) |
| `pattern` | Optional template name under `patterns/` (e.g., `review-loop`) |
| `role` | Optional key into `run.roles` (opaque routing map set at `init`; `spawn` attaches resolved hint without binding to a harness) |
| `differ_from` | Optional node ID list; if `resume --model <m>` matches any listed node's model, `vlv` emits a read-only `warnings` entry |
| `inputs` | References to artifacts, documents, or knowledge notes |

Only **3 tool-enforced `budget` keys** have fixed names; all other budgets (time, compute, tokens) are free text observed by the model:

| Budget Key | Tool Enforcement |
| :--- | :--- |
| `max_depth` | `spawn` exits `3` if child depth exceeds limit |
| `max_children` | `spawn` exits `3` if direct children exceed limit |
| `max_rounds.<loop>` | `spawn --round <loop>` exits `3` when non-`cancelled` nodes in `<loop>` reach limit (`cancelled` and `retry` do not consume extra rounds) |

**Immutability**: A node MUST NOT modify its own contract. Escalate needed changes to the parent (`vlv amend <node> --contract <file> --by parent`) or human (`--by human`); every edit is logged.

Example `--contract <file.json>` and `--roles <roles.json>` payloads:
```json
{
  "goal": "Implement module A and verify invariants",
  "scope": { "description": "Only touch module A files", "paths": ["src/mod_a"] },
  "acceptance": "All unit checks pass with zero warnings",
  "budget": { "max_depth": 3, "max_children": 6, "max_rounds.review": 3, "notes": "Keep changes minimal" },
  "report": "Default 6-field report",
  "pattern": "review-loop",
  "role": "implementer",
  "inputs": ["note:n1", "artifact:spec_v1"]
}
```
*(Optional `differ_from` must reference real existing node IDs — e.g., producer node IDs in `patterns/review-loop.md` — so it is omitted on first spawn.)*
```json
{
  "implementer": "provider=primary; effort=medium",
  "reviewer": "provider=secondary; effort=high"
}
```

## 5. Lifecycle, State Machine & Interruption Recovery

```text
pending ──(child resume claims)──▶ running ──▶ done | cancelled     [Terminal]
   ▲                                  │  ▲
   │ (parent vlv retry resets)        ▼  │ (ask answered -> same-id resume)
   └────────────────────────────── failed  blocked                  [Recoverable]
```

- Derived views ("waiting on children", "waiting on human") are computed dynamically from dependencies and the inbox, not stored as separate states.
- **Unbroken `--after` chains**:
  - `blocked` (e.g., worker submitted `vlv ask` and exited `blocked`): once answered, the parent dispatches a new execution unit with the **same logical node ID** calling `vlv resume <node>`, transitioning `blocked -> running`.
  - `failed`: parent calls `vlv retry <node> [--reason "..."]` to reset `failed -> pending` while preserving prior events/reports and keeping downstream `--after <node>` links intact.
- **Node execution loop**:
  1. `vlv resume <node>` claims `pending`/`blocked` -> `running`, records `--handle` and `--model`, and returns a **bounded summary**:
     - Contract, last completed action, and `next_actions`
     - Direct children status table + deep subtree aggregate counts (`done`, `running`, `failed`, `blocked`)
     - Last `5` events
     - Up to `10` active non-superseded matching-scope notes (+ `omitted_notes` count for on-demand `vlv note list`)
     - Open asks and relevant decisions
  2. Decide: execute directly, decompose (`spawn`), ask human (`ask`), or report (`report`).
  3. Dispatch ready children (`vlv next`) via the active harness (`adapters.md`), optionally recording known handles via `vlv bind <node> --handle <h>`.
  4. Collect progress via `vlv wait` / `vlv next` / wakeups.
  5. Synthesize results, submit `vlv report`, and exit (`worker`) or suspend awaiting wake (`thread`).
- **Spawn-to-claim interruption window**: A child is registered in `pending` before its harness unit is launched and claimed on its first `resume`. On parent recovery, inspect `vlv next` to see `pending` / `pending_confirmation` ("待确认") children (NEVER call `vlv resume` on a child to inspect it, since `resume` immediately claims `pending -> running`):
  - Already claimed (`running` or later) -> follow its current recorded state; NEVER re-spawn.
  - `pending` / `pending_confirmation` ("待确认", surfaced by `vlv next`) -> verify via harness (using `bind` handle or harness listing) whether a live execution unit already exists. When downstream `--after` dependents already reference that node ID, you MUST **preserve its logical node ID**: if verified absent, re-dispatch using the **same logical node ID** calling `vlv resume <node>`; if the harness cannot verify live execution units, the parent decides whether the task is idempotent/safe to re-dispatch under the **same logical node ID** (`vlv resume <node>`) or escalates via `vlv ask` if re-dispatching could cause unsafe duplicate side effects. Only use `vlv cancel` + re-`spawn` (with a new `--key`) when no downstream `--after` depends on that node ID (or when cancelling the dependent chain as well).

## 6. Dependencies & Gathering

Separate execution ordering from result aggregation:

- **Dependencies (`--after <id...>`)**: Express sequential steps and DAGs (`{A, B} -> D`). A node enters `vlv next` only when every node in its `--after` list is `done` and no blocking `ask` gates it. Run `vlv next [<node>] --explain` to inspect blocking reasons and dependency chains for unready nodes.
- **Container gather (`--gather`)**:
  - `all` (decomposition): Container may finish only when all **non-`cancelled`** children are `done` (preventing deadlock when an obsolete or redundant child is pruned via `vlv cancel`).
  - `pick:k` (exploration): Container may finish when `k` children are selected via `vlv pick <container> <child>` OR when all children have terminated.
  - **Zero-pick rule**: If a `pick:k` container ends with **0** selected children, it MUST report `status: failed` with a negative-result report documenting what was attempted and why it failed; downstream `--after` nodes remain locked.

## 7. Default Report Format

Submit via `vlv report <node> --file <report.json|->` (pass `-` to read JSON from stdin) or, for simple reports, `vlv report <node> --status <done|failed|blocked> --summary "<text>"`:
```json
{
  "status": "done | failed | blocked",
  "summary": "Concise synthesis of actions, verification, and outcome",
  "outputs": ["path/or/artifact-ref"],
  "score": null,
  "escalations": ["Out-of-contract requests needing parent or human action"],
  "followups": ["Out-of-scope observations for future work"]
}
```

## 8. Scope Rules & Lightweight Guardrails

- **Visibility**: Each node interacts only with its parent and direct children (except direct human escalation in Section 10). Only `thread` nodes may spawn `thread` nodes.
- **No self-amendment**: Escalate scope expansions or sibling changes to the parent rather than mutating your own contract.
- **Tree-safe write guard (`--as <self_node_id>` / `VLV_ACTOR`)**:
  - `report <node>` -> requires `actor == node`.
  - `spawn <parent>` -> requires `actor == parent` (or direct ancestor `thread` performing relay dispatch).
  - `cancel <node>` / `retry <node>` -> requires `actor == node` or `actor` is an ancestor of `node`.
  - `amend <node> --by parent` -> requires `actor == parent(node)` (`--by human` may be recorded at the node or descendant and adds `parent(node)` to `wake`).
- **Read-only `warnings`**: Inspect stdout `warnings` for active sibling path-prefix overlaps or `differ_from` same-model collisions and resolve or escalate before dispatching conflicting work.

## 9. Wake-up Strategy

Choose how a parent observes subtree changes per `adapters.md`:

| Situation | Mechanism |
| :--- | :--- |
| Parent orchestrating + harness supports async shell notify | Run `vlv wait <node> --since <cursor> --timeout <s>` in background; resume when notified. |
| Parent orchestrating + no async shell notify | Run `vlv wait <node> --since <cursor> --timeout <s>` in foreground loop (`timed_out: true` exits `0`). |
| Parent turn already ended (long work / awaiting human) | Triggering node inspects `wake` list from `report`/`ask`/`answer`/`amend`/`cancel`/`retry` and wakes targets via `adapters.md`. |

- **`wake` list action**: `action: none` means the target already has an active waiter (`wait` will return on its own); `action: wake` includes the target's handle so the triggering agent wakes it directly. Any `thread` node relying on direct proactive callbacks (including the root node after `vlv init`) MUST record its harness handle before ending or suspending its turn via `vlv bind <node> --handle <h>` or `vlv resume <node> --handle <h>`. If `wake` outputs `action: wake` with `handle: null` (no usable handle recorded), fall back to `vlv wait` or the harness's periodic timer monitoring path (`adapters.md`).
- **Cursor pagination & deduplication**:
  ```text
  cursor = 0
  loop:
    res = vlv --state <dir> wait <node> --since <cursor> --timeout <s>
    page = res.data
    cursor = page.next_cursor
    handle page.events (up to 50/page) and page.inbox
    if page.has_more: continue immediately with cursor = page.next_cursor
    if no running/ready children remain and only open asks block progress: stop waiting and end turn
    if page.timed_out: continue wait loop (exit code 0 is normal)
  ```
  With `--since > 0`, `vlv wait` wakes only on new subtree events (including newly created `ask_created` events) or node termination—it will not hot-spin on previously seen `open` asks while sibling branches are still running (and still includes the full `inbox` snapshot whenever it returns). Waiters register per `(node_id, waiter_id)` with `expires_at = now + timeout + grace` and `SIGINT`/`SIGTERM` cleanup; duplicate wake pointers are harmless because `resume <node>` is idempotent.

## 10. Human-in-the-Loop Protocol

Questions go straight to the human, answers persist by ID, and affected contract owners are woken directly:

1. **Ask**: Any node (`thread` or `worker`) runs `vlv ask` (free-text question, optional suggestions, context refs -> `<ask_id>`). Blocking approval gates are simply blocking asks; nodes waiting on an open ask stay out of `vlv next`. `ask` wakes only the node's nearest ancestor `thread` (strict single-hop parent visibility—never bypassing parents to poke `root`).
2. **Notify & single inbox presenter**: `vlv init --notify <cmd>` triggers an external reminder hook in parallel on new asks. In the main conversation, **`root` is the single designated presenter** of the open inbox (observing subtree `ask_created` via `vlv wait` / `vlv inbox`); non-root intermediate threads do not duplicate-present asks to the human.
3. **Atomic answer by ID (prefer replying in `root`)**: Prefer having the human reply in **`root`** so `root` wakes natively, records `vlv answer <ask_id>` (atomically closes the ask, records verbatim text/choice/artifact refs, and writes a decision record), and dispatches/resumes all unblocked branches. Whether answered in `root`, in a sub-thread, or via CLI, ALWAYS persist via `vlv answer <ask_id>`.
4. **Agent-driven wakeup (`blocked` worker recovery)**:
   - A `thread` receiving an answer continues in place.
   - A `worker` MUST preserve `--after` continuity by following this exact sequence:
     1. Worker runs `vlv ask ...` -> receives `<ask_id>`.
     2. Worker runs `vlv report <node_id> --status blocked --summary "Waiting on <ask_id>"` (or `--file <report.json|->`) and exits cleanly.
     3. When answered via `vlv answer <ask_id> ...`, `answer` lists `<node_id>` (or its parent `thread`) in `wake`.
     4. The nearest `thread` dispatches a new execution unit with the **same logical `<node_id>`** whose first command is `vlv --state <dir> resume <node_id>`, transitioning `blocked -> running` without breaking downstream `--after` links.
5. **Decision scope routing**: Decisions declare scope (`self`, `parent_contract`, or `global`). When scope exceeds the current node, `answer` / `decide` outputs the affected contract owner and handle in `wake`; the current agent wakes/notifies that owner directly, skipping intermediate layers (intermediates see the decision in subtree summaries).
6. **Human unprompted interjection**: When a human gives a direct instruction to a node, first log `vlv decide`. If it goes beyond the node's contract, treat the human instruction as authorization: record `vlv amend --by human` (checking sibling overlap `warnings`) and notify the contract owner. Only pause and `ask` the contract owner if the instruction conflicts with an active sibling's scope.
7. **Non-deadlocking & zero-cost overnight suspension**: Unblocked sibling branches continue normally (`vlv wait` with `--since > 0` sleeps cleanly for sibling events and wakes immediately on new `ask_created` events). Once no `running` or dispatchable sibling nodes remain and all remaining work is blocked on unanswered `open` asks, `root` presents the consolidated open inbox, invites the human to reply directly in `root` to resume, and **ends its turn cleanly** without looping `vlv wait`.

## 11. CLI Quick Reference, Notes, Resource Slots & Exit Codes

| Command | Purpose |
| :--- | :--- |
| `init --goal ... [--roles <f>] [--notify <cmd>] [--new-run]` | Create run & root node (guard against existing active runs) |
| `spawn <parent> --kind thread\|worker [--role <r>] [--after <id...>] [--gather all\|pick:k] [--round <loop>] --contract <f\|-> [--key <k>]` | Register child node (idempotent with `--key`), emit brief & role hint (`-` reads stdin) |
| `resume <node> [--handle <h>] [--model <m>]` | Claim `pending`/`blocked` -> `running` and print bounded summary |
| `locate [--workspace <dir>] [--handle <h>] [--limit 5]` | Recover active node ID after compaction |
| `bind <node> --handle <h>` | Record known harness handle on a node |
| `next [<node>] [--explain]` | List ready / pending-confirmation nodes; `--explain` shows block chains |
| `event <node> <type> [--data <json>]` | Append custom event |
| `report <node> (--file <f\|-> \| --status <s> --summary <t>)` | Submit report (JSON file/stdin or inline shortcut) and move to `done`, `failed`, or `blocked` |
| `retry <node> [--reason <text>]` | Reset `failed` -> `pending` preserving history and `--after` |
| `pick <container> <child>` | Mark a child as selected in a `pick:k` container |
| `cancel <node> [--reason <text>]` | Prune node & subtree (`cancelled` does not consume `max_rounds`) |
| `amend <node> --contract <f\|-> --by parent\|human` | Update contract with audit log and overlap warnings |
| `ask <node> --question <q>` / `answer <id> --text <t>` / `decide <node> --summary <s>` | Create/resolve asks and record scoped human decisions (`--scope self\|parent_contract\|global`) |
| `note add <node> --content <t> [--scope <s>] [--supersedes <id>]` / `note list` | Append or query shared knowledge board entries |
| `lease <node> <resource> [--capacity <n>] [--ttl <s>]` / `release <node> <resource>` | Acquire or release named capacity slots |
| `wait <node> --since <cursor> --timeout <s>` | Long-poll subtree changes with bounded cursor pagination |
| `tree` / `inbox` / `export` | Inspect subtree, open asks, or export Markdown/JSON state |

- **Global flags**: `--state <dir>`, `--as <self_node_id>`, `--human`.
- **Output contract**: In default JSON mode, stdout is a single JSON object containing `vlv_schema`, `ok`, and `command`; callers MUST check `ok` first — when `ok: true`, read command output from `data` (plus optional `warnings`, `next_actions`); when `ok: false`, read failure details from `error` (plus optional `next_actions`). Pass `--human` ONLY for human-readable text output (not JSON parsing). Diagnostics go to stderr.
- **Exit codes**: `0` success (including `wait` timeout), `2` usage error, `3` rule rejection (budget, unmet dependency, actor guard, `init` blocked), `4` not found, `5` conflict (e.g., `--key` contract mismatch).
- **Knowledge board (`note`)**: Append-only; pass `--supersedes <id>` to replace stale entries. Contradictory findings coexist; consuming nodes record their synthesis.
- **Resource slots (`lease`/`release`)**: Acquire only for phases needing scarce capacity; auto-released on terminal states, `failed`, or `blocked`. Lease timeout marks the slot "待核实" (pending verification) so the parent verifies prior work stopped before reclaiming.
- **References**: See [adapters.md](adapters.md) for harness mappings/degradation and `patterns/` (`fan-out.md`, `pipeline.md`, `review-loop.md`, `best-of-n.md`, `explore.md`) for reusable topologies; author domain-specific workflows as separate skills composing them.
