# Vill-V Harness Adapters & Degradation Rules

`villv` keeps `SKILL.md` and `patterns/*.md` independent of specific agent runtimes. Use this reference when opening nodes, waking parents, running `vlv wait`, or falling back to timers.

All `vlv` commands below assume the platform launcher from `SKILL.md` (`<SKILL_DIR>/bin/vlv` on POSIX, `<SKILL_DIR>/bin/vlv.ps1` on Windows) with explicit `--state <dir>`.

## 1. Capability Overview Matrix

| Capability | T3 Code | Claude Code | Codex CLI | Antigravity |
| :--- | :--- | :--- | :--- | :--- |
| **Open Thread** | `t3_thread_launch` | Degrade (`Agent` + `resume`) | Degrade (`spawn_agent` / `vlv resume`) | Degrade (unless T3-hosted) |
| **Wake Thread** | `t3_thread_send` | `SendMessage` (`to`) | `send_input` | `send_message` |
| **Open Worker** | `delegate_task` (`async`) | `Agent` (fresh) | `spawn_agent` + `wait_agent` | `invoke_subagent` |
| **Subagent Reuse** | Fresh `delegate_task` for checks | `SendMessage` (`to` = weak thread) | `send_input` (= weak thread) | `send_message` (= weak thread) |
| **Bg Shell + Notify** | Runtime-dependent | `Bash` (`run_in_background: true`) | Foreground unless confirmed | `run_command` (`NotificationTimeoutSeconds`) |
| **Timer Fallback** | `schedule_task` | `CronCreate` / `CronDelete` (or `vlv wait`) | None (use `vlv wait`) | `schedule` |

## 2. Detailed Harness Mappings

### T3 Code

| Capability | Tool & Required Parameters | Operational Notes |
| :--- | :--- | :--- |
| **Open Thread** | `t3_thread_launch` | Top-level threads only (Coordinator/root unless pattern specifies). Pass `delegatedFrom`, stable `clientRequestId`, and workspace config when isolation is needed. Top-level threads do NOT auto-wake their launcher. |
| **Wake Thread** | `t3_thread_send` | Target `threadId` with `mode: "auto"`. Mandatory before ending turn whenever a child `thread` emits `wake` (`action: wake`) for `ask`, `report`, or circuit breakers. |
| **Open Worker** | `delegate_task` | Call `orchestrator_capabilities` once per thread before first `delegate_task`. Always set `mode: "async"`; choose `isolation: "shared"` or `"worktree"`. |
| **Subagent Reuse** | *Fresh `delegate_task` for checks* | Re-reviews, re-checks, and new review rounds MUST launch a fresh `delegate_task`; never reuse an older check child via `t3_thread_send`. |
| **Verify / Inspect** | `t3_thread_read` | Inspect thread messages (`view: "messages"`, `limit: 5`) to verify whether a `pending` thread unit exists. Follow running delegate notifications; do not poll `task_status`. |
| **Bg Shell + Notify** | Runtime-dependent | When backed by Antigravity, `run_command` supports `WaitMsBeforeAsync` + `NotificationTimeoutSeconds`. On other T3 providers, verify async shell notification support or use foreground `vlv wait`. |
| **Timer Fallback** | `schedule_task` | Coarse periodic fallback only (`bindToCurrentThread: true`). Pause or delete via `delete_scheduled_task` once all tracked nodes settle. |

### Claude Code

| Capability | Tool & Required Parameters | Operational Notes |
| :--- | :--- | :--- |
| **Open Thread** | *Degrade (not native)* | No independent human-chatable top-level thread; run `worker` via `Agent` + `vlv resume <id>`, or use Subagent Reuse below. |
| **Wake Thread / Reuse** | `SendMessage` (`to` parameter) | Target the existing subagent via `SendMessage` (`to`) to resume/message an existing subagent (**weakened thread**: warm context, no direct human-to-subagent chat). |
| **Open Worker** | `Agent` | Fresh-context worker; supports `run_in_background: true` or foreground execution. |
| **Bg Shell + Notify** | `Bash` (`run_in_background: true`) | Runs `vlv wait` in the background and notifies the parent turn when the command finishes. |
| **Timer Fallback** | `CronCreate` / `CronDelete` (session-scoped) | Use session-scoped `CronCreate` / `CronDelete` when available; when unavailable (or as primary mechanism), fall back to `Bash` (`run_in_background: true`) with `vlv wait` or a foreground `vlv wait` loop. |

### Codex CLI

| Capability | Tool & Required Parameters | Operational Notes |
| :--- | :--- | :--- |
| **Open Thread** | *Degrade (not native)* | No independent human-chatable top-level thread; degrade to `spawn_agent` + `send_input` or `worker` + `vlv resume <id>`. |
| **Wake Thread / Reuse** | `send_input` | Delivers a wake pointer to an existing `agent_id` (**weakened thread**: warm context, no direct human-to-subagent chat). |
| **Open Worker** | `spawn_agent` / `wait_agent` | Launch fresh-context workers via `spawn_agent` and await completion via `wait_agent` or `vlv wait`. |
| **Bg Shell + Notify** | Shell execution tool | Treat as foreground blocking unless async completion notification is verified in the active Codex CLI build (Section 4). |
| **Timer Fallback** | *None native* | Use foreground blocking `vlv wait` loop. |

### Antigravity

| Capability | Tool & Required Parameters | Operational Notes |
| :--- | :--- | :--- |
| **Open Thread** | *Degrade (unless in T3 Code)* | Standalone Antigravity lacks separate user-chat top-level threads; use `t3_thread_launch` when hosted in T3 Code, else `invoke_subagent` + `send_message` or `vlv resume`. |
| **Wake Thread / Reuse** | `send_message` | Target subagent `conversationId` (**weakened thread**: warm context, no direct human chat inside subagent). |
| **Open Worker** | `invoke_subagent` | Runs asynchronously in background and sends a message back to the parent on completion or block. |
| **Bg Shell + Notify** | `run_command` | Set `WaitMsBeforeAsync` (e.g., `500`) and `NotificationTimeoutSeconds` so `vlv wait` runs asynchronously and wakes the parent on completion or timeout. |
| **Timer Fallback** | `schedule` | One-shot (`DurationSeconds`) or recurring (`CronExpression`); cancel via `manage_task`. |

## 3. Degradation Rules (§5.7 & §5.8)

Apply the matching degradation whenever a harness lacks a capability; `vlv` semantics remain unchanged:

1. **No Open Thread -> Logical Reconstruction (`worker` + `vlv resume <id>`)**:
   - Execute logical `thread` nodes as one-shot workers or weakened/reused subagents that call `vlv --state <dir> resume <id>`.
   - Direct in-thread human chat is unavailable; route `vlv ask` through `init --notify <cmd>` or the root node's inbox report.
2. **Workers Cannot Nest (Default) -> Relay Dispatch**:
   - By default, `worker` nodes MUST NOT invoke harness child-spawning tools.
   - A planning `worker` calls `vlv spawn` (leaving children `pending`) and yields execution without calling `vlv report` (leaving itself `running`); relay dispatch is performed by the **nearest ancestor execution unit that actually has child-spawning capability** (typically the nearest ancestor `thread`, or e.g. `root` in `root -> L(thread) -> W(worker) -> C` when `L` degraded to a one-shot `worker` under Rule #1 and workers cannot nest). That capable ancestor retrieves the `pending` children with `vlv wait` / `vlv next`, dispatches them while preserving the original logical parent-child relationship and node IDs in `vlv`, and once they settle, dispatches a fresh execution unit with the planning worker's same logical node ID calling `vlv --state <dir> resume <id>` to synthesize results and submit `vlv report`.
   - Worker-to-worker nesting may be enabled ONLY when a pattern explicitly specifies it AND the active harness supports nested subagents.
3. **No Background Shell + Completion Notify -> Foreground Blocking `vlv wait`**:
   - Run `vlv --state <dir> wait <node> --since <cursor> --timeout <s>` synchronously in a loop.
   - When `timed_out: true` (exit `0`), update `--since` to `next_cursor` and repeat until a subtree event arrives or the subtree completes.
4. **No Thread Wake -> `vlv wait` + Optional Timer Fallback**:
   - Parents rely on `vlv wait` (background preferred, foreground fallback). Use a timer tool (`schedule_task` / `schedule`) only as a coarse safety net when wakeups could be missed.

### Concrete Degradation Flows

- **Relay Dispatch Flow (flat workers)**:
  1. Planning `worker` (`W1`) calls `vlv --state <dir> spawn W1 --kind worker --contract c1.json --as W1` for each sub-task (`C1`, `C2`) and yields execution **without** calling `vlv report` (leaving `W1` in `running` state).
  2. The **nearest ancestor execution unit that actually has child-spawning capability** (`T0`, e.g. the nearest ancestor `thread`, or `root` in `root -> L(thread) -> W1(worker) -> C1/C2` when `L` itself degraded to a one-shot `worker` under Rule #1 and workers cannot nest) wakes from `vlv wait` / `vlv next` seeing the `pending` children (`C1`, `C2`), dispatches them using the harness's **Open Worker** tool with brief pointer `<child_id>` while preserving the original logical parent-child relationship and node IDs in `vlv`, and waits until they satisfy `SKILL.md` §6's `all` gather rule (all non-`cancelled` children `done`).
  3. Once `W1`'s children settle, that same capable ancestor execution unit (`T0`) dispatches a fresh execution unit with `W1`'s **same logical node ID** calling `vlv --state <dir> resume W1` to synthesize child results and submit `vlv report W1 --file report.json --as W1` (`status: done`).
- **Interruption Verification Flow (spawn-to-claim window)**:
  1. On parent recovery, run `vlv --state <dir> next` and inspect any child still in `pending` or marked `pending_confirmation` ("待确认").
  2. If a `bind` handle is recorded, query the harness first:
     - **T3 Code**: `t3_thread_read` for top-level threads; check conversation/notifications for `delegate_task`.
     - **Antigravity**: check active subagent conversation/state if `conversationId` was bound.
     - **Claude Code / Codex CLI** (or any unverifiable `pending_confirmation` node): when the harness lacks live handle inspection, follow `SKILL.md` §5 directly — if downstream `--after` nodes reference the `pending_confirmation` node, preserve its logical node ID and let the parent judge whether safe re-dispatch (`vlv resume <id>`) is appropriate or escalate via `vlv ask`; only use `vlv cancel` + re-`spawn` (with a new `--key`) when no downstream `--after` depends on that node (or when cancelling the dependent chain as well).
- **Background vs. Foreground `vlv wait` Flow**:
  - **Async background (Antigravity `run_command` / Claude `Bash`)**: Launch `<SKILL_DIR>/bin/vlv --state <dir> wait <node> --since <cursor> --timeout 120` asynchronously and end or continue the turn; handle events when the harness notifies completion, advancing `<cursor>` to `next_cursor` (loop immediately if `has_more: true`).
  - **Foreground fallback (Codex CLI / unverified T3 runtime)**: Run the same `vlv wait --timeout 60` synchronously; exit `0` with `timed_out: true` is normal — advance `--since <next_cursor>` and re-invoke until events or open asks arrive.

## 4. Command Timeout Guidance & Verification Status

Set `vlv wait --timeout <s>` strictly below the harness's command timeout ceiling so `vlv` exits cleanly (`0`, `timed_out: true`) and removes its `(node_id, waiter_id)` waiter record instead of being terminated mid-call.

| Harness | Recommended `vlv wait --timeout` | Background Notify Behavior | Verification Status |
| :--- | :--- | :--- | :--- |
| **T3 Code** (Antigravity runtime) | `120`–`300`s (bg); `60`s (fg) | `run_command` (`NotificationTimeoutSeconds`) | **待实测 / Unverified** — exact runtime timeout cap and multi-node async wake latency not yet empirically measured. |
| **T3 Code** (other runtimes) | `60`s (fg conservative) | Runtime-dependent; verify before bg use | **待实测 / Unverified** — background shell completion-notification behavior across non-Antigravity T3 providers unmeasured. |
| **Claude Code** | `120`s (bg); `60`s (fg) | `Bash` (`run_in_background: true`) | **待实测 / Unverified** — exact foreground/background `Bash` hard timeout ceilings and wake latency not yet tested on live harness. |
| **Codex CLI** | `60`s (fg conservative) | Foreground loop unless async notify confirmed | **待实测 / Unverified** — Codex CLI shell timeout ceiling and background-notification wake semantics not yet tested on live harness. |
| **Antigravity** | `120`–`300`s (bg); `60`s (fg) | `run_command` (`WaitMsBeforeAsync: 500`, `NotificationTimeoutSeconds`) | **待实测 / Unverified** — exact maximum `NotificationTimeoutSeconds` cap and long-running `vlv wait` wake behavior not yet tested on live harness. |

## 5. Standard Pointer & Callback Snippets

**Child Dispatch Brief (Brief-as-Pointer)**:
```markdown
Load the `villv` skill.
- State dir: `<STATE_DIR>`
- Logical node ID: `<NODE_ID>`
- Role hint: `<ROLE_OR_NONE>`
- Pattern: `<PATTERN_OR_NONE>`
- Actor env/flag: pass `--as <NODE_ID>` (or `VLV_ACTOR=<NODE_ID>`) on write commands.

Start immediately by running:
`<SKILL_DIR>/bin/vlv --state <STATE_DIR> resume <NODE_ID>`
(Windows: `<SKILL_DIR>/bin/vlv.ps1 --state <STATE_DIR> resume <NODE_ID>`)
```

**Wake Pointer (when `wake` emits `action: wake`)**:
```markdown
Subtree update for logical node `<TARGET_NODE_ID>` (triggered by `<SOURCE_NODE_ID>`):
Run `<SKILL_DIR>/bin/vlv --state <STATE_DIR> resume <TARGET_NODE_ID>` and inspect `next_actions`.
```

**Proactive Parent Callback Rule (for harnesses where launched threads do not auto-wake their launcher, e.g. T3 Code)**:
```markdown
Before ending your turn on an ask, blocked state, circuit breaker, or completion, inspect the `wake` list from `vlv` output per `SKILL.md` §9: send the wake pointer above using the harness's Wake Thread tool **only** for entries with `action: wake` and a non-null `handle`; when `handle` is `null`, rely on the parent's `vlv wait` or periodic timer fallback.
```
