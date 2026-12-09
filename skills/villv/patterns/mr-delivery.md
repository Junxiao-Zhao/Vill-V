# Pattern: `mr-delivery`

Three-tier multi-MR/PR delivery (`coordinator` thread → per-MR `thread`s → file-disjoint `worker`s & fresh heterogeneous reviewers), supporting parallel development with a serial merge queue.

## 1. Purpose & When to Use

Use `mr-delivery` when changes span 2+ independent modules/domains, exceed a single MR's review budget (e.g., `> 3,000` counted lines), include dependent stacks (`a -> b -> c`) alongside parallel MRs, or require independent cross-model plan/code review loops and safe rebase/merge delivery.

**When NOT to use:** Single small bugfixes, pure copy/doc tweaks, or `1–3` file / `< 30` counted-line edits with no parallelization benefit — handle directly in one ordinary thread with lightweight verification instead of spinning up worktrees and multi-round orchestration.

**Repository Norm Inheritance (Cross-Repo First):** Before planning or reviewing in any repository, detect and enforce local governance files in priority order:
1. `AGENTS.md`, `REVIEW.md`, `CONTRIBUTING.md`, `.agents/skills/mr-reviewer/SKILL.md` (when present, these are binding for line budgets, commit prefixes, MR description review blocks, high-risk rules, and verification matrices).
2. When a repo lacks those files, apply [`review-loop.md`](review-loop.md) as the portable baseline.

## 2. Roles & Routing (`run.roles`)

Before Human Gate #1, discover active harness capabilities/models, confirm a `run.roles` routing map with the user, and pass `--roles roles.json` to `vlv init` (and `--role <name>` on every `vlv spawn`). Never hardcode specific vendor models in template briefs — configure `run.roles` per project using these selection principles:

| Role Key | Node Kind | Responsibility | Selection & Routing Principle |
| :--- | :--- | :--- | :--- |
| `coordinator` | `thread` (root) | Survey norms, Necessity Check, MR split, worktrees, merge queue, follow-up ledger | High-context fast orchestrator, heterogeneous from `code_reviewer` |
| `mr_driver` | `thread` (per MR) | Plan authoring, progress ledger, worker dispatch, single-owner convergence, git/MR prep | Strong long-horizon planning & instruction adherence across multi-round runs |
| `plan_reviewer` | `worker` (fresh/round) | Independent read-only plan audit | Strong reasoning model **heterogeneous** from `mr_driver` (`differ_from`) |
| `code_reviewer` | `worker` (fresh/round) | Independent read-only diff audit | Strong reasoning model **heterogeneous** from implementers (`differ_from`) |
| `code_implementer` | `worker` | Source code & unit tests within exclusive `scope` | Scale tier to complexity (lightweight for mechanical slices; strong for intricate logic) |
| `copy_implementer` | `worker` | Docs, prompts, skills, UI/registry prose within exclusive `scope` | Dedicated copy/prose-capable model |

Example `roles.json` passed to `vlv init --roles roles.json` (populate from enabled harness models; include fallback options only when quota risk is flagged, and re-verify `differ_from` against actual implementers upon fallback):
```json
{
  "coordinator": "<orchestrator_model_hint>",
  "mr_driver": "<driver_model_hint>",
  "plan_reviewer": "<heterogeneous_reasoning_reviewer_hint>",
  "code_reviewer": "<heterogeneous_reasoning_reviewer_hint>",
  "code_implementer": "<complexity_scaled_code_model_hint>",
  "copy_implementer": "<prose_and_skill_model_hint>"
}
```

**Heterogeneity Rule**: Always pass `differ_from: [<producer_ids...>]` on `plan_reviewer` and `code_reviewer` contracts. `vlv resume --model <actual_model>` emits a `warnings` alert if a reviewer runs on the same model as any listed producer.

**Inline vs. Delegate Predicate (inside an MR Thread):**
1. **Mixed code + substantial copy/docs**: Split into file-disjoint `code_implementer` and `copy_implementer` workers in parallel.
2. **`>= 2` file-disjoint workstreams**: Delegate in parallel (one `worker` per exclusive path list).
3. **Single non-parallel slice**: Edit inline **only if** `mr_driver`'s actual model matches the target role's configured model **and** the change is small (`1–3` files). If the models differ, **always delegate** regardless of diff size.
4. **Small review-fix exception**: Tiny `1–5` line mechanical fixes (typos, formatting, single-line assertion) may be applied inline unless changing `copy_implementer` semantics or requiring deep logic rework.

## 3. Topology, Stages, Dependencies & Gathering

```text
coordinator (root thread, run.roles approved at Human Gate #1)
  ├── [Parallel Development] (direct children under coordinator; NO --after between parallel MRs)
  │     ├── mr_a (thread, isolated worktree)
  │     │     ├── plan + review-loop (max_rounds.plan_review=3, role: plan_reviewer)
  │     │     ├── impl (pattern: fan-out, gather: all, disjoint scope paths) + convergence
  │     │     ├── code_review (pattern: review-loop, max_rounds.code_review=3, differ_from: [impl...])
  │     │     └── delivery_prep (--after code_review: rebase, verify_before_push.py, push/open MR)
  │     └── mr_b (thread; --after mr_a ONLY if B needs A's code/verification)
  └── [Serial Merge Queue] (never blocks Parallel Development)
        ├── Human Gate #2 (vlv ask bound to mr_a URL + reviewed HEAD_SHA) ──▶ register/dispatch merge_a (--after mr_a)
        └── Human Gate #2 (vlv ask bound to mr_b URL + reviewed HEAD_SHA) ──▶ register/dispatch merge_b (--after mr_b, merge_a)
```

### Strict Role Boundary (No Recursive Thread Spawning)
- **Only** the root `coordinator` may spawn MR `thread` nodes (`--kind thread`) and create isolated git worktrees.
- An MR `thread` may **only** spawn `worker` sub-nodes (`--kind worker`) — even when loading `villv` or executing a serial stack (`a -> b -> c`). If work must split into a new independent MR thread, stop and escalate to `coordinator` via `report.escalations` or `vlv ask`.

### Parallel Development vs. Serial Merge Queue
- Give independently implementable MRs separate `thread` nodes spawned directly under `$ROOT` (`--gather all`) with isolated worktrees and **NO `--after` between them**, even when merge order is sequential:
  ```sh
  vlv --state "$STATE" --as "$ROOT" spawn "$ROOT" \
    --kind thread --role mr_driver --contract mr_a.json --key "mr-a"
  vlv --state "$STATE" --as "$ROOT" spawn "$ROOT" \
    --kind thread --role mr_driver --contract mr_b.json --key "mr-b"
  ```
- Add `--after <mr_a>` between MR `thread` nodes (or share one worktree with separate per-MR branches, plans, reviews, and merge gates) **only** when a downstream MR (`a -> b -> c`) requires a predecessor's implementation or verification results.
- Every MR `thread` maintains a git-ignored progress ledger (`BASE_SHA`, allowlist, `run.roles`, subtask SHAs, round counters, Follow-up/Escalation items). After compaction, recover via `vlv resume` / `vlv locate` and trust `git log` + the ledger over memory.

### Coordinator Monitoring & Proactive Callback Discipline
- Run `vlv wait "$ROOT" --since "$CURSOR" --timeout <T>` (background async when harness supports it, or foreground/scheduled poll fallback e.g. every 15 minutes up to 20 polls per batch).
- Instruct every MR `thread` to wake `coordinator` proactively per `vlv`'s `wake` output **before ending its turn** on Human Gate #2 readiness, circuit-breaker halt, or missing-hook block — never rely solely on periodic polling to discover stalled threads.

### Per-MR Stages (Inside `mr_driver`)
1. **Stage 0 & 1 — Worktree, Branch & Plan Authoring**:
   - For parallel independent MRs, branch from latest `origin/<default>` (`--no-track`) in remote-backed repos, or from the local default branch (e.g., `main`) / approved local `BASE_SHA` in local-only repos without a remote. For serial stacks (`a -> b -> c`), create a separate branch per MR from the approved prerequisite branch and scope base/head to the current MR for review and delivery.
   - Author one implementation plan per MR in a git-ignored path specifying:
     - **Goal & Non-Goals** (explicit `0 diff` redlines)
     - **File Allowlist** (exact editable directories/files)
     - **Parallel Subtask Table** (disjoint `scope.paths` + role)
     - **Single-Owner Convergence Step** (generators, snapshots, lint, commits)
     - **Verification Matrix** (targeted checks + positive and single-variable negative tests; run low-cost blocking repo gates early)
2. **Stage 2 — Plan Review Loop (`pattern: review-loop`)**:
   - `budget.max_rounds.plan_review = 3`, `role: plan_reviewer`, `differ_from: [<mr_driver>]`.
   - **Exemption Predicate**: Skip Stage 2 **only** when **both** hold: estimated diff `< 100` counted lines **and** zero edits to high-risk boundaries (auth/permissions/approvals, cross-process protocols, persistence schemas, shared prompt/policy/registry common layers).
   - Otherwise, run [`review-loop.md`](review-loop.md) with a fresh read-only `plan_reviewer` per round carrying the 4-slot brief; seal when `0` in-scope `Blocker` and `0` in-scope `High` remain (digest valid `Medium` items into the plan).
3. **Stage 3 — Implementation (`pattern: fan-out`, `--gather all`)**:
   - Spawn file-disjoint `code_implementer` / `copy_implementer` workers with explicit `scope.paths` so `vlv spawn` / `amend` warns on any active sibling prefix overlap:
     ```sh
     vlv --state "$STATE" --as "$SELF" spawn "$MR_NODE" \
       --kind worker --role code_implementer --contract impl_slice_1.json --key "impl-s1"
     ```
   - Forbid workers from running global generators, updating shared snapshots, or editing outside `scope.paths`.
   - **Single-owner convergence**: Per `SKILL.md` §6's `all` gather rule (once all non-`cancelled` workers reach `done`), `mr_driver` audits diffs against the plan, runs generators/formatting/lint once, executes the verification matrix, and commits clean logical commits (never committing `.planning/` or scratch artifacts). Bracket heavy toolchains (e.g., Rust `cargo` or full workspace builds) with `vlv --state "$STATE" --as "$SELF" lease heavy_build` / `release heavy_build` so at most `1–2` MR threads build heavily at once.
4. **Stage 4 — Code Review Loop (`pattern: review-loop`, `--after` impl)**:
   - Lock `<BASE_SHA>` and clean committed `<HEAD_SHA>`. Spawn a fresh read-only `code_reviewer` (`--round code_review`, `differ_from: [<implementer_ids...>]`) carrying the 4-slot brief and 5-section output contract from [`review-loop.md`](review-loop.md).
   - Exercise **Executor Refusal Right** for pre-existing debt, out-of-allowlist edits, `>= 2`-module cross-cutting band-aids (`Architecture Escalation`), or speculative defensive creep. Seal at the first qualifying review round bound strictly to the diff the reviewer examined (post-review fixes require carrying the disposition ledger into a fresh round before sealing).
5. **Stage 5 — Safe Rebase, Pre-Push Gate & MR Creation (`--after` code_review)**:
   - Resolve `TARGET_REF` to the MR's actual target branch/commit (`origin/<default>` for remote-backed independent MRs, the local default branch e.g. `main` or approved local `BASE_SHA` for independent MRs in local-only repos without a remote, or the locked prerequisite branch/SHA for stacked MRs targeting an unmerged prerequisite). Lock exact 40-char SHAs from `"$TARGET_REF"` and back up before any rebase/squash (**NEVER** run `git reset --soft "$TARGET_REF"` or `git reset --soft origin/<default>`):
     ```sh
     # TARGET_REF: origin/<default> (remote independent), local <default> / BASE_SHA (local-only), or locked prerequisite ref/SHA (stacked)
     # Remote-backed repos only (omit git fetch in local-only repos without a remote):
     git fetch origin "$TARGET_BRANCH"
     OLD_BASE=$(git merge-base HEAD "$TARGET_REF")
     NEW_BASE=$(git rev-parse "$TARGET_REF")
     git branch "backup/<mr-slug>-pre-rebase-$(git rev-parse --short HEAD)" HEAD
     ```
     Squash only against locked `$OLD_BASE` before rebase, or against locked `$NEW_BASE` after `git rebase "$NEW_BASE"` completes (`git merge-base HEAD "$NEW_BASE" == $NEW_BASE`). Resolve source conflicts semantically and regenerate generated assets rather than hand-merging them.
   - Run external `verify_before_push.py` (see §7 for hook provenance & mandatory block on missing hook):
     ```sh
     python3 "$VERIFY_HOOK_PATH" \
       --base "$NEW_BASE" \
       --old-base "$OLD_BASE" \
       --allowlist "$ALLOWLIST_FILE" \
       --max-lines "$REPO_LINE_BUDGET"
     # Or pass globs/prefixes directly with repeatable --allow:
     #   --allow 'src/**' --allow 'README.md'
     ```
     Must exit `0`: clean tree, non-default branch, zero out-of-allowlist files, zero reverse-hunk regressions across `OLD_BASE..NEW_BASE`, and counted lines within repo budget.
   - Push (`git push -u origin <branch>`, or `git push --force-with-lease origin <branch>` after rebase; never bare `--force`). For stacked MRs containing unmerged prerequisite commits, target the prerequisite branch when supported, then retarget after prerequisite merge and apply repo review rules to the resulting diff (if unsupported, hold MR creation until prerequisite merges).
   - Open/update the MR with Summary, Behavior Changes, Verification Evidence (including unverified boundaries), Counted Lines, and the review block (follow repo `REVIEW.md` verbatim if defined, else use):
     ```markdown
     ## Agent 评审
     - 工具与模型：<reviewer provider / model / options>
     - 评审提交：<HEAD_SHA>（基线 <BASE_SHA>），计入 <N> 行
     - 轮次与结论：第 <k> 轮，阻断 <a> / 建议 <b> / 既有 <c>（<APPROVE / 封板结论>）
     - 原始输出：<评审线程链接，或 <details> 折叠原文>

     ### 处置表
     | 编号 | 轮次 | 级别 | 位置 | 问题 | 处置与证据 |
     | :--- | :--- | :--- | :--- | :--- | :--- |
     | R1-M1 | 第 1 轮 | Medium | `path/file:42` | <summary> | 已修 `<SHA>`：<fix + verification> / 已驳回：<evidence> / 转 Follow-up |

     ### 遗留 Follow-up / Architecture Escalation
     - <items with file:line references, or "无">
     ```
   - *(Local-only repositories without a remote stop after local commit/rebase verification + `verify_before_push.py` and submit `BASE_SHA` → `HEAD_SHA` in the handoff report without remote push.)*
6. **Stage 6 — Handoff Report to Coordinator**:
   Before ending turn, submit `vlv report` and wake `coordinator` per `vlv`'s `wake` list with:
   - **MR URL** & branch name
   - **Exact `BASE_SHA` → `HEAD_SHA`** and counted lines
   - **Review summary** (model, rounds, final verdict, disposition count)
   - **Verification status** (passed checks + explicit unverified boundaries)
   - **Follow-up / Escalation Ledger** (every `Architecture Escalation` & `Out-of-Scope Follow-up` with `file:line` references)
7. **Stage 7 — Serial Merge Queue & Post-Merge Cleanup**:
   - Register each merge node with `--after <mr_node> [<prev_merge_node>]` gated by Human Gate #2.
   - Only after Human Gate #2 approves and the MR is confirmed merged: trigger fast-rebase on subsequent MRs touching shared generated assets, archive follow-ups into `coordinator`'s consolidated Follow-up Ledger, and remove finished worktrees (`git worktree remove <path>` + `git worktree prune`) once all MRs assigned to them have merged.

## 4. Human Ask Points (`vlv ask` / `vlv answer`)

Only **two** planned human gates exist (plus circuit-breaker or missing-hook escalations):
1. **Human Gate #1 (`vlv ask` BEFORE spawning MR threads)**:
   - Run the **Necessity & Precondition Check** on each candidate item and label **`Recommend Ship`** or **`Recommend Defer / Drop`**:
     1. *Trigger evidence*: verified failure/feedback vs. purely static hypothetical deduction.
     2. *Adjacent & gate preconditions*: sibling entries, authoritative configs/glossaries/gates, `git blame` intent.
     3. *Budget & side-effect cost*: repo line budgets, relaxing hard guardrails without target-env validation, or unrelated tooling churn.
     Default static hypotheticals that conflict with gates or weaken guardrails to **`Recommend Defer / Drop`** unless the human explicitly overrides.
   - Present proposed MR boundaries & allowlists (`0 diff` redlines), parallel vs. serial implementation allocation, merge order, `run.roles` routing table, and monitoring/wake plan (`vlv wait` + proactive MR wake callbacks). Record approval via `vlv answer <ask_id>`.
2. **Human Gate #2 (`vlv ask` per ready MR before merge — No Silent Auto-Merge)**:
   - MR threads NEVER merge. Even if an early prompt says "ship fast / merge when green", `coordinator` calls `vlv ask` explicitly binding the **MR URL / branch** and **reviewed `HEAD_SHA`**, plus check status and unresolved escalations. Merge only after `vlv answer <ask_id>` approves that exact SHA.

## 5. Check & Verification Nodes

- `plan_reviewer` (`worker`, fresh per round, `differ_from: [<mr_driver>]`)
- `code_reviewer` (`worker`, fresh per round, `differ_from: [<implementer_ids...>]`)
- MR-thread single-owner convergence verification matrix
- External `verify_before_push.py` pre-push gate

## 6. Circuit Breakers

- **Tool-enforced (`vlv`)**: `budget.max_rounds.plan_review = 3`, `budget.max_rounds.code_review = 3`, `budget.max_depth`, `budget.max_children` (`cancelled` and `retry` do not consume extra rounds).
- **Model-enforced (stop & `vlv ask`)**:
  1. Round `3/3` finishes without meeting the review gate;
  2. `2` consecutive rounds spawn new edge-case `High` findings in the same theme domain;
  3. Cumulative review-fix net LOC `> 50%` of original submitted net LOC (or additions `> 50%` of original total changed lines if net `<= 0`);
  4. Scope creep outside allowlist, domain hacks in shared layers, `Architecture Escalation` (`>= 2` upstream modules), or rebuttal stalemate.

## 7. Domain Hooks & Composability

### External Pre-Push Hook Provenance & Blocking Rule
- `verify_before_push.py` is an external domain hook **NOT bundled inside `villv`**. Supply its explicit path from the target repository or an installed hook location (e.g., `<skills_root>/mr-orchestrator/scripts/verify_before_push.py`) in the MR contract `inputs`.
- **Mandatory block if missing**: If `verify_before_push.py` is missing or unavailable at that path, the delivery-prep worker MUST **NOT** bypass it or substitute manual git checks. It MUST:
  1. Call `vlv --state "$STATE" --as "$SELF" ask` reporting the missing/required hook path; AND
  2. Call `vlv --state "$STATE" --as "$SELF" report "$SELF" --file blocked_report.json` with `status: "blocked"` before exiting:
     ```json
     {
       "status": "blocked",
       "summary": "Missing external pre-push hook verify_before_push.py at configured path; awaiting hook path via vlv ask.",
       "outputs": [],
       "escalations": ["Provide valid verify_before_push.py path and answer ask_id before resuming"],
       "followups": []
     }
     ```
  Once answered and provided via `vlv answer <ask_id>`, dispatch a fresh execution unit to resume the **same logical node ID** via `vlv resume <node_id>` and proceed with push/MR creation **only** after `verify_before_push.py` exits `0`.

### Resource, Composability & Common Rationalizations
- **Hooks**: `vlv lease heavy_build` / `vlv release heavy_build` throttles heavy builds; `vlv init --notify <cmd>` notifies humans on Gate #1/#2 and circuit breakers.
- **Composability**: Composes [`review-loop.md`](review-loop.md) (plan & code review), [`fan-out.md`](fan-out.md) (file-disjoint implementation), and [`pipeline.md`](pipeline.md) (per-MR stages and serial MR/merge queues).

| Rationalization | Counter |
| :--- | :--- |
| "It's only 20 lines of copy; I'll edit inline in the MR thread." | Check `run.roles`. If `copy_implementer` uses a different model, delegate it. |
| "Reviewer insists on patching 3 upstream files / defensive creep." | File `Architecture Escalation`, exercise Refusal Right, or escalate via `vlv ask`. |
| "I'll reply in the reviewer's thread to argue this finding." | Every round is a fresh `worker` carrying the Disposition Ledger; never reuse. |
| "I'll run `git reset --soft origin/main` to squash fast." | Forbidden; moving refs silently revert commits. Lock `OLD_BASE`/`NEW_BASE` + `verify_before_push.py`. |
| "User said 'merge when green', so I'll merge without Gate #2." | Always `vlv ask` bound to MR URL + reviewed `HEAD_SHA` before merging. |
| "Two MRs share a worktree, so one plan review covers both." | Each MR requires its own plan, branch, applicable review loop, and merge gate. |
| "I'm in an MR thread; I'll spawn top-level threads for sub-MRs." | Forbidden; only `coordinator` spawns MR `thread`s. Escalate split requests upward. |
| "Missing `verify_before_push.py`; I'll run `git diff` manually." | Forbidden; call `vlv ask` + `vlv report` (`status: blocked`) and resume after hook path is supplied. |
