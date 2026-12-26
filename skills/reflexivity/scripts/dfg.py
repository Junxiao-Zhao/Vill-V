#!/usr/bin/env python3
"""Build a Process Mining Directly-Follows Graph (DFG) from explicitly selected
Vill-V schema v3/v4 SQLite databases (read-only) or `vlv trace` JSON snapshots.

Python 3 standard library only. Never auto-scans directories or modifies inputs.
"""

import argparse
import json
import math
import shutil
import sqlite3
import statistics
import sys
import tempfile
from collections import Counter, defaultdict
from datetime import datetime
from pathlib import Path
from urllib.parse import quote

ALL_ACTIVITIES = (
    "run_initialized",
    "resource_policy_set",
    "node_spawned",
    "resource_acquired",
    "node_resumed",
    "note_added",
    "ask_created",
    "ask_answered",
    "contract_amended",
    "dependencies_amended",
    "report_done",
    "report_failed",
    "node_failed",
    "node_retried",
    "node_cancelled",
    "resource_released",
    "resource_cooldown",
    "resource_recovered",
)


def parse_ts(raw: str) -> float:
    return datetime.fromisoformat(raw.replace("Z", "+00:00")).timestamp()


def activity_label(event_type: str, data) -> str:
    if event_type == "node_reported" and isinstance(data, dict):
        status = data.get("status")
        if status is None and isinstance(data.get("report"), dict):
            status = data["report"].get("status")
        if status == "done":
            return "report_done"
        if status == "failed":
            return "report_failed"
    return event_type


def is_sqlite_file(path: Path) -> bool:
    with path.open("rb") as fh:
        return fh.read(16) == b"SQLite format 3\x00"


def sqlite_uri(path: Path, immutable: bool = False) -> str:
    resolved = path.resolve()
    posix = resolved.as_posix()
    if not posix.startswith("/"):
        posix = "/" + posix
    query = "mode=ro&immutable=1" if immutable else "mode=ro"
    return f"file:{quote(posix, safe='/:')}?{query}"


def sidecar_paths(path: Path) -> list[Path]:
    seen: set[Path] = set()
    out: list[Path] = []
    for base in (path, path.resolve()):
        for suffix in ("-wal", "-shm", "-journal"):
            cand = Path(f"{base}{suffix}")
            if cand not in seen:
                seen.add(cand)
                out.append(cand)
    return out


def has_pending_journal_or_wal(path: Path) -> bool:
    for cand in sidecar_paths(path):
        if cand.name.endswith(("-wal", "-journal")) and cand.exists() and cand.stat().st_size > 0:
            return True
    return False


def load_sqlite_db(path: Path, source_idx: int) -> dict:
    # Avoid creating -wal/-shm sidecars beside the original input:
    # - Clean snapshots (no non-empty -wal/-journal) open directly with immutable=1.
    # - DBs with a pending -wal or -journal are copied to scratch and opened mode=ro
    #   (never falling back to immutable=1, so hot-journal SQLITE_READONLY_ROLLBACK fails cleanly).
    if not has_pending_journal_or_wal(path):
        conn = sqlite3.connect(sqlite_uri(path, immutable=True), uri=True)
        try:
            return _read_sqlite_conn(conn, path, source_idx)
        finally:
            conn.close()

    with tempfile.TemporaryDirectory(prefix="vlv-dfg-") as tmp:
        tmp_dir = Path(tmp)
        resolved = path.resolve()
        dst_db = tmp_dir / "villv.db"
        shutil.copy2(resolved, dst_db)
        for suffix in ("-wal", "-shm", "-journal"):
            src_sc = Path(f"{resolved}{suffix}")
            if not src_sc.exists():
                src_sc = Path(f"{path}{suffix}")
            if src_sc.exists():
                shutil.copy2(src_sc, tmp_dir / f"villv.db{suffix}")
        conn = sqlite3.connect(sqlite_uri(dst_db, immutable=False), uri=True)
        try:
            return _read_sqlite_conn(conn, path, source_idx)
        finally:
            conn.close()


def _read_sqlite_conn(conn: sqlite3.Connection, path: Path, source_idx: int) -> dict:
    schema = conn.execute("PRAGMA user_version").fetchone()[0]
    if schema not in (3, 4):
        raise ValueError(f"{path}: unsupported SQLite schema user_version={schema} (expected 3 or 4)")
    rows = conn.execute(
        "SELECT seq, run_id, node_id, event_type, actor_node_id, data_json, created_at "
        "FROM events ORDER BY run_id, seq"
    ).fetchall()
    node_count = conn.execute("SELECT COUNT(*) FROM nodes").fetchone()[0]

    events = []
    for seq, run_id, node_id, ev_type, actor, data_json, created_at in rows:
        data = json.loads(data_json) if data_json else None
        events.append({
            "seq": seq,
            "run_id": run_id,
            "node_id": node_id,
            "activity": activity_label(ev_type, data),
            "actor": actor or node_id,
            "ts": parse_ts(created_at),
        })
    return {
        "source_idx": source_idx,
        "path": str(path),
        "kind": "sqlite",
        "schema": schema,
        "node_count": node_count,
        "events": events,
    }


def load_trace_json(path: Path, source_idx: int) -> dict:
    envelope = json.loads(path.read_bytes())
    if (
        not isinstance(envelope, dict)
        or envelope.get("command") != "trace"
        or envelope.get("ok") is not True
        or not isinstance(envelope.get("data"), dict)
        or not isinstance(envelope["data"].get("events"), list)
    ):
        raise ValueError(f"{path} must be a villv.db file or a successful vlv trace JSON snapshot")
    data = envelope["data"]
    schema = (data.get("source") or {}).get("schema_version")
    if schema not in (3, 4):
        raise ValueError(f"{path}: unsupported trace schema_version={schema!r} (expected 3 or 4)")
    run_id = (data.get("run") or {}).get("run_id") or "run1"
    nodes = data.get("nodes") or []

    events = []
    for idx, ev in enumerate(data["events"]):
        if not isinstance(ev, dict):
            raise ValueError(f"{path}: malformed event at index {idx} (expected JSON object)")
        ev_type = ev.get("event_type")
        ev_seq = ev.get("event_seq")
        created_at = ev.get("created_at")
        if not isinstance(ev_type, str) or not isinstance(ev_seq, int) or isinstance(ev_seq, bool) or not isinstance(created_at, str):
            raise ValueError(f"{path}: malformed event at index {idx} (requires event_seq, event_type, created_at)")
        node_id = ev.get("node_id")
        actor = ev.get("actor_node_id") or node_id
        events.append({
            "seq": ev_seq,
            "run_id": ev.get("run_id") or run_id,
            "node_id": node_id,
            "activity": activity_label(ev_type, ev.get("data")),
            "actor": actor,
            "ts": parse_ts(created_at),
        })
    events.sort(key=lambda e: (e["run_id"], e["seq"]))
    return {
        "source_idx": source_idx,
        "path": str(path),
        "kind": "trace_json",
        "schema": schema,
        "node_count": len(nodes),
        "events": events,
    }


def load_input(path: Path, source_idx: int) -> dict:
    if not path.is_file():
        raise ValueError(f"{path} does not exist or is not a file")
    if is_sqlite_file(path):
        return load_sqlite_db(path, source_idx)
    return load_trace_json(path, source_idx)


def build_dfg(records: list[dict], perspective: str) -> dict:
    act_counts: Counter = Counter()
    act_cases: dict[str, set] = defaultdict(set)
    edge_counts: Counter = Counter()
    edge_deltas: dict[tuple[str, str], list[float]] = defaultdict(list)
    start_counts: Counter = Counter()
    end_counts: Counter = Counter()
    case_lengths: list[int] = []
    variants: Counter = Counter()
    total_events = 0

    for rec in records:
        cases: dict[tuple, list[dict]] = defaultdict(list)
        for ev in rec["events"]:
            key_id = ev["node_id"] if perspective == "node" else ev["actor"]
            if key_id:
                cases[(rec["source_idx"], ev["run_id"], key_id)].append(ev)
        for case_key, evs in cases.items():
            total_events += len(evs)
            case_lengths.append(len(evs))
            seq_acts = [e["activity"] for e in evs]
            variants[tuple(seq_acts)] += 1
            for act in seq_acts:
                act_counts[act] += 1
                act_cases[act].add(case_key)
            start_counts[seq_acts[0]] += 1
            end_counts[seq_acts[-1]] += 1
            for i in range(len(evs) - 1):
                a, b = evs[i]["activity"], evs[i + 1]["activity"]
                dt = max(0.0, evs[i + 1]["ts"] - evs[i]["ts"])
                edge_counts[(a, b)] += 1
                edge_deltas[(a, b)].append(dt)

    n_cases = len(case_lengths)
    out_total: Counter = Counter()
    for (a, _), cnt in edge_counts.items():
        out_total[a] += cnt
    for a, cnt in end_counts.items():
        out_total[a] += cnt

    known_order = list(ALL_ACTIVITIES) + sorted(a for a in act_counts if a not in ALL_ACTIVITIES)
    nodes_out = []
    for act in known_order:
        cnt = act_counts.get(act, 0)
        n_cov = len(act_cases.get(act, ()))
        nodes_out.append({
            "id": act,
            "count": cnt,
            "cases": n_cov,
            "case_pct": round(100.0 * n_cov / n_cases, 1) if n_cases else 0.0,
            "start_count": start_counts.get(act, 0),
            "end_count": end_counts.get(act, 0),
        })

    edges_out = []
    for (a, b), cnt in edge_counts.most_common():
        dts = sorted(edge_deltas[(a, b)])
        med = statistics.median(dts) if dts else 0.0
        p90 = dts[math.ceil(0.9 * len(dts)) - 1] if dts else 0.0
        edges_out.append({
            "source": a,
            "target": b,
            "count": cnt,
            "prob": round(cnt / out_total[a], 4) if out_total[a] else 0.0,
            "median_s": round(med, 2),
            "p90_s": round(p90, 2),
            "is_self_loop": a == b,
        })

    edge_map = dict(edge_counts)
    reciprocal_edges = []
    for (a, b), c_ab in edge_map.items():
        if a < b and (b, a) in edge_map:
            reciprocal_edges.append({
                "a": a,
                "b": b,
                "ab": c_ab,
                "ba": edge_map[(b, a)],
                "min_flow": min(c_ab, edge_map[(b, a)]),
                "total": c_ab + edge_map[(b, a)],
            })
    reciprocal_edges.sort(key=lambda item: item["min_flow"], reverse=True)

    return {
        "source_count": len(records),
        "event_count": total_events,
        "case_count": n_cases,
        "median_case_len": round(statistics.median(case_lengths), 1) if case_lengths else 0.0,
        "nodes": nodes_out,
        "edges": edges_out,
        "start_edges": [{"target": a, "count": c} for a, c in start_counts.most_common()],
        "end_edges": [{"source": a, "count": c} for a, c in end_counts.most_common()],
        "reciprocal_edges": reciprocal_edges[:12],
        "top_variants": [
            {"trace": list(v), "count": c, "pct": round(100.0 * c / n_cases, 1) if n_cases else 0.0}
            for v, c in variants.most_common(8)
        ],
        "zero_activities": [n["id"] for n in nodes_out if n["count"] == 0],
    }


def escape_html_json(payload: dict) -> str:
    raw = json.dumps(payload, separators=(",", ":"), ensure_ascii=False)
    return (
        raw.replace("&", "\\u0026")
        .replace("<", "\\u003c")
        .replace(">", "\\u003e")
        .replace("\u2028", "\\u2028")
        .replace("\u2029", "\\u2029")
    )


HTML_TEMPLATE = r"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Vill-V Directly-Follows Graph (DFG)</title>
<style>
  :root {
    --bg: #ffffff; --fg: #111827; --muted: #6b7280; --card: #f9fafb; --sec: #f3f4f6;
    --border: #e5e7eb; --primary: #2563eb; --primary-fg: #ffffff;
    --c1: #3b82f6; --c2: #10b981; --c4: #8b5cf6; --warn: #d97706; --warn-bg: rgba(245,158,11,0.14);
    --danger: #dc2626; --danger-bg: rgba(239,68,68,0.14); --ok: #16a34a;
    --font-sans: ui-sans-serif, system-ui, -apple-system, sans-serif;
    --font-mono: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  }
  @media (prefers-color-scheme: dark) {
    :root {
      --bg: #0f1117; --fg: #f3f4f6; --muted: #9ca3af; --card: #161922; --sec: #1f2430;
      --border: #2a3040; --primary: #3b82f6; --primary-fg: #ffffff;
      --c1: #60a5fa; --c2: #34d399; --c4: #a78bfa; --warn: #fbbf24; --warn-bg: rgba(251,191,36,0.15);
      --danger: #f87171; --danger-bg: rgba(248,113,113,0.15); --ok: #4ade80;
    }
  }
  * { box-sizing: border-box; }
  body { margin: 0; padding: 16px; background: var(--bg); color: var(--fg); font-family: var(--font-sans); font-size: 13px; line-height: 1.4; }
  .wrap { max-width: 960px; margin: 0 auto; display: flex; flex-direction: column; gap: 10px; }
  .bar, .kpi, .box, .panel { background: var(--card); border: 1px solid var(--border); border-radius: 8px; }
  .bar { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; padding: 10px 12px; }
  .grp { display: inline-flex; align-items: center; gap: 4px; }
  .lbl { font-size: 11px; color: var(--muted); font-weight: 600; margin-right: 2px; }
  .seg { display: inline-flex; background: var(--sec); border-radius: 6px; padding: 2px; gap: 2px; }
  .seg button { border: none; background: transparent; color: var(--muted); font: inherit; font-size: 11.5px; padding: 3px 8px; border-radius: 4px; cursor: pointer; }
  .seg button.active { background: var(--primary); color: var(--primary-fg); font-weight: 600; }
  .sl { display: inline-flex; align-items: center; gap: 6px; margin-left: auto; }
  .sl input { width: 80px; accent-color: var(--primary); }
  .mono { font-family: var(--font-mono); font-size: 11px; }
  .kpis { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 8px; }
  .kpi { padding: 8px 12px; }
  .kpi .v { font-family: var(--font-mono); font-size: 16px; font-weight: 700; margin-top: 2px; }
  .kpi .s { font-size: 10.5px; color: var(--muted); }
  .box { padding: 10px; }
  .head { display: flex; justify-content: space-between; align-items: center; flex-wrap: wrap; gap: 6px; margin-bottom: 4px; }
  .leg { display: inline-flex; gap: 10px; font-size: 10.5px; color: var(--muted); }
  .leg i { display: inline-block; width: 9px; height: 9px; border-radius: 2px; margin-right: 4px; vertical-align: -1px; }
  #svg { width: 100%; height: 450px; display: block; user-select: none; }
  .insp { min-height: 22px; padding: 6px 4px 0; border-top: 1px solid var(--border); font-family: var(--font-mono); font-size: 11px; color: var(--muted); display: flex; justify-content: space-between; flex-wrap: wrap; gap: 8px; }
  .insp strong { color: var(--fg); }
  .panels { display: grid; grid-template-columns: 1.25fr 1fr; gap: 10px; }
  @media (max-width: 660px) { .kpis { grid-template-columns: repeat(2, 1fr); } .panels { grid-template-columns: 1fr; } }
  .panel { padding: 12px; min-width: 0; }
  .panel h3 { margin: 0 0 8px; font-size: 12px; display: flex; justify-content: space-between; }
  .tw { overflow-x: auto; }
  table { width: 100%; border-collapse: collapse; font-size: 11.5px; }
  th, td { text-align: left; padding: 4px 6px; border-bottom: 1px solid var(--border); white-space: nowrap; }
  th { font-size: 10.5px; color: var(--muted); }
  td.n, th.n { text-align: right; font-family: var(--font-mono); }
  .pill { display: inline-block; padding: 1px 6px; border-radius: 999px; font-family: var(--font-mono); font-size: 10.5px; background: var(--sec); margin: 2px 4px 2px 0; }
  .pill.z { background: var(--warn-bg); color: var(--warn); }
  .pill.l { background: var(--danger-bg); color: var(--danger); }
  .vr { display: flex; gap: 6px; padding: 4px 0; border-bottom: 1px solid var(--border); font-family: var(--font-mono); font-size: 10.5px; }
  .vr:last-child { border-bottom: none; }
  .vr .p { color: var(--primary); font-weight: 700; min-width: 44px; text-align: right; }
  .vr .c { color: var(--muted); min-width: 36px; }
  .vr .t { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sn, .se { cursor: pointer; transition: opacity 0.15s; }
  .dim { opacity: 0.14 !important; }
</style>
</head>
<body>
<div class="wrap">
  <div class="bar">
    <div class="grp"><span class="lbl">Case</span><div class="seg" id="p-seg"><button data-v="node" class="active">node_id</button><button data-v="actor">actor_node_id</button></div></div>
    <div class="grp"><span class="lbl">Cohort</span><div class="seg" id="c-seg"></div></div>
    <div class="grp"><span class="lbl">Edge</span><div class="seg" id="m-seg"><button data-v="freq" class="active">Frequency</button><button data-v="perf">Median Δt</button></div></div>
    <div class="sl"><span class="lbl">Min Flow</span><input type="range" id="th" min="0" max="15" step="1" value="1"><span class="mono" id="th-v">≥1%</span></div>
  </div>
  <div class="kpis">
    <div class="kpi"><div class="lbl">Events</div><div class="v" id="k-ev">—</div><div class="s" id="k-src">—</div></div>
    <div class="kpi"><div class="lbl">Cases / Median Len</div><div class="v" id="k-cs">—</div><div class="s" id="k-ps">—</div></div>
    <div class="kpi"><div class="lbl">Active / Unused</div><div class="v" id="k-ac">—</div><div class="s" id="k-zr">—</div></div>
    <div class="kpi"><div class="lbl">Visible Edges</div><div class="v" id="k-ed">—</div><div class="s" id="k-tv">—</div></div>
  </div>
  <div class="box">
    <div class="head">
      <strong id="ctitle">Directly-Follows Graph (DFG)</strong>
      <div class="leg"><span><i style="background:var(--c1)"></i>Core</span><span><i style="background:var(--c2)"></i>Resource (v4)</span><span><i style="background:var(--warn)"></i>Collab / Loop</span><span><i style="background:var(--danger)"></i>Fail / Cancel</span></div>
    </div>
    <svg id="svg" viewBox="0 0 704 450" preserveAspectRatio="xMidYMid meet"></svg>
    <div class="insp" id="insp"><span>Hover any activity or edge for count, P(B|A), and median/P90 transition duration.</span></div>
  </div>
  <div class="panels">
    <div class="panel">
      <h3>Top Directly-Follows Edges <span class="mono" style="font-weight:400;color:var(--muted)" id="esub"></span></h3>
      <div class="tw"><table><thead><tr><th>Source → Target</th><th class="n">Count</th><th class="n">P(B|A)</th><th class="n">Median Δt</th></tr></thead><tbody id="ebody"></tbody></table></div>
    </div>
    <div class="panel">
      <h3>Self-Loops · Reciprocal Edges · Unused · Variants</h3>
      <div style="margin-bottom:8px"><div class="lbl" style="margin-bottom:3px">Self-Loops &amp; Reciprocal Transitions</div><div id="lbox"></div></div>
      <div style="margin-bottom:8px"><div class="lbl" style="margin-bottom:3px">Zero-Trigger Activities</div><div id="zbox"></div></div>
      <div><div class="lbl" style="margin-bottom:3px">Top Trace Variants</div><div id="vbox"></div></div>
    </div>
  </div>
</div>
<script id="vlv-dfg-data" type="application/json">__VLV_DFG_JSON__</script>
<script>
const DATA = JSON.parse(document.getElementById("vlv-dfg-data").textContent);
const META = Object.assign(Object.create(null), {
  __START__:{l:"START",s:"▶",g:"term"}, __END__:{l:"END",s:"■",g:"term"},
  run_initialized:{l:"init",s:"init",g:"init"}, resource_policy_set:{l:"res.set",s:"r.set",g:"res"},
  node_spawned:{l:"spawn",s:"spawn",g:"core"}, resource_acquired:{l:"res.acquire",s:"acq",g:"res"},
  node_resumed:{l:"resume",s:"resm",g:"core"}, note_added:{l:"note add",s:"note",g:"collab"},
  ask_created:{l:"ask",s:"ask",g:"collab"}, ask_answered:{l:"answer",s:"ans",g:"collab"},
  contract_amended:{l:"amend",s:"amnd",g:"collab"}, dependencies_amended:{l:"amend dep",s:"adep",g:"collab"},
  resource_released:{l:"res.release",s:"rel",g:"res"}, report_done:{l:"report:done",s:"done",g:"done"},
  report_failed:{l:"report:failed",s:"r.fail",g:"fail"}, node_failed:{l:"fail",s:"fail",g:"fail"},
  node_retried:{l:"retry",s:"retry",g:"fail"}, node_cancelled:{l:"cancel",s:"cncl",g:"fail"},
  resource_cooldown:{l:"res.cooldown",s:"cool",g:"res"}, resource_recovered:{l:"res.recover",s:"rec",g:"res"},
});
const BASE_POS = Object.assign(Object.create(null), {
  __START__:[336,22], run_initialized:[78,40], resource_policy_set:[194,40], contract_amended:[106,114],
  node_spawned:[336,98], resource_acquired:[518,98], note_added:[148,206], node_resumed:[336,202],
  node_failed:[634,170], node_retried:[634,248], ask_created:[78,298], ask_answered:[194,298],
  resource_released:[518,302], node_cancelled:[104,376], report_failed:[280,376], report_done:[446,376],
  __END__:[336,430], dependencies_amended:[78,162], resource_cooldown:[634,98], resource_recovered:[634,302],
});
const metaOf = id => META[id] || { l: id, s: id, g: "core" };
const NW = 104, NH = 34;
const cohortKeys = Object.keys(DATA.cohorts);
const state = { persp: "node", cohort: cohortKeys[0], metric: "freq", thresh: 1 };

const cSeg = document.getElementById("c-seg");
cohortKeys.forEach((k, i) => {
  const b = document.createElement("button");
  b.dataset.v = k;
  const sc = DATA.cohorts[k].node.source_count;
  b.textContent = `${k} (${sc})`;
  if (i === 0) b.className = "active";
  cSeg.appendChild(b);
});

const fmtDur = s => s < 0.05 ? "0s" : s < 60 ? s.toFixed(1) + "s" : s < 3600 ? (s / 60).toFixed(1) + "m" : (s / 3600).toFixed(1) + "h";
const esc = s => String(s).replace(/[&<>"']/g, c => ({"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;","'":"&#39;"}[c]));
const gCol = g => g === "res" ? "var(--c2)" : g === "collab" ? "var(--warn)" : g === "fail" ? "var(--danger)" : g === "done" ? "var(--ok)" : g === "init" ? "var(--c4)" : "var(--c1)";
const eCol = (e, m, maxM) => {
  if (m === "perf") { const r = maxM > 0 ? Math.log1p(e.median_s) / Math.log1p(maxM) : 0; return r > 0.72 ? "var(--danger)" : r > 0.42 ? "var(--warn)" : "var(--c1)"; }
  if (e.source === e.target) return "var(--warn)";
  if (e.target.includes("fail") || e.target === "node_cancelled" || e.target === "node_retried" || e.source === "node_retried") return "var(--danger)";
  if (e.source.startsWith("resource_") || e.target.startsWith("resource_")) return "var(--c2)";
  if (e.source === "note_added" || e.target === "note_added" || e.source.startsWith("ask_") || e.target.startsWith("ask_")) return "var(--warn)";
  return "var(--c1)";
};

function render() {
  const dfg = DATA.cohorts[state.cohort][state.persp];
  const nmap = Object.create(null);
  dfg.nodes.forEach(n => { nmap[n.id] = n; });
  const active = dfg.nodes.filter(n => n.count > 0);
  const POS = Object.assign(Object.create(null), BASE_POS);
  let extraIdx = 0;
  for (const n of active) {
    if (!POS[n.id]) {
      const col = extraIdx % 5;
      const row = Math.floor(extraIdx / 5);
      POS[n.id] = [96 + col * 128, 476 + row * 48];
      extraIdx += 1;
    }
  }
  const viewH = extraIdx > 0 ? 476 + Math.ceil(extraIdx / 5) * 48 : 450;
  const maxE = dfg.edges.length ? dfg.edges[0].count : 1;
  const minC = state.thresh === 0 ? 1 : Math.max(1, Math.ceil(maxE * state.thresh / 100));
  const vis = dfg.edges.filter(e => e.count >= minC && POS[e.source] && POS[e.target]);

  document.getElementById("k-ev").textContent = dfg.event_count.toLocaleString();
  document.getElementById("k-src").textContent = `${dfg.source_count} source(s)`;
  document.getElementById("k-cs").textContent = `${dfg.case_count.toLocaleString()} / ${dfg.median_case_len}`;
  document.getElementById("k-ps").textContent = `Case = ${state.persp}`;
  document.getElementById("k-ac").textContent = `${active.length} / ${dfg.nodes.length}`;
  document.getElementById("k-zr").textContent = `${dfg.zero_activities.length} unused`;
  document.getElementById("k-ed").textContent = `${vis.length} / ${dfg.edges.length}`;
  document.getElementById("k-tv").textContent = dfg.top_variants[0] ? `Top1 variant ${dfg.top_variants[0].pct}%` : "—";
  document.getElementById("ctitle").textContent = `Directly-Follows Graph (DFG) · ${state.persp} · ${state.cohort}`;

  const svg = document.getElementById("svg"), ns = "http://www.w3.org/2000/svg";
  svg.setAttribute("viewBox", `0 0 704 ${viewH}`);
  svg.innerHTML = "";
  const defs = document.createElementNS(ns, "defs");
  for (const [id, col] of [["mb","var(--c1)"],["mg","var(--c2)"],["mw","var(--warn)"],["mr","var(--danger)"],["mm","var(--muted)"]]) {
    const mk = document.createElementNS(ns, "marker");
    mk.setAttribute("id", id); mk.setAttribute("viewBox", "0 0 10 10"); mk.setAttribute("refX", "8.5"); mk.setAttribute("refY", "5");
    mk.setAttribute("markerWidth", "5.5"); mk.setAttribute("markerHeight", "5.5"); mk.setAttribute("orient", "auto-start-reverse");
    const p = document.createElementNS(ns, "path"); p.setAttribute("d", "M 0 1.2 L 9 5 L 0 8.8 z"); p.setAttribute("fill", col);
    mk.appendChild(p); defs.appendChild(mk);
  }
  svg.appendChild(defs);
  const mkOf = c => c.includes("--c2") ? "url(#mg)" : c.includes("--warn") ? "url(#mw)" : c.includes("--danger") ? "url(#mr)" : c.includes("--muted") ? "url(#mm)" : "url(#mb)";
  const el = document.createElementNS(ns, "g"), ll = document.createElementNS(ns, "g"), nl = document.createElementNS(ns, "g");
  svg.appendChild(el); svg.appendChild(ll); svg.appendChild(nl);

  const anchor = (id, tx, ty) => {
    const [cx, cy] = POS[id], dx = tx - cx, dy = ty - cy;
    if (id === "__START__" || id === "__END__") { const d = Math.hypot(dx, dy) || 1; return [cx + dx / d * 13, cy + dy / d * 13]; }
    const t = Math.min(dx ? (NW / 2 + 2) / Math.abs(dx) : 1e9, dy ? (NH / 2 + 2) / Math.abs(dy) : 1e9);
    return [cx + dx * t, cy + dy * t];
  };

  const minT = Math.max(1, Math.ceil(dfg.case_count * 0.02));
  const conn = new Set();
  for (const se of dfg.start_edges) {
    if (se.count < minT || !POS[se.target]) continue;
    conn.add(se.target);
    const [x1, y1] = anchor("__START__", ...POS[se.target]), [x2, y2] = anchor(se.target, ...POS.__START__);
    const p = document.createElementNS(ns, "path");
    p.setAttribute("d", `M ${x1} ${y1} Q ${(x1+x2)/2} ${y1+12} ${x2} ${y2}`); p.setAttribute("fill", "none");
    p.setAttribute("stroke", "var(--muted)"); p.setAttribute("stroke-opacity", "0.45"); p.setAttribute("stroke-dasharray", "3 3");
    p.setAttribute("stroke-width", (1 + 2.2 * se.count / Math.max(1, dfg.case_count)).toFixed(1));
    p.setAttribute("marker-end", "url(#mm)"); p.classList.add("se"); p.dataset.s = "__START__"; p.dataset.t = se.target;
    el.appendChild(p);
  }
  for (const ee of dfg.end_edges) {
    if (ee.count < minT || !POS[ee.source]) continue;
    conn.add(ee.source);
    const [x1, y1] = anchor(ee.source, ...POS.__END__), [x2, y2] = anchor("__END__", ...POS[ee.source]);
    const p = document.createElementNS(ns, "path");
    p.setAttribute("d", `M ${x1} ${y1} Q ${(x1+x2)/2} ${y2-12} ${x2} ${y2}`); p.setAttribute("fill", "none");
    p.setAttribute("stroke", "var(--muted)"); p.setAttribute("stroke-opacity", "0.45"); p.setAttribute("stroke-dasharray", "3 3");
    p.setAttribute("stroke-width", (1 + 2.2 * ee.count / Math.max(1, dfg.case_count)).toFixed(1));
    p.setAttribute("marker-end", "url(#mm)"); p.classList.add("se"); p.dataset.s = ee.source; p.dataset.t = "__END__";
    el.appendChild(p);
  }

  const eset = new Set(vis.map(e => `${e.source}|${e.target}`)), maxM = Math.max(1, ...vis.map(e => e.median_s)), placed = [];
  vis.forEach((e, i) => {
    conn.add(e.source); conn.add(e.target);
    const col = eCol(e, state.metric, maxM), wn = Math.log1p(e.count) / Math.log1p(maxE);
    const g = document.createElementNS(ns, "g"); g.classList.add("se"); g.dataset.s = e.source; g.dataset.t = e.target;
    let dStr, lx, ly;
    if (e.source === e.target) {
      const [cx, cy] = POS[e.source], side = cx < 300 ? -1 : 1;
      dStr = `M ${cx+side*(NW/2-8)} ${cy-NH/2} C ${cx+side*(NW/2+26)} ${cy-NH/2-22}, ${cx+side*(NW/2+34)} ${cy+6}, ${cx+side*(NW/2+1)} ${cy+4}`;
      lx = cx + side * (NW / 2 + 30); ly = cy - 12;
    } else {
      const [x1c, y1c] = POS[e.source], [x2c, y2c] = POS[e.target], dx = x2c - x1c, dy = y2c - y1c, dist = Math.hypot(dx, dy) || 1;
      const bend = eset.has(`${e.target}|${e.source}`) ? 24 : (Math.abs(dy) < 10 ? -18 : (dist > 260 ? 22 : 8));
      const cpx = (x1c + x2c) / 2 - dy / dist * bend, cpy = (y1c + y2c) / 2 + dx / dist * bend;
      const [sx, sy] = anchor(e.source, cpx, cpy), [ex, ey] = anchor(e.target, cpx, cpy);
      dStr = `M ${sx.toFixed(1)} ${sy.toFixed(1)} Q ${cpx.toFixed(1)} ${cpy.toFixed(1)} ${ex.toFixed(1)} ${ey.toFixed(1)}`;
      lx = 0.25 * sx + 0.5 * cpx + 0.25 * ex; ly = 0.25 * sy + 0.5 * cpy + 0.25 * ey;
    }
    const p = document.createElementNS(ns, "path");
    p.setAttribute("d", dStr); p.setAttribute("fill", "none"); p.setAttribute("stroke", col);
    p.setAttribute("stroke-width", (1.2 + 4.4 * wn).toFixed(1)); p.setAttribute("stroke-opacity", (0.35 + 0.6 * wn).toFixed(2));
    p.setAttribute("marker-end", mkOf(col)); g.appendChild(p);
    const hit = document.createElementNS(ns, "path"); hit.setAttribute("d", dStr); hit.setAttribute("fill", "none"); hit.setAttribute("stroke", "transparent"); hit.setAttribute("stroke-width", "12"); g.appendChild(hit);
    g.addEventListener("mouseenter", () => { hlEdge(e); inspEdge(e); }); g.addEventListener("mouseleave", clrHl);
    el.appendChild(g);

    if ((i < 11 || e.count >= maxE * 0.08) && !placed.some(([px, py]) => Math.abs(px - lx) < 42 && Math.abs(py - ly) < 15)) {
      placed.push([lx, ly]);
      const txt = state.metric === "freq" ? `${e.count} (${Math.round(e.prob * 100)}%)` : fmtDur(e.median_s);
      const w = txt.length * 5.6 + 10, lg = document.createElementNS(ns, "g");
      lg.classList.add("se"); lg.dataset.s = e.source; lg.dataset.t = e.target;
      const r = document.createElementNS(ns, "rect");
      r.setAttribute("x", (lx - w / 2).toFixed(1)); r.setAttribute("y", (ly - 8).toFixed(1)); r.setAttribute("width", w.toFixed(1)); r.setAttribute("height", "15"); r.setAttribute("rx", "4");
      r.setAttribute("fill", "var(--bg)"); r.setAttribute("stroke", col); r.setAttribute("stroke-opacity", "0.55"); r.setAttribute("stroke-width", "0.9");
      const t = document.createElementNS(ns, "text");
      t.setAttribute("x", lx.toFixed(1)); t.setAttribute("y", (ly + 3).toFixed(1)); t.setAttribute("text-anchor", "middle");
      t.setAttribute("font-size", "9.5"); t.setAttribute("font-family", "var(--font-mono)"); t.setAttribute("font-weight", "600"); t.setAttribute("fill", "var(--fg)");
      t.textContent = txt; lg.appendChild(r); lg.appendChild(t);
      lg.addEventListener("mouseenter", () => { hlEdge(e); inspEdge(e); }); lg.addEventListener("mouseleave", clrHl);
      ll.appendChild(lg);
    }
  });

  for (const tid of ["__START__", "__END__"]) {
    const [cx, cy] = POS[tid], g = document.createElementNS(ns, "g"); g.classList.add("sn"); g.dataset.id = tid;
    const c = document.createElementNS(ns, "circle"); c.setAttribute("cx", cx); c.setAttribute("cy", cy); c.setAttribute("r", "12");
    c.setAttribute("fill", tid === "__START__" ? "var(--ok)" : "var(--fg)"); c.setAttribute("fill-opacity", "0.18");
    c.setAttribute("stroke", tid === "__START__" ? "var(--ok)" : "var(--fg)"); c.setAttribute("stroke-width", "1.6");
    const t = document.createElementNS(ns, "text"); t.setAttribute("x", cx); t.setAttribute("y", cy + 3.5); t.setAttribute("text-anchor", "middle");
    t.setAttribute("font-size", "10"); t.setAttribute("font-weight", "700"); t.setAttribute("fill", "var(--fg)");
    t.textContent = tid === "__START__" ? "▶" : "■"; g.appendChild(c); g.appendChild(t); nl.appendChild(g);
  }

  const maxA = Math.max(1, ...active.map(n => n.count));
  for (const id of Object.keys(POS)) {
    if (id === "__START__" || id === "__END__") continue;
    const n = nmap[id]; if (!n || n.count === 0) continue;
    const [cx, cy] = POS[id], m = metaOf(id), col = gCol(m.g), inten = Math.log1p(n.count) / Math.log1p(maxA);
    const g = document.createElementNS(ns, "g"); g.classList.add("sn"); g.dataset.id = id;
    const r = document.createElementNS(ns, "rect");
    r.setAttribute("x", cx - NW / 2); r.setAttribute("y", cy - NH / 2); r.setAttribute("width", NW); r.setAttribute("height", NH); r.setAttribute("rx", "7");
    r.setAttribute("fill", "var(--bg)"); r.setAttribute("stroke", col); r.setAttribute("stroke-width", (1.2 + 1.4 * inten).toFixed(1));
    if (!conn.has(id)) { r.setAttribute("stroke-dasharray", "3 2"); g.setAttribute("opacity", "0.45"); }
    const bar = document.createElementNS(ns, "rect");
    bar.setAttribute("x", cx - NW / 2 + 1); bar.setAttribute("y", cy - NH / 2 + 1); bar.setAttribute("width", "4"); bar.setAttribute("height", NH - 2); bar.setAttribute("rx", "2");
    bar.setAttribute("fill", col); bar.setAttribute("fill-opacity", (0.28 + 0.72 * inten).toFixed(2));
    const t1 = document.createElementNS(ns, "text"); t1.setAttribute("x", cx + 2); t1.setAttribute("y", cy - 2); t1.setAttribute("text-anchor", "middle"); t1.setAttribute("font-size", "11"); t1.setAttribute("font-weight", "700"); t1.setAttribute("fill", "var(--fg)"); t1.textContent = m.l;
    const t2 = document.createElementNS(ns, "text"); t2.setAttribute("x", cx + 2); t2.setAttribute("y", cy + 11); t2.setAttribute("text-anchor", "middle"); t2.setAttribute("font-size", "9.5"); t2.setAttribute("font-family", "var(--font-mono)"); t2.setAttribute("fill", "var(--muted)"); t2.textContent = `${n.count} · ${n.case_pct}%`;
    g.appendChild(r); g.appendChild(bar); g.appendChild(t1); g.appendChild(t2);
    g.addEventListener("mouseenter", () => { hlNode(id); inspNode(n, m); }); g.addEventListener("mouseleave", clrHl);
    nl.appendChild(g);
  }

  const tb = document.getElementById("ebody"); tb.innerHTML = "";
  document.getElementById("esub").textContent = `Top 10 / ${dfg.edges.length}`;
  dfg.edges.slice(0, 10).forEach(e => {
    const tr = document.createElement("tr"); tr.style.cursor = "pointer";
    tr.innerHTML = `<td class="mono">${esc(metaOf(e.source).l)} → ${esc(metaOf(e.target).l)}</td><td class="n">${e.count}</td><td class="n">${(e.prob*100).toFixed(1)}%</td><td class="n">${fmtDur(e.median_s)}</td>`;
    tr.addEventListener("mouseenter", () => { hlEdge(e); inspEdge(e); }); tr.addEventListener("mouseleave", clrHl);
    tb.appendChild(tr);
  });

  const lp = [];
  dfg.edges.filter(e => e.is_self_loop).slice(0, 4).forEach(e => lp.push(`<span class="pill l">${esc(metaOf(e.source).l)} ↻ ${e.count} (${Math.round(e.prob*100)}%)</span>`));
  (dfg.reciprocal_edges || []).slice(0, 4).forEach(c => lp.push(`<span class="pill">${esc(metaOf(c.a).l)} ↔ ${esc(metaOf(c.b).l)} (${c.ab}/${c.ba})</span>`));
  document.getElementById("lbox").innerHTML = lp.join("") || `<span class="mono" style="color:var(--muted)">None</span>`;
  document.getElementById("zbox").innerHTML = dfg.zero_activities.length ? dfg.zero_activities.map(z => `<span class="pill z">${esc(metaOf(z).l)}</span>`).join("") : `<span class="mono" style="color:var(--ok)">All triggered</span>`;
  document.getElementById("vbox").innerHTML = dfg.top_variants.slice(0, 4).map(v => {
    const sq = v.trace.map(a => metaOf(a).s);
    const txt = sq.length > 7 ? `${sq.slice(0, 5).join("→")}→…(${sq.length})→${sq[sq.length - 1]}` : sq.join("→");
    return `<div class="vr"><span class="p">${v.pct}%</span><span class="c">(${v.count})</span><span class="t" title="${esc(v.trace.join(" -> "))}">${esc(txt)}</span></div>`;
  }).join("");
}

function hlNode(id) {
  const c = new Set([id]);
  document.querySelectorAll(".se").forEach(el => { const m = el.dataset.s === id || el.dataset.t === id; el.classList.toggle("dim", !m); if (m) { c.add(el.dataset.s); c.add(el.dataset.t); } });
  document.querySelectorAll(".sn").forEach(el => el.classList.toggle("dim", !c.has(el.dataset.id)));
}
function hlEdge(e) {
  document.querySelectorAll(".se").forEach(el => el.classList.toggle("dim", !(el.dataset.s === e.source && el.dataset.t === e.target)));
  document.querySelectorAll(".sn").forEach(el => el.classList.toggle("dim", el.dataset.id !== e.source && el.dataset.id !== e.target));
}
function clrHl() {
  document.querySelectorAll(".dim").forEach(el => el.classList.remove("dim"));
  document.getElementById("insp").innerHTML = "<span>Hover any activity or edge for count, P(B|A), and median/P90 transition duration.</span>";
}
function inspNode(n, m) {
  document.getElementById("insp").innerHTML = `<span>Activity <strong>${esc(m.l)}</strong> (${esc(n.id)})</span><span>count <strong>${n.count}</strong> · cases <strong>${n.cases}</strong> (${n.case_pct}%) · start ${n.start_count} / end ${n.end_count}</span>`;
}
function inspEdge(e) {
  document.getElementById("insp").innerHTML = `<span>Edge <strong>${esc(metaOf(e.source).l)} → ${esc(metaOf(e.target).l)}</strong></span><span>count <strong>${e.count}</strong> · P(B|A)=<strong>${(e.prob*100).toFixed(1)}%</strong> · median <strong>${fmtDur(e.median_s)}</strong> · P90 <strong>${fmtDur(e.p90_s)}</strong></span>`;
}
function bindSeg(id, key) {
  const box = document.getElementById(id);
  box.querySelectorAll("button").forEach(b => b.addEventListener("click", () => {
    box.querySelectorAll("button").forEach(x => x.classList.remove("active"));
    b.classList.add("active"); state[key] = b.dataset.v; render();
  }));
}
bindSeg("p-seg", "persp"); bindSeg("c-seg", "cohort"); bindSeg("m-seg", "metric");
const th = document.getElementById("th");
th.addEventListener("input", () => { state.thresh = Number(th.value); document.getElementById("th-v").textContent = state.thresh === 0 ? "all" : `≥${state.thresh}%`; render(); });
render();
</script>
</body>
</html>
"""


def build_payload(records: list[dict], perspectives: tuple[str, ...]) -> dict:
    groups: dict[str, list[dict]] = {"all": records}
    v3 = [r for r in records if r["schema"] == 3]
    v4 = [r for r in records if r["schema"] == 4]
    if v3 and v4:
        groups["v3"] = v3
        groups["v4"] = v4

    return {
        "meta": {
            "source_count": len(records),
            "event_count": sum(len(r["events"]) for r in records),
            "node_count": sum(r["node_count"] for r in records),
            "v3_sources": len(v3),
            "v4_sources": len(v4),
            "sources": [
                {"path": r["path"], "kind": r["kind"], "schema": r["schema"], "events": len(r["events"])}
                for r in records
            ],
        },
        "cohorts": {
            name: {p: build_dfg(sub, p) for p in perspectives}
            for name, sub in groups.items()
        },
    }


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Aggregate explicitly selected Vill-V DBs (read-only) or `vlv trace` JSON snapshots into a Process Mining Directly-Follows Graph (DFG)."
    )
    parser.add_argument("inputs", nargs="+", type=Path, help="villv.db files or vlv trace JSON snapshots")
    parser.add_argument(
        "--perspective",
        choices=("node", "actor", "both"),
        default="both",
        help="Case grouping perspective for JSON output (default: both; --html always includes both)",
    )
    parser.add_argument(
        "--html",
        type=Path,
        default=None,
        help="Write a self-contained offline interactive DFG HTML file to a new path",
    )
    args = parser.parse_args()

    try:
        records = [load_input(p, idx) for idx, p in enumerate(args.inputs)]
    except (OSError, ValueError, sqlite3.Error, json.JSONDecodeError, KeyError) as exc:
        print(f"dfg.py error: {exc}", file=sys.stderr)
        return 1

    perspectives = ("node", "actor") if (args.html is not None or args.perspective == "both") else (args.perspective,)
    payload = build_payload(records, perspectives)

    if args.html is not None:
        html_doc = HTML_TEMPLATE.replace("__VLV_DFG_JSON__", escape_html_json(payload), 1)
        try:
            with args.html.open("x", encoding="utf-8") as fh:
                fh.write(html_doc)
        except FileExistsError:
            print(f"dfg.py error: HTML output path already exists: {args.html}", file=sys.stderr)
            return 1
        except OSError as exc:
            print(f"dfg.py error: failed to write {args.html}: {exc}", file=sys.stderr)
            return 1
        receipt = {
            "html_path": str(args.html),
            "meta": payload["meta"],
        }
        print(json.dumps(receipt, indent=2, ensure_ascii=False))
        return 0

    print(json.dumps(payload, indent=2, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
