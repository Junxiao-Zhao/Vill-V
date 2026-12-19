#!/usr/bin/env python3
"""Generate a self-contained static HTML trace report from a Vill-V SQLite database.

Zero external dependencies (Python 3 standard library only) and 100% schema-driven
(zero topic/content keyword matching):
  - Concurrency & wave pulse chart with responsive 1:1 SVG scaling
  - Automatic quiescent-gap detection & compression (default >30m zero-event gaps)
  - 3-way leaf compute attribution (first-pass done / partial re-slice / sunk)
  - Structural parent interventions & gates:
      1) Ancestor -> descendant notes (notes.author_node_id ancestor of notes.node_id)
      2) Contract amendments (events.event_type == 'contract_amended')
      3) Human gates (asks table)
      4) Explicit dependency edges (node_deps table)
  - Interactive Gantt timeline, node inspector, full notes & SQLite event stream
"""

import argparse
import json
import os
import sqlite3
import sys
from collections import defaultdict
from datetime import datetime, timedelta, timezone


def resolve_timezone(use_utc: bool, tz_offset_hours: float | None) -> tuple[timezone, int, str]:
    if use_utc:
        return timezone.utc, 0, "UTC"
    if tz_offset_hours is not None:
        sec = int(round(tz_offset_hours * 3600))
        tz = timezone(timedelta(seconds=sec))
        sign = "+" if sec >= 0 else "-"
        hh, rem = divmod(abs(sec), 3600)
        mm = rem // 60
        label = f"UTC{sign}{hh:02d}:{mm:02d}"
        return tz, sec, label
    local_dt = datetime.now().astimezone()
    tzinfo = local_dt.tzinfo or timezone.utc
    offset = local_dt.utcoffset() or timedelta(0)
    sec = int(offset.total_seconds())
    tz = timezone(offset)
    label = local_dt.tzname() or "UTC"
    return tz, sec, label


def parse_ts(iso_str: str) -> float:
    return datetime.fromisoformat(iso_str.replace("Z", "+00:00")).timestamp()


def fmt_ts(ts: float, tz: timezone, with_date: bool = False) -> str:
    dt = datetime.fromtimestamp(ts, tz)
    return dt.strftime("%m-%d %H:%M:%S" if with_date else "%H:%M:%S")


def fmt_full_ts(ts: float, tz: timezone, tz_label: str) -> str:
    return f"{datetime.fromtimestamp(ts, tz).strftime('%Y-%m-%d %H:%M:%S')} {tz_label}"


def detect_gaps(timestamps: list[float], run_start: float, threshold_sec: float, tz: timezone) -> list[dict]:
    """Find quiescent intervals > threshold_sec with zero DB events."""
    ts_sorted = sorted(set(timestamps))
    gaps = []
    for i in range(1, len(ts_sorted)):
        d = ts_sorted[i] - ts_sorted[i - 1]
        if d > threshold_sec:
            gaps.append({
                "s": round(ts_sorted[i - 1] - run_start, 2),
                "e": round(ts_sorted[i] - run_start, 2),
                "dur": round(d, 2),
                "s_str": fmt_ts(ts_sorted[i - 1], tz, with_date=True),
                "e_str": fmt_ts(ts_sorted[i], tz, with_date=True),
            })
    return gaps


def active_overlap(s: float, e: float, gaps: list[dict]) -> float:
    """Duration of [s, e] excluding any quiescent gap intervals."""
    if e <= s:
        return 0.0
    removed = 0.0
    for g in gaps:
        ov_s = max(s, g["s"])
        ov_e = min(e, g["e"])
        if ov_e > ov_s:
            removed += (ov_e - ov_s)
    return max(0.0, (e - s) - removed)


def resolve_db_path(raw_path: str) -> str:
    if os.path.isdir(raw_path):
        candidate = os.path.join(raw_path, "villv.db")
        if os.path.isfile(candidate):
            return candidate
    return raw_path


def extract_trace(
    db_path: str,
    run_id: str | None,
    gap_threshold_sec: float,
    tz: timezone,
    tz_offset_sec: int,
    tz_label: str,
) -> dict:
    con = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    con.row_factory = sqlite3.Row
    cur = con.cursor()

    if run_id:
        run_row = cur.execute("SELECT * FROM runs WHERE id = ?", (run_id,)).fetchone()
        if not run_row:
            con.close()
            raise SystemExit(f"Error: run_id '{run_id}' not found in {db_path}")
    else:
        run_row = cur.execute("SELECT * FROM runs ORDER BY created_at DESC LIMIT 1").fetchone()
        if not run_row:
            con.close()
            raise SystemExit(f"Error: no runs found in {db_path}")

    run = dict(run_row)
    rid = run["id"]
    raw_nodes = [dict(r) for r in cur.execute("SELECT * FROM nodes WHERE run_id = ? ORDER BY created_at, id", (rid,))]
    raw_events = [dict(r) for r in cur.execute("SELECT * FROM events WHERE run_id = ? ORDER BY seq", (rid,))]
    raw_notes = [dict(r) for r in cur.execute("SELECT * FROM notes WHERE run_id = ? ORDER BY created_at, id", (rid,))]
    raw_asks = [dict(r) for r in cur.execute("SELECT * FROM asks WHERE run_id = ? ORDER BY created_at, id", (rid,))]
    node_ids_set = {n["id"] for n in raw_nodes}
    raw_deps = [
        dict(r)
        for r in cur.execute("SELECT * FROM node_deps ORDER BY node_id, depends_on_node_id")
        if r["node_id"] in node_ids_set
    ]
    con.close()

    run_start = parse_ts(run["created_at"])
    ev_timestamps = [run_start] + [parse_ts(e["created_at"]) for e in raw_events]
    all_ts = list(ev_timestamps)
    for n in raw_nodes:
        all_ts.append(parse_ts(n["updated_at"]))
    for a in raw_asks:
        all_ts.append(parse_ts(a["created_at"]))
        if a["answered_at"]:
            all_ts.append(parse_ts(a["answered_at"]))
    run_end = max(all_ts)
    wall_sec = max(1.0, run_end - run_start)
    multi_day = datetime.fromtimestamp(run_start, tz).date() != datetime.fromtimestamp(run_end, tz).date()

    gaps = detect_gaps(ev_timestamps, run_start, gap_threshold_sec, tz)
    gap_total_sec = sum(g["dur"] for g in gaps)
    active_wall_sec = max(1.0, wall_sec - gap_total_sec)

    node_map = {n["id"]: n for n in raw_nodes}

    def tree_relation(actor_id: str, target_id: str) -> tuple[str, int]:
        """Pure tree ancestry relation between two node IDs."""
        if not actor_id or not target_id:
            return ("unknown", 0)
        if actor_id == target_id:
            return ("self", 0)
        cur_id = node_map.get(target_id, {}).get("parent_id")
        hops = 1
        while cur_id:
            if cur_id == actor_id:
                return ("ancestor", hops)
            cur_id = node_map.get(cur_id, {}).get("parent_id")
            hops += 1
        cur_id = node_map.get(actor_id, {}).get("parent_id")
        hops = 1
        while cur_id:
            if cur_id == target_id:
                return ("descendant", hops)
            cur_id = node_map.get(cur_id, {}).get("parent_id")
            hops += 1
        return ("lateral", 0)

    intervals_by_node = defaultdict(list)
    open_att = {}
    compact_events = []
    amends_out = []

    for ev in raw_events:
        nid = ev["node_id"] or ""
        actor = ev["actor_node_id"] or ""
        et = ev["event_type"]
        ts = parse_ts(ev["created_at"])
        rel = round(ts - run_start, 2)
        data = json.loads(ev["data_json"]) if ev["data_json"] else {}

        detail = ""
        if et == "node_resumed":
            att = data.get("attempt", 1)
            open_att[nid] = (ts, att)
            detail = f"attempt={att} cv={data.get('contract_version', 1)}"
        elif et in ("node_reported", "node_failed", "node_cancelled"):
            outcome = et
            has_outs = False
            if et == "node_reported":
                rep = data.get("report") or {}
                rstat = rep.get("status", "unknown")
                outcome = f"report_{rstat}"
                has_outs = bool(rep.get("outputs"))
                summ = (rep.get("summary") or "").replace("\n", " ")[:140]
                detail = f"att={data.get('attempt')} status={rstat}: {summ}"
            elif et == "node_failed":
                reason = (data.get("reason") or "").replace("\n", " ")[:140]
                detail = f"att={data.get('attempt')} reason={reason}"
            else:
                reason = (data.get("reason") or "").replace("\n", " ")[:120]
                detail = f"cancelled{(': ' + reason) if reason else ''}"
            if nid in open_att:
                st, att = open_att.pop(nid)
                s_rel = round(st - run_start, 2)
                e_rel = round(ts - run_start, 2)
                intervals_by_node[nid].append({
                    "attempt": att,
                    "s": s_rel,
                    "e": e_rel,
                    "dur": round(active_overlap(s_rel, e_rel, gaps), 2),
                    "raw_dur": round(max(0.0, e_rel - s_rel), 2),
                    "outcome": outcome,
                    "has_outs": has_outs,
                })
        elif et == "node_spawned":
            goal = ((data.get("contract") or {}).get("goal") or "").replace("\n", " ")[:120]
            detail = goal
        elif et == "node_retried":
            detail = f"attempt={data.get('attempt')} retry={data.get('retry_count')}"
        elif et == "note_added":
            detail = f"{data.get('note_id')} [{data.get('scope')}] topic={data.get('topic')}"
        elif et == "contract_amended":
            rel_kind, hops = tree_relation(actor, nid)
            cv = data.get("contract_version")
            add_after = data.get("add_after") or []
            drop_after = data.get("drop_after") or []
            c_obj = data.get("contract") or {}
            scope_txt = c_obj.get("scope") or ""
            acc_txt = c_obj.get("acceptance") or ""
            detail = f"cv={cv} +{len(add_after)}/-{len(drop_after)} deps · {(scope_txt or acc_txt)[:100]}"
            amends_out.append({
                "seq": ev["seq"],
                "t": rel,
                "ts_str": fmt_ts(ts, tz, with_date=multi_day),
                "actor": actor,
                "nid": nid,
                "rel": rel_kind,
                "hops": hops,
                "cv": cv,
                "add_after": add_after,
                "drop_after": drop_after,
                "scope": scope_txt,
                "acceptance": acc_txt,
            })
        elif et in ("ask_created", "ask_answered"):
            detail = f"{data.get('ask_id', '')} {(data.get('question') or data.get('answer_text') or '')[:110]}"
        elif et == "run_initialized":
            detail = f"root={data.get('root_node_id', run['root_node_id'])} max_depth={run.get('max_depth')}"
        else:
            detail = json.dumps(data, ensure_ascii=False)[:120]

        compact_events.append([ev["seq"], rel, et, nid, actor, detail])

    for nid, (st, att) in open_att.items():
        s_rel = round(st - run_start, 2)
        e_rel = round(run_end - run_start, 2)
        intervals_by_node[nid].append({
            "attempt": att,
            "s": s_rel,
            "e": e_rel,
            "dur": round(active_overlap(s_rel, e_rel, gaps), 2),
            "raw_dur": round(max(0.0, e_rel - s_rel), 2),
            "outcome": "open",
            "has_outs": False,
        })

    # Notes with pure structural topology classification (zero keyword matching)
    notes_out = []
    ancestor_notes_out = []
    self_subtree_notes_by_node = defaultdict(list)

    for nt in raw_notes:
        ts = parse_ts(nt["created_at"])
        rel = round(ts - run_start, 2)
        rel_kind, hops = tree_relation(nt["author_node_id"], nt["node_id"])
        item = {
            "id": nt["id"],
            "nid": nt["node_id"],
            "author": nt["author_node_id"],
            "scope": nt["scope"],
            "topic": nt["topic"] or "(untitled)",
            "sup": nt["supersedes_note_id"],
            "rel": rel_kind,
            "hops": hops,
            "t": rel,
            "ts_str": fmt_ts(ts, tz, with_date=multi_day),
            "body": nt["content"],
        }
        notes_out.append(item)

        if rel_kind == "self" and nt["scope"] == "subtree":
            self_subtree_notes_by_node[nt["node_id"]].append(item)
        elif rel_kind == "ancestor":
            prev_list = self_subtree_notes_by_node.get(nt["node_id"]) or []
            prev = prev_list[-1] if prev_list else None
            delta_s = round(active_overlap(prev["t"], rel, gaps), 1) if prev else None
            ancestor_notes_out.append({
                "note_id": item["id"],
                "t": rel,
                "ts_str": item["ts_str"],
                "author": item["author"],
                "nid": item["nid"],
                "hops": hops,
                "scope": item["scope"],
                "topic": item["topic"],
                "body": item["body"],
                "prev_note_id": prev["id"] if prev else None,
                "prev_topic": prev["topic"] if prev else None,
                "prev_ts_str": prev["ts_str"] if prev else None,
                "prev_body": prev["body"] if prev else None,
                "delta_s": delta_s,
            })

    # Human gates (asks table)
    asks_out = []
    ask_wait_total_s = 0.0
    for a in raw_asks:
        ct = parse_ts(a["created_at"])
        c_rel = round(ct - run_start, 2)
        if a["answered_at"]:
            at = parse_ts(a["answered_at"])
            a_rel = round(at - run_start, 2)
            wait_s = round(active_overlap(c_rel, a_rel, gaps), 1)
            ask_wait_total_s += wait_s
        else:
            a_rel = None
            wait_s = round(active_overlap(c_rel, wall_sec, gaps), 1)
        asks_out.append({
            "id": a["id"],
            "nid": a["node_id"],
            "att": a["attempt"],
            "status": a["status"],
            "t": c_rel,
            "end_t": a_rel,
            "created_str": fmt_ts(ct, tz, with_date=multi_day),
            "answered_str": fmt_ts(parse_ts(a["answered_at"]), tz, with_date=multi_day) if a["answered_at"] else None,
            "wait_s": wait_s,
            "question": a["question"],
            "answer": a["answer_text"] or "",
            "selected": a["selected_option"] or "",
        })

    # Explicit dependencies (node_deps table)
    deps_out = [{"from": d["depends_on_node_id"], "to": d["node_id"]} for d in raw_deps]
    deps_by_node = defaultdict(list)
    for d in deps_out:
        deps_by_node[d["to"]].append(d["from"])

    # Assign wave index per parent (gap > 120s between consecutive spawns starts a new wave)
    children_by_parent = defaultdict(list)
    for n in raw_nodes:
        if n["parent_id"]:
            children_by_parent[n["parent_id"]].append(n)

    wave_by_node = {}
    lead_waves = {}
    for pid, kids in children_by_parent.items():
        kids_sorted = sorted(kids, key=lambda x: (parse_ts(x["created_at"]), x["id"]))
        waves = []
        for k in kids_sorted:
            t = parse_ts(k["created_at"])
            if not waves or t - waves[-1]["last_t"] > 120:
                waves.append({"idx": len(waves) + 1, "start_t": t, "last_t": t, "count": 1})
            else:
                waves[-1]["last_t"] = t
                waves[-1]["count"] += 1
            wave_by_node[k["id"]] = len(waves)
        lead_waves[pid] = [
            {"wave": w["idx"], "count": w["count"], "rel_s": round(w["start_t"] - run_start, 1)}
            for w in waves
        ]

    # Top-level leads (depth == 1)
    leads = [n for n in raw_nodes if n["depth"] == 1]
    leads.sort(key=lambda x: (int(x["id"][1:]) if x["id"][1:].isdigit() else 999999, x["id"]))
    lead_ids = [l["id"] for l in leads]

    def top_lead(nid: str) -> str:
        cur_id = nid
        while cur_id and node_map[cur_id]["depth"] > 1:
            cur_id = node_map[cur_id]["parent_id"]
        return cur_id if cur_id in lead_ids else "root"

    # Build node summaries & 3-way leaf compute attribution
    nodes_out = []
    prod_sec = 0.0
    partial_sec = 0.0
    sunk_sec = 0.0
    lead_stats = {}
    for lid in lead_ids:
        ln = node_map[lid]
        lc = json.loads(ln["contract_json"])
        ls_rel = round(parse_ts(ln["created_at"]) - run_start, 2)
        le_rel = round(parse_ts(ln["updated_at"]) - run_start, 2)
        lead_stats[lid] = {
            "id": lid,
            "key": ln["idempotency_key"] or lid,
            "goal": lc.get("goal", ""),
            "status": ln["status"],
            "cv": ln["contract_version"],
            "start_s": ls_rel,
            "end_s": le_rel,
            "wall_s": round(active_overlap(ls_rel, le_rel, gaps), 2),
            "total_leaves": 0,
            "done": 0,
            "active": 0,
            "cancelled": 0,
            "failed": 0,
            "retries": 0,
            "ext_notes": 0,
            "amends": 0,
            "prod_s": 0.0,
            "partial_s": 0.0,
            "sunk_s": 0.0,
            "waves": lead_waves.get(lid, []),
        }

    for an in ancestor_notes_out:
        lid = top_lead(an["nid"])
        if lid in lead_stats:
            lead_stats[lid]["ext_notes"] += 1
    for am in amends_out:
        lid = top_lead(am["nid"])
        if lid in lead_stats:
            lead_stats[lid]["amends"] += 1

    # Leaf compute uses depth >= 2 when hierarchy has depth >= 2, else depth == 1
    max_observed_depth = max((n["depth"] for n in raw_nodes), default=0)
    leaf_depth_min = 2 if max_observed_depth >= 2 else 1

    leaf_intervals_for_conc = []
    for n in raw_nodes:
        nid = n["id"]
        c = json.loads(n["contract_json"])
        lr = json.loads(n["last_report_json"]) if n["last_report_json"] else None
        ivs = intervals_by_node.get(nid, [])
        spawn_rel = round(parse_ts(n["created_at"]) - run_start, 2)
        end_rel = round(parse_ts(n["updated_at"]) - run_start, 2)
        run_dur = round(sum(iv["dur"] for iv in ivs), 2)
        wait_dur = round(active_overlap(spawn_rel, ivs[0]["s"], gaps), 2) if ivs else 0.0
        lid = top_lead(nid)

        if n["depth"] >= leaf_depth_min:
            if lid in lead_stats and n["depth"] >= 2:
                ls = lead_stats[lid]
                ls["total_leaves"] += 1
                ls["retries"] += int(n["retry_count"] or 0)
                if n["status"] == "done":
                    ls["done"] += 1
                elif n["status"] == "active":
                    ls["active"] += 1
                elif n["status"] == "cancelled":
                    ls["cancelled"] += 1
                elif n["status"] == "failed":
                    ls["failed"] += 1
            for iv in ivs:
                leaf_intervals_for_conc.append((lid, iv["s"], iv["e"]))
                is_prod = (n["status"] == "done" and iv["outcome"] == "report_done")
                is_partial = (iv["outcome"] == "report_failed" and iv.get("has_outs"))
                if is_prod:
                    prod_sec += iv["dur"]
                    if lid in lead_stats:
                        lead_stats[lid]["prod_s"] += iv["dur"]
                elif is_partial:
                    partial_sec += iv["dur"]
                    if lid in lead_stats:
                        lead_stats[lid]["partial_s"] += iv["dur"]
                else:
                    sunk_sec += iv["dur"]
                    if lid in lead_stats:
                        lead_stats[lid]["sunk_s"] += iv["dur"]

        nodes_out.append({
            "id": nid,
            "pid": n["parent_id"],
            "lead": lid,
            "d": n["depth"],
            "w": wave_by_node.get(nid, 0),
            "st": n["status"],
            "att": n["attempt"],
            "ret": n["retry_count"],
            "cv": n["contract_version"],
            "key": n["idempotency_key"] or "",
            "goal": c.get("goal", ""),
            "sp": spawn_rel,
            "en": end_rel,
            "wait": wait_dur,
            "dur": run_dur,
            "ivs": ivs,
            "deps": deps_by_node.get(nid, []),
            "rstat": (lr or {}).get("status", ""),
            "sum": (lr or {}).get("summary", ""),
            "outs": (lr or {}).get("outputs") or [],
        })

    # Sample concurrency across active segments (excluding quiescent gaps)
    segs = []
    cur_s = 0.0
    for g in gaps:
        if g["s"] > cur_s:
            segs.append((cur_s, g["s"]))
        cur_s = g["e"]
    if wall_sec > cur_s:
        segs.append((cur_s, wall_sec))

    conc_series = []
    step = max(10, int(round(active_wall_sec / 240)))
    for seg_s, seg_e in segs:
        t = seg_s
        while t <= seg_e:
            counts = {lid: 0 for lid in lead_ids}
            tot = 0
            for lid, s, e in leaf_intervals_for_conc:
                if s <= t < e:
                    if lid in counts:
                        counts[lid] += 1
                    tot += 1
            conc_series.append({"t": round(t, 1), "tot": tot, "by": [counts[lid] for lid in lead_ids]})
            if t == seg_e:
                break
            t = min(seg_e, t + step)

    def in_gap(t_val: float) -> bool:
        return any(g["s"] < t_val < g["e"] for g in gaps)

    sweep = []
    for _, s, e in leaf_intervals_for_conc:
        sweep.append((s, 1))
        sweep.append((e, -1))
    sweep.sort()
    cur_c = 0
    peak_c = 0
    peak_t = 0.0
    for t_val, delta in sweep:
        cur_c += delta
        if cur_c > peak_c and not in_gap(t_val):
            peak_c = cur_c
            peak_t = t_val

    status_counts = defaultdict(int)
    for n in raw_nodes:
        status_counts[n["status"]] += 1

    root_node = node_map[run["root_node_id"]]
    root_contract = json.loads(root_node["contract_json"])
    root_report = json.loads(root_node["last_report_json"]) if root_node["last_report_json"] else {}

    for ls in lead_stats.values():
        ls["prod_s"] = round(ls["prod_s"], 1)
        ls["partial_s"] = round(ls["partial_s"], 1)
        ls["sunk_s"] = round(ls["sunk_s"], 1)

    return {
        "meta": {
            "db_path": db_path,
            "run_id": rid,
            "root_id": run["root_node_id"],
            "root_status": root_node["status"],
            "goal": root_contract.get("goal", ""),
            "root_summary": root_report.get("summary", ""),
            "workspace": run["workspace"],
            "max_depth": run["max_depth"],
            "tz_offset_sec": tz_offset_sec,
            "tz_label": tz_label,
            "start_ts": run_start,
            "end_ts": run_end,
            "start_str": fmt_full_ts(run_start, tz, tz_label),
            "end_str": fmt_full_ts(run_end, tz, tz_label),
            "multi_day": multi_day,
            "wall_s": round(wall_sec, 1),
            "active_wall_s": round(active_wall_sec, 1),
            "gap_total_s": round(gap_total_sec, 1),
            "total_nodes": len(raw_nodes),
            "total_leaves": sum(1 for n in raw_nodes if n["depth"] >= leaf_depth_min),
            "status_counts": dict(status_counts),
            "total_events": len(raw_events),
            "total_notes": len(raw_notes),
            "total_ext_notes": len(ancestor_notes_out),
            "total_amends": len(amends_out),
            "total_asks": len(asks_out),
            "open_asks": sum(1 for a in asks_out if a["status"] == "open"),
            "ask_wait_s": round(ask_wait_total_s, 1),
            "total_deps": len(deps_out),
            "total_retries": sum(int(n["retry_count"] or 0) for n in raw_nodes),
            "prod_s": round(prod_sec, 1),
            "partial_s": round(partial_sec, 1),
            "sunk_s": round(sunk_sec, 1),
            "peak_conc": peak_c,
            "peak_t": round(peak_t, 1),
            "peak_str": fmt_ts(run_start + peak_t, tz, with_date=multi_day),
        },
        "gaps": gaps,
        "lead_ids": lead_ids,
        "leads": [lead_stats[lid] for lid in lead_ids],
        "conc": conc_series,
        "nodes": nodes_out,
        "notes": notes_out,
        "ancestor_notes": ancestor_notes_out,
        "amends": amends_out,
        "asks": asks_out,
        "deps": deps_out,
        "events": compact_events,
    }


HTML_TEMPLATE = r"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Vill-V Trace — __TITLE__</title>
<style>
  :root {
    --vlv-bg: #0f1117;
    --vlv-fg: #e6eaf2;
    --vlv-muted: #8b95a7;
    --vlv-card: #161a23;
    --vlv-sec: #1d2230;
    --vlv-border: rgba(148, 163, 184, 0.22);
    --vlv-primary: #3b82f6;
    --vlv-success: #22c55e;
    --vlv-warning: #f59e0b;
    --vlv-destructive: #ef4444;
    --vlv-info: #06b6d4;
    --vlv-c1: #3b82f6;
    --vlv-c2: #10b981;
    --vlv-c3: #f59e0b;
    --vlv-c4: #a855f7;
    --vlv-radius: 10px;
    --vlv-font: -apple-system, BlinkMacSystemFont, "SF Pro Text", "Segoe UI", Roboto, sans-serif;
    --vlv-mono: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
  }
  @media (prefers-color-scheme: light) {
    :root {
      --vlv-bg: #ffffff;
      --vlv-fg: #0f172a;
      --vlv-muted: #64748b;
      --vlv-card: #f8fafc;
      --vlv-sec: #f1f5f9;
      --vlv-border: rgba(15, 23, 42, 0.12);
    }
  }
  * { box-sizing: border-box; }
  html, body {
    margin: 0;
    padding: 0;
    color: var(--foreground, var(--vlv-fg));
    font-family: var(--font-sans, var(--vlv-font));
    font-size: 13px;
    line-height: 1.45;
    -webkit-font-smoothing: antialiased;
  }
  .wrap { width: 100%; display: flex; flex-direction: column; gap: 11px; }
  .card {
    background: var(--card, var(--vlv-card));
    border: 1px solid var(--border, var(--vlv-border));
    border-radius: var(--radius, var(--vlv-radius));
    padding: 13px 15px;
  }
  .run-head { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: flex-start; gap: 8px; }
  .run-title { font-size: 15px; font-weight: 650; letter-spacing: -0.01em; margin: 0; }
  .run-meta { font-size: 11.5px; color: var(--muted-foreground, var(--vlv-muted)); font-family: var(--font-mono, var(--vlv-mono)); margin-top: 3px; word-break: break-all; }
  .badge {
    display: inline-flex; align-items: center; gap: 4px; padding: 2px 7px; border-radius: 999px;
    font-size: 11px; font-weight: 600; font-family: var(--font-mono, var(--vlv-mono));
    border: 1px solid var(--border, var(--vlv-border)); background: var(--secondary, var(--vlv-sec));
    color: var(--foreground, var(--vlv-fg)); white-space: nowrap;
  }
  .badge.ok { color: var(--success, var(--vlv-success)); border-color: color-mix(in srgb, var(--success, var(--vlv-success)) 40%, transparent); }
  .badge.warn { color: var(--warning, var(--vlv-warning)); border-color: color-mix(in srgb, var(--warning, var(--vlv-warning)) 40%, transparent); }
  .badge.bad { color: var(--destructive, var(--vlv-destructive)); border-color: color-mix(in srgb, var(--destructive, var(--vlv-destructive)) 40%, transparent); }
  .badge.info { color: var(--info, var(--vlv-info)); border-color: color-mix(in srgb, var(--info, var(--vlv-info)) 40%, transparent); }
  .badge.pri { color: var(--primary, var(--vlv-primary)); border-color: color-mix(in srgb, var(--primary, var(--vlv-primary)) 40%, transparent); }

  .kpi-grid { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 10px; }
  @media (max-width: 600px) { .kpi-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); } }
  .kpi {
    background: var(--card, var(--vlv-card)); border: 1px solid var(--border, var(--vlv-border));
    border-radius: var(--radius, var(--vlv-radius)); padding: 11px 13px;
  }
  .kpi-label { font-size: 11px; color: var(--muted-foreground, var(--vlv-muted)); font-weight: 500; }
  .kpi-val { font-size: 19px; font-weight: 700; font-family: var(--font-mono, var(--vlv-mono)); letter-spacing: -0.02em; margin-top: 3px; }
  .kpi-sub { font-size: 11px; color: var(--muted-foreground, var(--vlv-muted)); margin-top: 3px; }

  .sec-head { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 8px; margin-bottom: 9px; }
  .sec-title { font-size: 13px; font-weight: 650; margin: 0; }
  .legend { display: flex; flex-wrap: wrap; gap: 9px; font-size: 11px; color: var(--muted-foreground, var(--vlv-muted)); align-items: center; }
  .legend-item { display: inline-flex; align-items: center; gap: 5px; }
  .dot { width: 8px; height: 8px; border-radius: 2px; display: inline-block; }

  .chart-box { position: relative; width: 100%; height: 170px; }
  .chart-box svg { width: 100%; height: 170px; display: block; overflow: visible; }
  .chart-tip {
    position: absolute; pointer-events: none; top: 6px; right: 8px;
    background: var(--popover, var(--vlv-sec)); border: 1px solid var(--border, var(--vlv-border));
    border-radius: 6px; padding: 5px 8px; font-size: 11px; font-family: var(--font-mono, var(--vlv-mono));
    display: none; z-index: 4;
  }

  .tbl-wrap { width: 100%; overflow-x: auto; }
  table { width: 100%; border-collapse: collapse; font-size: 12px; }
  th {
    text-align: left; font-weight: 600; font-size: 11px; color: var(--muted-foreground, var(--vlv-muted));
    padding: 5px 8px; border-bottom: 1px solid var(--border, var(--vlv-border)); white-space: nowrap;
  }
  td { padding: 6px 8px; border-bottom: 1px solid color-mix(in srgb, var(--border, var(--vlv-border)) 65%, transparent); vertical-align: middle; }
  tr.lead-row { cursor: pointer; transition: background 0.12s; }
  tr.lead-row:hover { background: color-mix(in srgb, var(--secondary, var(--vlv-sec)) 70%, transparent); }
  tr.lead-row.sel { background: color-mix(in srgb, var(--primary, var(--vlv-primary)) 12%, transparent); }
  .mono { font-family: var(--font-mono, var(--vlv-mono)); }
  .muted { color: var(--muted-foreground, var(--vlv-muted)); }

  .eff-bar { display: flex; height: 7px; width: 92px; border-radius: 4px; overflow: hidden; background: var(--secondary, var(--vlv-sec)); }
  .eff-prod { background: var(--success, var(--vlv-success)); }
  .eff-partial { background: var(--warning, var(--vlv-warning)); }
  .eff-sunk { background: var(--destructive, var(--vlv-destructive)); }
  .wave-chips { font-family: var(--font-mono, var(--vlv-mono)); font-size: 11px; color: var(--muted-foreground, var(--vlv-muted)); }

  .tabs { display: flex; flex-wrap: wrap; gap: 6px; border-bottom: 1px solid var(--border, var(--vlv-border)); padding-bottom: 8px; margin-bottom: 9px; }
  .tab-btn {
    border: 1px solid var(--border, var(--vlv-border)); background: transparent; color: var(--muted-foreground, var(--vlv-muted));
    padding: 5px 10px; border-radius: 6px; font-size: 12px; font-weight: 550; cursor: pointer; font-family: inherit;
  }
  .tab-btn.active { background: var(--secondary, var(--vlv-sec)); color: var(--foreground, var(--vlv-fg)); border-color: var(--primary, var(--vlv-primary)); }
  .filters { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; margin-bottom: 8px; }
  .pill {
    border: 1px solid var(--border, var(--vlv-border)); background: transparent; color: var(--muted-foreground, var(--vlv-muted));
    padding: 3px 8px; border-radius: 999px; font-size: 11px; cursor: pointer; font-family: var(--font-mono, var(--vlv-mono));
  }
  .pill.active { background: color-mix(in srgb, var(--primary, var(--vlv-primary)) 18%, transparent); color: var(--foreground, var(--vlv-fg)); border-color: var(--primary, var(--vlv-primary)); }
  .search-in {
    background: var(--secondary, var(--vlv-sec)); border: 1px solid var(--border, var(--vlv-border));
    color: var(--foreground, var(--vlv-fg)); border-radius: 6px; padding: 4px 8px; font-size: 11.5px;
    min-width: 140px; flex: 1; max-width: 240px; outline: none;
  }
  .search-in:focus { border-color: var(--primary, var(--vlv-primary)); }

  .iv-list { max-height: 250px; overflow-y: auto; display: flex; flex-direction: column; gap: 7px; }
  .iv-card {
    background: var(--secondary, var(--vlv-sec)); border: 1px solid var(--border, var(--vlv-border));
    border-radius: 8px; padding: 8px 11px;
  }
  .iv-top { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 6px; }
  .iv-body-btn {
    margin-top: 6px; border: 1px solid var(--border, var(--vlv-border)); background: var(--card, var(--vlv-card));
    color: var(--muted-foreground, var(--vlv-muted)); border-radius: 5px; padding: 2px 7px; font-size: 11px; cursor: pointer; font-family: inherit;
  }
  .iv-body-btn:hover { color: var(--foreground, var(--vlv-fg)); }
  .iv-pre {
    display: none; margin-top: 7px; white-space: pre-wrap; word-break: break-word;
    font-family: var(--font-mono, var(--vlv-mono)); font-size: 11px; max-height: 200px; overflow-y: auto;
    background: var(--card, var(--vlv-card)); border: 1px solid var(--border, var(--vlv-border)); border-radius: 6px; padding: 8px;
  }
  .iv-pre.open { display: block; }

  .gantt-axis { display: flex; align-items: center; font-family: var(--font-mono, var(--vlv-mono)); font-size: 10.5px; color: var(--muted-foreground, var(--vlv-muted)); padding-bottom: 5px; border-bottom: 1px solid var(--border, var(--vlv-border)); }
  .g-lbl-col { width: 158px; flex-shrink: 0; padding-right: 8px; }
  .g-bar-col { flex: 1; position: relative; min-width: 240px; }
  .g-axis-marks { display: flex; justify-content: space-between; }
  .gantt-scroll { max-height: 260px; overflow-y: auto; overflow-x: auto; }
  .g-group-hdr {
    position: sticky; top: 0; z-index: 2; background: var(--secondary, var(--vlv-sec)); font-size: 11px; font-weight: 650;
    padding: 4px 8px; border-bottom: 1px solid var(--border, var(--vlv-border)); display: flex; justify-content: space-between;
  }
  .g-row { display: flex; align-items: center; height: 22px; border-bottom: 1px solid color-mix(in srgb, var(--border, var(--vlv-border)) 35%, transparent); cursor: pointer; }
  .g-row:hover { background: color-mix(in srgb, var(--secondary, var(--vlv-sec)) 75%, transparent); }
  .g-row.sel { background: color-mix(in srgb, var(--primary, var(--vlv-primary)) 16%, transparent); }
  .g-row-lbl { width: 158px; flex-shrink: 0; padding-right: 8px; font-family: var(--font-mono, var(--vlv-mono)); font-size: 11px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .g-track { flex: 1; height: 14px; position: relative; min-width: 240px; }
  .g-gap-band { position: absolute; top: 0; bottom: 0; background: repeating-linear-gradient(-45deg, transparent, transparent 3px, color-mix(in srgb, var(--muted-foreground, var(--vlv-muted)) 18%, transparent) 3px, color-mix(in srgb, var(--muted-foreground, var(--vlv-muted)) 18%, transparent) 6px); pointer-events: none; }
  .g-wait { position: absolute; top: 6px; height: 2px; background: color-mix(in srgb, var(--muted-foreground, var(--vlv-muted)) 55%, transparent); }
  .g-bar { position: absolute; top: 2px; height: 10px; border-radius: 3px; min-width: 3px; }
  .g-bar.done { background: var(--success, var(--vlv-success)); opacity: 0.9; }
  .g-bar.active { background: var(--info, var(--vlv-info)); opacity: 0.92; }
  .g-bar.cancelled { background: var(--destructive, var(--vlv-destructive)); opacity: 0.78; }
  .g-bar.retried { background: var(--warning, var(--vlv-warning)); opacity: 0.9; }
  .g-bar.lead { background: var(--primary, var(--vlv-primary)); opacity: 0.85; height: 12px; top: 1px; }
  .g-mark { position: absolute; top: 1px; width: 2px; height: 12px; border-radius: 1px; z-index: 2; }
  .g-mark.ext { background: var(--warning, var(--vlv-warning)); }
  .g-mark.amend { background: var(--info, var(--vlv-info)); }

  .inspector { margin-top: 9px; background: var(--secondary, var(--vlv-sec)); border: 1px solid var(--border, var(--vlv-border)); border-radius: 8px; padding: 9px 11px; }
  .insp-head { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 6px; margin-bottom: 5px; }
  .insp-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(125px, 1fr)); gap: 5px; font-size: 11.5px; margin-bottom: 6px; }
  .insp-kv { color: var(--muted-foreground, var(--vlv-muted)); }
  .insp-kv strong { color: var(--foreground, var(--vlv-fg)); font-family: var(--font-mono, var(--vlv-mono)); }
  .insp-box { font-size: 11.5px; background: var(--card, var(--vlv-card)); border: 1px solid var(--border, var(--vlv-border)); border-radius: 6px; padding: 6px 8px; margin-top: 5px; word-break: break-word; }
  .ev-mini { max-height: 105px; overflow-y: auto; font-family: var(--font-mono, var(--vlv-mono)); font-size: 11px; margin-top: 6px; }
  .ev-line { padding: 3px 0; border-bottom: 1px dashed color-mix(in srgb, var(--border, var(--vlv-border)) 50%, transparent); display: flex; gap: 8px; align-items: baseline; }
  .ev-line > span:not(:last-child) { white-space: nowrap; flex-shrink: 0; }

  .panel { display: none; }
  .panel.active { display: block; }
  .scroll-panel { max-height: 360px; overflow-y: auto; overflow-x: auto; }
  .note-card { background: var(--secondary, var(--vlv-sec)); border: 1px solid var(--border, var(--vlv-border)); border-radius: 8px; padding: 9px 11px; margin-bottom: 8px; }
  .note-body { white-space: pre-wrap; word-break: break-word; font-family: var(--font-mono, var(--vlv-mono)); font-size: 11px; margin-top: 7px; max-height: 170px; overflow-y: auto; background: var(--card, var(--vlv-card)); padding: 8px; border-radius: 6px; border: 1px solid var(--border, var(--vlv-border)); }
</style>
</head>
<body>
<div class="wrap" id="app">
  <!-- Run Header -->
  <div class="card">
    <div class="run-head">
      <div>
        <h1 class="run-title" id="h-title"></h1>
        <div class="run-meta" id="h-meta"></div>
      </div>
      <div style="display:flex;gap:5px;flex-wrap:wrap;" id="h-badges"></div>
    </div>
  </div>

  <!-- KPI Strip -->
  <div class="kpi-grid" id="kpis"></div>

  <!-- Concurrency & Governance Pulse Chart -->
  <div class="card">
    <div class="sec-head">
      <h2 class="sec-title" id="conc-title">Concurrency &amp; Governance Pulse</h2>
      <div class="legend">
        <div class="legend" id="conc-legend"></div>
        <button class="pill active" id="gap-toggle" style="display:none;"></button>
      </div>
    </div>
    <div class="chart-box" id="conc-wrap">
      <svg id="conc-svg"></svg>
      <div class="chart-tip" id="conc-tip"></div>
    </div>
  </div>

  <!-- Lead Efficiency Matrix -->
  <div class="card" id="lead-section">
    <div class="sec-head">
      <h2 class="sec-title">Lead Progress &amp; Leaf Compute Breakdown (click row to filter Gantt)</h2>
      <div class="legend">
        <span class="legend-item"><span class="dot" style="background:var(--success,var(--vlv-success))"></span>First-pass done</span>
        <span class="legend-item"><span class="dot" style="background:var(--warning,var(--vlv-warning))"></span>Partial re-slice</span>
        <span class="legend-item"><span class="dot" style="background:var(--destructive,var(--vlv-destructive))"></span>Sunk</span>
        <span class="muted mono" style="font-size:11px;" id="lead-summary-hint"></span>
      </div>
    </div>
    <div class="tbl-wrap">
      <table>
        <thead>
          <tr>
            <th>Lead / Branch</th>
            <th>Active Wall</th>
            <th>Waves</th>
            <th>Done / Act / Cxl</th>
            <th>Interventions (N/A)</th>
            <th>Done / Partial / Sunk</th>
            <th>First-Pass Rate</th>
          </tr>
        </thead>
        <tbody id="lead-tbody"></tbody>
      </table>
    </div>
  </div>

  <!-- Pure Schema Interventions & Gates Card -->
  <div class="card" id="iv-section" style="display:none;">
    <div class="sec-head">
      <h2 class="sec-title">Parent Interventions &amp; Gates (Schema-Only · Zero Keyword Matching)</h2>
      <div id="iv-filters" style="display:flex;gap:5px;flex-wrap:wrap;"></div>
    </div>
    <div class="iv-list" id="iv-list"></div>
  </div>

  <!-- Interactive Explorer -->
  <div class="card">
    <div class="tabs">
      <button class="tab-btn active" data-tab="gantt">Gantt &amp; Waves</button>
      <button class="tab-btn" data-tab="nodes">Nodes (<span id="tc-nodes">0</span>)</button>
      <button class="tab-btn" data-tab="notes">All Notes (<span id="tc-notes">0</span>)</button>
      <button class="tab-btn" data-tab="events">SQLite Events (<span id="tc-events">0</span>)</button>
    </div>

    <!-- Tab 1: Gantt -->
    <div class="panel active" id="panel-gantt">
      <div class="filters">
        <span class="muted" style="font-size:11px;">Lead:</span>
        <div id="f-lead" style="display:flex;gap:4px;flex-wrap:wrap;"></div>
        <span class="muted" style="font-size:11px;margin-left:4px;">Status:</span>
        <div id="f-stat" style="display:flex;gap:4px;flex-wrap:wrap;"></div>
        <input class="search-in" id="f-q" placeholder="Search node ID / key / goal..." />
        <span class="muted mono" style="font-size:11px;" id="g-count"></span>
      </div>
      <div class="legend" style="margin-bottom:7px;">
        <span class="legend-item"><span class="dot" style="background:var(--primary,var(--vlv-primary))"></span>Lead</span>
        <span class="legend-item"><span class="dot" style="background:var(--success,var(--vlv-success))"></span>done</span>
        <span class="legend-item"><span class="dot" style="background:var(--info,var(--vlv-info))"></span>active</span>
        <span class="legend-item"><span class="dot" style="background:var(--destructive,var(--vlv-destructive))"></span>cancelled</span>
        <span class="legend-item"><span class="dot" style="background:var(--warning,var(--vlv-warning))"></span>failed/retry</span>
        <span class="legend-item"><span style="display:inline-block;width:2px;height:10px;background:var(--warning,var(--vlv-warning));"></span>Parent-&gt;Child Note</span>
        <span class="legend-item"><span style="display:inline-block;width:2px;height:10px;background:var(--info,var(--vlv-info));"></span>Amend</span>
      </div>
      <div class="gantt-axis">
        <div class="g-lbl-col">Node / Key</div>
        <div class="g-bar-col g-axis-marks" id="g-axis-marks"></div>
      </div>
      <div class="gantt-scroll" id="gantt-body"></div>
      <div class="inspector" id="inspector"></div>
    </div>

    <!-- Tab 2: Node Table -->
    <div class="panel" id="panel-nodes">
      <div class="filters">
        <input class="search-in" id="nt-q" placeholder="Filter by node ID / status / summary..." style="max-width:320px;" />
        <span class="muted mono" style="font-size:11px;" id="nt-count"></span>
      </div>
      <div class="scroll-panel">
        <table>
          <thead>
            <tr><th>ID</th><th>Lead</th><th>Wave</th><th>Status</th><th>att/ret/cv</th><th>Active Dur</th><th>Summary / Goal</th></tr>
          </thead>
          <tbody id="nt-tbody"></tbody>
        </table>
      </div>
    </div>

    <!-- Tab 3: Notes -->
    <div class="panel" id="panel-notes">
      <div class="filters" id="note-rel-filters"></div>
      <div class="scroll-panel" id="notes-list"></div>
    </div>

    <!-- Tab 4: Events -->
    <div class="panel" id="panel-events">
      <div class="filters">
        <select id="ev-type" class="search-in" style="max-width:190px;flex:0;"></select>
        <input class="search-in" id="ev-q" placeholder="Filter events by node ID or payload..." />
        <span class="muted mono" style="font-size:11px;" id="ev-count"></span>
      </div>
      <div class="scroll-panel">
        <table>
          <thead><tr><th>#</th><th id="ev-time-th">Time</th><th>Event Type</th><th>Node</th><th>Actor</th><th>Detail</th></tr></thead>
          <tbody id="ev-tbody"></tbody>
        </table>
      </div>
    </div>
  </div>
</div>

<script>
const DATA = __DATA_JSON__;

const LEAD_COLORS = [
  'var(--chart-1, var(--vlv-c1))',
  'var(--chart-2, var(--vlv-c2))',
  'var(--chart-3, var(--vlv-c3))',
  'var(--chart-4, var(--vlv-c4))',
  'var(--chart-5, #ec4899)',
  'var(--chart-6, #14b8a6)'
];

const esc = s => String(s ?? '').replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
const fmtDur = sec => {
  const tot = Math.max(0, Math.round(sec));
  if (tot < 60) return tot + 's';
  if (tot < 3600) {
    const m = Math.floor(tot / 60), s = tot % 60;
    return `${m}m${s < 10 ? '0' : ''}${s}s`;
  }
  const h = Math.floor(tot / 3600), m = Math.floor((tot % 3600) / 60);
  return `${h}h${m < 10 ? '0' : ''}${m}m`;
};
const fmtClock = (relSec, forceDate = false) => {
  const shifted = new Date((DATA.meta.start_ts + relSec + DATA.meta.tz_offset_sec) * 1000);
  const mo = String(shifted.getUTCMonth() + 1).padStart(2, '0');
  const da = String(shifted.getUTCDate()).padStart(2, '0');
  const hh = String(shifted.getUTCHours()).padStart(2, '0');
  const mm = String(shifted.getUTCMinutes()).padStart(2, '0');
  const ss = String(shifted.getUTCSeconds()).padStart(2, '0');
  return (forceDate || DATA.meta.multi_day) ? `${mo}-${da} ${hh}:${mm}:${ss}` : `${hh}:${mm}:${ss}`;
};
const fmtClockShort = relSec => {
  const s = fmtClock(relSec);
  return DATA.meta.multi_day ? s.slice(0, 11) : s.slice(0, 5);
};
const prettyBody = raw => {
  try { return JSON.stringify(JSON.parse(raw), null, 2); } catch { return raw; }
};

const state = {
  lead: 'all',
  status: 'all',
  q: '',
  selectedId: DATA.leads[0]?.id || DATA.meta.root_id,
  compressGaps: DATA.gaps.length > 0,
  ivFilter: DATA.ancestor_notes.length > 0 ? 'ext' : 'all',
  noteRel: 'all',
};
const nodeById = Object.fromEntries(DATA.nodes.map(n => [n.id, n]));
const eventsByNode = {};
for (const ev of DATA.events) (eventsByNode[ev[3]] ||= []).push(ev);
const extNotesByNode = {};
for (const an of DATA.ancestor_notes) (extNotesByNode[an.nid] ||= []).push(an);
const amendsByNode = {};
for (const am of DATA.amends) (amendsByNode[am.nid] ||= []).push(am);

// Compressed timeline mapping (maps real rel_s -> normalized [0, 1])
const GAP_VISUAL_FRAC = 0.045;
function buildTimeMapper() {
  const wall = Math.max(1, DATA.meta.wall_s);
  if (!state.compressGaps || DATA.gaps.length === 0) {
    return {
      toNorm: t => Math.max(0, Math.min(1, t / wall)),
      fromNorm: u => Math.max(0, Math.min(wall, u * wall)),
      gapBands: [],
    };
  }
  const activeTotal = Math.max(1, DATA.meta.active_wall_s);
  const gapFracTot = Math.min(0.25, DATA.gaps.length * GAP_VISUAL_FRAC);
  const perGap = gapFracTot / DATA.gaps.length;
  const activeFrac = 1 - gapFracTot;

  const segs = [];
  let curT = 0, curU = 0;
  for (const g of DATA.gaps) {
    if (g.s > curT) {
      const du = ((g.s - curT) / activeTotal) * activeFrac;
      segs.push({ kind: 'act', t0: curT, t1: g.s, u0: curU, u1: curU + du });
      curU += du;
    }
    segs.push({ kind: 'gap', t0: g.s, t1: g.e, u0: curU, u1: curU + perGap, dur: g.dur });
    curU += perGap;
    curT = g.e;
  }
  if (wall > curT) {
    segs.push({ kind: 'act', t0: curT, t1: wall, u0: curU, u1: 1.0 });
  }
  return {
    toNorm: t => {
      if (t <= 0) return 0;
      if (t >= wall) return 1;
      for (const s of segs) {
        if (t >= s.t0 && t <= s.t1) {
          const r = (s.t1 > s.t0) ? (t - s.t0) / (s.t1 - s.t0) : 0;
          return s.u0 + r * (s.u1 - s.u0);
        }
      }
      return 1;
    },
    fromNorm: u => {
      if (u <= 0) return 0;
      if (u >= 1) return wall;
      for (const s of segs) {
        if (u >= s.u0 && u <= s.u1) {
          const r = (s.u1 > s.u0) ? (u - s.u0) / (s.u1 - s.u0) : 0;
          return s.t0 + r * (s.t1 - s.t0);
        }
      }
      return wall;
    },
    gapBands: segs.filter(s => s.kind === 'gap'),
  };
}

// 1. Header & KPIs
function renderHeaderAndKpis() {
  const m = DATA.meta;
  document.getElementById('h-title').textContent = `Vill-V Trace · ${m.goal || m.run_id}`;
  const gapNote = m.gap_total_s > 0 ? ` · idle gap ${fmtDur(m.gap_total_s)}` : '';
  document.getElementById('h-meta').textContent = `${m.run_id} · ${m.start_str} -> ${m.end_str}${gapNote} · max_depth=${m.max_depth}`;
  document.getElementById('ev-time-th').textContent = `Time (${m.tz_label})`;

  const badges = [];
  badges.push(`<span class="badge ${m.root_status==='done'?'ok':'info'}">root: ${esc(m.root_status)}</span>`);
  badges.push(`<span class="badge pri">${m.total_nodes} nodes</span>`);
  if (m.total_ext_notes > 0) badges.push(`<span class="badge warn">${m.total_ext_notes} parent->child notes</span>`);
  if (m.total_amends > 0) badges.push(`<span class="badge info">${m.total_amends} amends</span>`);
  if (m.total_asks > 0) badges.push(`<span class="badge ${m.open_asks>0?'bad':'ok'}">${m.total_asks} asks${m.open_asks>0?` (${m.open_asks} open)`:''}</span>`);
  if (m.total_retries > 0) badges.push(`<span class="badge warn">${m.total_retries} retries</span>`);
  document.getElementById('h-badges').innerHTML = badges.join('');

  const doneC = m.status_counts.done || 0;
  const activeC = m.status_counts.active || 0;
  const cancelC = m.status_counts.cancelled || 0;
  const totComp = m.prod_s + m.partial_s + m.sunk_s;
  const speedup = totComp / Math.max(1, m.active_wall_s);
  const partialPct = totComp > 0 ? (m.partial_s / totComp * 100) : 0;
  const sunkPct = totComp > 0 ? (m.sunk_s / totComp * 100) : 0;

  const hasGov = (m.total_ext_notes + m.total_amends + m.total_asks) > 0;
  const kpi4 = hasGov ? `
    <div class="kpi">
      <div class="kpi-label">Interventions &amp; Human Gates</div>
      <div class="kpi-val">${m.total_ext_notes + m.total_amends} <span class="muted" style="font-size:12px;font-weight:500;">ops</span> · ${m.total_asks} <span class="muted" style="font-size:12px;font-weight:500;">asks</span></div>
      <div class="kpi-sub">${m.total_ext_notes} ext notes · ${m.total_amends} amends · ask wait ${fmtDur(m.ask_wait_s)}</div>
    </div>` : `
    <div class="kpi">
      <div class="kpi-label">Peak Concurrency / Events</div>
      <div class="kpi-val">${m.peak_conc} <span class="muted" style="font-size:13px;font-weight:500;">leaves</span></div>
      <div class="kpi-sub">@ ${esc(m.peak_str)} · ${m.total_events} events · ${m.total_notes} notes</div>
    </div>`;

  document.getElementById('kpis').innerHTML = `
    <div class="kpi">
      <div class="kpi-label">Active Wall / Parallelism</div>
      <div class="kpi-val">${fmtDur(m.active_wall_s)}</div>
      <div class="kpi-sub">Leaf compute ${(totComp/60).toFixed(0)}m · <b>${speedup.toFixed(1)}x</b>${m.gap_total_s>0?' (idle excl.)':''}</div>
    </div>
    <div class="kpi">
      <div class="kpi-label">Node Convergence (${m.total_leaves} leaves)</div>
      <div class="kpi-val">${doneC} <span class="muted" style="font-size:13px;font-weight:500;">/ ${m.total_nodes}</span></div>
      <div class="kpi-sub">${activeC>0?`${activeC} active · `:''}${cancelC} cancelled · ${m.total_retries} retries</div>
    </div>
    <div class="kpi">
      <div class="kpi-label">Partial Re-Slice / Sunk Compute</div>
      <div class="kpi-val"><span style="color:var(--warning,var(--vlv-warning));">${partialPct.toFixed(1)}%</span> <span class="muted" style="font-size:13px;">/</span> <span style="color:var(--destructive,var(--vlv-destructive));font-size:16px;">${sunkPct.toFixed(1)}%</span></div>
      <div class="kpi-sub">Done ${(m.prod_s/60).toFixed(0)}m · Partial ${(m.partial_s/60).toFixed(0)}m · Sunk ${(m.sunk_s/60).toFixed(0)}m</div>
    </div>
    ${kpi4}
  `;

  document.getElementById('tc-nodes').textContent = m.total_nodes;
  document.getElementById('tc-notes').textContent = m.total_notes;
  document.getElementById('tc-events').textContent = m.total_events;

  const gt = document.getElementById('gap-toggle');
  if (DATA.gaps.length > 0) {
    gt.style.display = 'inline-block';
    gt.textContent = state.compressGaps ? `Idle Compressed (${fmtDur(m.gap_total_s)})` : 'Linear Wall Time';
    gt.classList.toggle('active', state.compressGaps);
  }
}

// 2. Stacked Concurrency & Governance Pulse Chart (1:1 aspect ratio)
let concHoverBound = false;
let concGeom = { W: 680, PL: 32, CW: 634, mapper: null };

function renderConcurrencyChart() {
  const wrap = document.getElementById('conc-wrap');
  const svg = document.getElementById('conc-svg');
  const W = Math.max(300, Math.round(wrap.clientWidth || 680));
  const H = 170, PL = 32, PR = 14, PT = 22, PB = 24;
  const CW = W - PL - PR, CH = H - PT - PB;
  const maxY = Math.max(4, Math.ceil((DATA.meta.peak_conc + 1) / 4) * 4);
  const mapper = buildTimeMapper();
  concGeom = { W, PL, CW, mapper };
  svg.setAttribute('viewBox', `0 0 ${W} ${H}`);
  const xOf = t => PL + mapper.toNorm(t) * CW;
  const yOf = v => PT + CH - (v / maxY) * CH;

  let html = '';
  for (const a of DATA.asks) {
    const x0 = xOf(a.t);
    const x1 = xOf(a.end_t != null ? a.end_t : DATA.meta.wall_s);
    const bw = Math.max(2, x1 - x0);
    html += `<rect x="${x0.toFixed(1)}" y="${PT}" width="${bw.toFixed(1)}" height="${CH}" fill="var(--info,var(--vlv-info))" fill-opacity="0.13"><title>${esc(a.id)} (${a.status}) wait=${fmtDur(a.wait_s)}</title></rect>`;
  }

  for (const gb of mapper.gapBands) {
    const x0 = PL + gb.u0 * CW, x1 = PL + gb.u1 * CW;
    html += `<rect x="${x0.toFixed(1)}" y="${PT}" width="${(x1-x0).toFixed(1)}" height="${CH}" fill="currentColor" fill-opacity="0.06"/>`;
    html += `<line x1="${x0.toFixed(1)}" y1="${PT}" x2="${x0.toFixed(1)}" y2="${PT+CH}" stroke="currentColor" stroke-opacity="0.28" stroke-dasharray="3,2"/>`;
    html += `<line x1="${x1.toFixed(1)}" y1="${PT}" x2="${x1.toFixed(1)}" y2="${PT+CH}" stroke="currentColor" stroke-opacity="0.28" stroke-dasharray="3,2"/>`;
    html += `<text x="${((x0+x1)/2).toFixed(1)}" y="${(PT+CH-6).toFixed(1)}" text-anchor="middle" font-size="9" fill="currentColor" fill-opacity="0.65" font-family="var(--font-mono,monospace)">||${fmtDur(gb.dur)}</text>`;
  }

  for (let i = 0; i <= 4; i++) {
    const val = Math.round((maxY / 4) * i);
    const y = yOf(val);
    html += `<line x1="${PL}" y1="${y}" x2="${W-PR}" y2="${y}" stroke="currentColor" stroke-opacity="0.1" stroke-dasharray="2,3"/>`;
    html += `<text x="${PL-6}" y="${y+3.5}" text-anchor="end" font-size="10" fill="currentColor" fill-opacity="0.55" font-family="var(--font-mono,monospace)">${val}</text>`;
  }
  const xTicks = W >= 900 ? 7 : 4;
  for (let i = 0; i <= xTicks; i++) {
    const u = i / xTicks;
    const t = mapper.fromNorm(u);
    const x = PL + u * CW;
    html += `<text x="${x.toFixed(1)}" y="${H-6}" text-anchor="${i===0?'start':i===xTicks?'end':'middle'}" font-size="9.5" fill="currentColor" fill-opacity="0.55" font-family="var(--font-mono,monospace)">${fmtClockShort(t)}</text>`;
  }

  const nLeads = DATA.lead_ids.length;
  const pts = DATA.conc;
  const gapStarts = DATA.gaps.map(g => g.s);
  const chunks = [];
  let curChunk = [];
  for (const p of pts) {
    if (curChunk.length > 0 && gapStarts.some(gs => curChunk[curChunk.length - 1].t <= gs && p.t > gs)) {
      chunks.push(curChunk);
      curChunk = [];
    }
    curChunk.push(p);
  }
  if (curChunk.length) chunks.push(curChunk);

  for (const ch of chunks) {
    if (ch.length < 2) continue;
    const cumPrev = ch.map(() => 0);
    for (let li = 0; li < nLeads; li++) {
      const cumCur = ch.map((p, idx) => cumPrev[idx] + p.by[li]);
      let d = `M ${xOf(ch[0].t).toFixed(1)} ${yOf(cumCur[0]).toFixed(1)}`;
      for (let i = 1; i < ch.length; i++) d += ` L ${xOf(ch[i].t).toFixed(1)} ${yOf(cumCur[i]).toFixed(1)}`;
      for (let i = ch.length - 1; i >= 0; i--) d += ` L ${xOf(ch[i].t).toFixed(1)} ${yOf(cumPrev[i]).toFixed(1)}`;
      d += ' Z';
      html += `<path d="${d}" fill="${LEAD_COLORS[li % LEAD_COLORS.length]}" fill-opacity="0.55" stroke="${LEAD_COLORS[li % LEAD_COLORS.length]}" stroke-width="1"/>`;
      for (let i = 0; i < ch.length; i++) cumPrev[i] = cumCur[i];
    }
  }

  for (const an of DATA.ancestor_notes) {
    const x = xOf(an.t);
    html += `<line x1="${x.toFixed(1)}" y1="${PT}" x2="${x.toFixed(1)}" y2="${PT+CH}" stroke="var(--warning,var(--vlv-warning))" stroke-opacity="0.55" stroke-dasharray="2,2"/>`;
    html += `<polygon points="${x.toFixed(1)},${PT-9} ${(x+4).toFixed(1)},${PT-5} ${x.toFixed(1)},${PT-1} ${(x-4).toFixed(1)},${PT-5}" fill="var(--warning,var(--vlv-warning))"><title>${esc(an.note_id)}: ${esc(an.author)}->${esc(an.nid)} [${esc(an.topic)}]</title></polygon>`;
  }
  for (const am of DATA.amends) {
    const x = xOf(am.t);
    html += `<rect x="${(x-1.5).toFixed(1)}" y="${PT-2}" width="3" height="6" rx="1" fill="var(--info,var(--vlv-info))"><title>contract_amended #${am.seq}: ${esc(am.actor)}->${esc(am.nid)} cv=${am.cv}</title></rect>`;
  }
  if (DATA.ancestor_notes.length === 0) {
    for (const nt of DATA.notes.filter(x => x.scope === 'run')) {
      const x = xOf(nt.t);
      html += `<line x1="${x.toFixed(1)}" y1="${PT}" x2="${x.toFixed(1)}" y2="${PT+CH}" stroke="currentColor" stroke-opacity="0.25" stroke-dasharray="2,3"/>`;
      html += `<circle cx="${x.toFixed(1)}" cy="${PT-5}" r="3.2" fill="var(--card,var(--vlv-card))" stroke="currentColor" stroke-width="1.4"><title>${esc(nt.id)}: ${esc(nt.topic)}</title></circle>`;
    }
  }

  if (DATA.meta.peak_conc > 0) {
    const px = xOf(DATA.meta.peak_t), py = yOf(DATA.meta.peak_conc);
    html += `<circle cx="${px.toFixed(1)}" cy="${py.toFixed(1)}" r="3.5" fill="var(--foreground,var(--vlv-fg))"/>`;
    html += `<text x="${Math.min(W - PR - 125, px + 7).toFixed(1)}" y="${Math.max(PT + 11, py - 6).toFixed(1)}" font-size="10" font-weight="600" fill="currentColor" font-family="var(--font-mono,monospace)">Peak ${DATA.meta.peak_conc} @ ${fmtClockShort(DATA.meta.peak_t)}</text>`;
  }

  html += `<line id="conc-hover" x1="0" y1="${PT}" x2="0" y2="${PT+CH}" stroke="currentColor" stroke-opacity="0" stroke-width="1"/>`;
  svg.innerHTML = html;

  const spanTxt = DATA.meta.multi_day
    ? `${DATA.meta.start_str.slice(5,16)} -> ${DATA.meta.end_str.slice(5,16)} ${DATA.meta.tz_label}`
    : `${DATA.meta.start_str.slice(11,16)} -> ${DATA.meta.end_str.slice(11,16)} ${DATA.meta.tz_label}`;
  document.getElementById('conc-title').textContent = `Concurrency & Governance Pulse (${spanTxt})`;

  const leg = DATA.leads.map((l, idx) =>
    `<span class="legend-item"><span class="dot" style="background:${LEAD_COLORS[idx % LEAD_COLORS.length]}"></span>${esc(l.id)}</span>`
  );
  if (DATA.ancestor_notes.length > 0) leg.push(`<span class="legend-item"><span class="dot" style="background:var(--warning,var(--vlv-warning));transform:rotate(45deg);"></span>Parent-&gt;Child Note</span>`);
  if (DATA.amends.length > 0 || DATA.asks.length > 0) leg.push(`<span class="legend-item"><span class="dot" style="background:var(--info,var(--vlv-info))"></span>Amend / Ask</span>`);
  if (DATA.ancestor_notes.length === 0 && DATA.notes.some(x => x.scope === 'run')) leg.push(`<span class="legend-item"><span class="dot" style="background:transparent;border:1.5px solid currentColor;border-radius:99px;"></span>run note</span>`);
  document.getElementById('conc-legend').innerHTML = leg.join('');

  if (!concHoverBound) {
    concHoverBound = true;
    const tip = document.getElementById('conc-tip');
    svg.addEventListener('mousemove', e => {
      if (!pts.length) return;
      const rect = svg.getBoundingClientRect();
      const { W: cw, PL: pl, CW: plotW, mapper: mp } = concGeom;
      const rx = (e.clientX - rect.left) / rect.width * cw;
      const u = Math.max(0, Math.min(1, (rx - pl) / plotW));
      const t = mp.fromNorm(u);
      let best = pts[0], bestDist = Infinity;
      for (const p of pts) {
        const dist = Math.abs(p.t - t);
        if (dist < bestDist) { bestDist = dist; best = p; }
      }
      const hl = document.getElementById('conc-hover');
      const bx = pl + mp.toNorm(best.t) * plotW;
      hl.setAttribute('x1', bx); hl.setAttribute('x2', bx); hl.setAttribute('stroke-opacity', '0.55');
      tip.style.display = 'block';
      const parts = DATA.lead_ids.map((lid, i) => `${lid}:${best.by[i]}`).join(' · ');
      tip.innerHTML = `<b>${fmtClock(best.t)}</b> · <b>${best.tot}</b> active (${parts})`;
    });
    svg.addEventListener('mouseleave', () => {
      const hl = document.getElementById('conc-hover');
      if (hl) hl.setAttribute('stroke-opacity', '0');
      tip.style.display = 'none';
    });
    if (typeof ResizeObserver !== 'undefined') {
      let lastW = W;
      new ResizeObserver(() => {
        const nw = Math.max(300, Math.round(wrap.clientWidth || 680));
        if (Math.abs(nw - lastW) > 2) { lastW = nw; renderConcurrencyChart(); }
      }).observe(wrap);
    }
  }
}

// 3. Lead Breakdown Table
function renderLeads() {
  if (!DATA.leads.length) {
    document.getElementById('lead-section').style.display = 'none';
    return;
  }
  const maxWall = Math.max(1, ...DATA.leads.map(l => l.wall_s));
  const tbody = document.getElementById('lead-tbody');
  document.getElementById('lead-summary-hint').textContent = `${DATA.leads.reduce((a,b)=>a+b.waves.length,0)} waves total`;
  tbody.innerHTML = DATA.leads.map((l, idx) => {
    const tot = l.prod_s + l.partial_s + l.sunk_s;
    const pp = tot > 0 ? (l.prod_s / tot * 100) : 0;
    const rp = tot > 0 ? (l.partial_s / tot * 100) : 0;
    const sp = Math.max(0, 100 - pp - rp);
    const isCrit = l.wall_s === maxWall && DATA.leads.length > 1;
    const waveTxt = `${l.waves.length}w`;
    const shortKey = l.key.replace(/^lead-/, '');
    return `<tr class="lead-row ${state.lead===l.id?'sel':''}" data-lead="${l.id}">
      <td>
        <span class="dot" style="background:${LEAD_COLORS[idx%LEAD_COLORS.length]};margin-right:5px;"></span>
        <strong class="mono">${esc(l.id)}</strong>
        <span class="muted"> ${esc(shortKey)}</span>
        ${l.status==='active' ? '<span class="badge info" style="margin-left:4px;padding:1px 5px;font-size:10px;">active</span>' : ''}
        ${isCrit ? '<span class="badge bad" style="margin-left:4px;padding:1px 5px;font-size:10px;">critical path</span>' : ''}
      </td>
      <td class="mono">${fmtDur(l.wall_s)}</td>
      <td class="wave-chips" title="${l.waves.map(w=>w.count).join(' -> ')}">${waveTxt}</td>
      <td class="mono"><span style="color:var(--success,var(--vlv-success))">${l.done}</span>/${l.active}/<span style="color:var(--destructive,var(--vlv-destructive))">${l.cancelled}</span></td>
      <td class="mono">${l.ext_notes>0?`<span style="color:var(--warning,var(--vlv-warning))">${l.ext_notes}N</span>`:'<span class="muted">0N</span>'} / ${l.amends>0?`<span style="color:var(--info,var(--vlv-info))">${l.amends}A</span>`:'<span class="muted">0A</span>'}</td>
      <td class="mono">${(l.prod_s/60).toFixed(0)}m/<span style="color:var(--warning,var(--vlv-warning))">${(l.partial_s/60).toFixed(0)}m</span>/<span style="color:var(--destructive,var(--vlv-destructive))">${(l.sunk_s/60).toFixed(0)}m</span></td>
      <td>
        <div style="display:flex;align-items:center;gap:5px;" title="First-pass done ${pp.toFixed(1)}% · Partial re-slice ${rp.toFixed(1)}% · Sunk ${sp.toFixed(1)}%">
          <div class="eff-bar"><div class="eff-prod" style="width:${pp.toFixed(1)}%"></div><div class="eff-partial" style="width:${rp.toFixed(1)}%"></div><div class="eff-sunk" style="width:${sp.toFixed(1)}%"></div></div>
          <span class="mono" style="font-size:11px;">${pp.toFixed(0)}%</span>
        </div>
      </td>
    </tr>`;
  }).join('');

  tbody.querySelectorAll('tr.lead-row').forEach(tr => {
    tr.addEventListener('click', () => {
      const lid = tr.dataset.lead;
      state.lead = (state.lead === lid) ? 'all' : lid;
      state.selectedId = lid;
      renderLeads(); renderGanttFilters(); renderGantt(); renderInspector();
    });
  });
}

// 4. Pure Schema Interventions & Gates Card
function renderInterventions() {
  const sec = document.getElementById('iv-section');
  const total = DATA.ancestor_notes.length + DATA.amends.length + DATA.asks.length + DATA.deps.length;
  if (total === 0) { sec.style.display = 'none'; return; }
  sec.style.display = 'block';

  const tabs = [
    ['all', `All (${total})`],
    ['ext', `Parent->Child Notes (${DATA.ancestor_notes.length})`],
    ['amend', `Amends (${DATA.amends.length})`],
    ['ask', `Asks (${DATA.asks.length})`],
    ['dep', `Deps (${DATA.deps.length})`],
  ];
  document.getElementById('iv-filters').innerHTML = tabs.map(([k, lbl]) =>
    `<button class="pill ${state.ivFilter===k?'active':''}" data-k="${k}">${esc(lbl)}</button>`
  ).join('');
  document.querySelectorAll('#iv-filters .pill').forEach(b => b.addEventListener('click', () => {
    state.ivFilter = b.dataset.k;
    renderInterventions();
  }));

  const items = [];
  if (state.ivFilter === 'all' || state.ivFilter === 'ext') {
    for (const an of DATA.ancestor_notes) items.push({ t: an.t, kind: 'ext', data: an });
  }
  if (state.ivFilter === 'all' || state.ivFilter === 'amend') {
    for (const am of DATA.amends) items.push({ t: am.t, kind: 'amend', data: am });
  }
  if (state.ivFilter === 'all' || state.ivFilter === 'ask') {
    for (const a of DATA.asks) items.push({ t: a.t, kind: 'ask', data: a });
  }
  if (state.ivFilter === 'dep') {
    for (const d of DATA.deps) items.push({ t: 0, kind: 'dep', data: d });
  }
  items.sort((a, b) => a.t - b.t);

  const listEl = document.getElementById('iv-list');
  if (!items.length) {
    listEl.innerHTML = '<div class="muted" style="padding:10px;text-align:center;">No records in this category</div>';
    return;
  }

  listEl.innerHTML = items.map((it, idx) => {
    if (it.kind === 'ext') {
      const a = it.data;
      const prevMeta = a.prev_note_id
        ? `Preceding self note ${esc(a.prev_note_id)} (${esc(a.prev_topic)}) · response dt=${fmtDur(a.delta_s)}`
        : 'No preceding self subtree note on target node';
      return `<div class="iv-card">
        <div class="iv-top">
          <div style="display:flex;gap:5px;flex-wrap:wrap;align-items:center;">
            <span class="badge warn">Parent-&gt;Child Note</span>
            <strong class="mono">${esc(a.author)} -&gt; ${esc(a.nid)}</strong>
            <span class="badge">${esc(a.note_id)}</span>
            <span class="badge info">${esc(a.scope)}</span>
            <span class="mono" style="font-size:11.5px;">${esc(a.topic)}</span>
          </div>
          <span class="mono muted" style="font-size:11px;">${esc(a.ts_str)}</span>
        </div>
        <div class="muted mono" style="font-size:11px;margin-top:4px;">${prevMeta}</div>
        <div style="display:flex;gap:6px;flex-wrap:wrap;">
          <button class="iv-body-btn" data-tgt="iv-pre-${idx}">Toggle parent note</button>
          ${a.prev_body ? `<button class="iv-body-btn" data-tgt="iv-prev-${idx}">Toggle preceding child note (${esc(a.prev_note_id)})</button>` : ''}
        </div>
        <pre class="iv-pre" id="iv-pre-${idx}">${esc(prettyBody(a.body))}</pre>
        ${a.prev_body ? `<pre class="iv-pre" id="iv-prev-${idx}">${esc(prettyBody(a.prev_body))}</pre>` : ''}
      </div>`;
    }
    if (it.kind === 'amend') {
      const m = it.data;
      return `<div class="iv-card">
        <div class="iv-top">
          <div style="display:flex;gap:5px;flex-wrap:wrap;align-items:center;">
            <span class="badge info">contract_amended</span>
            <strong class="mono">${esc(m.actor)} -&gt; ${esc(m.nid)}</strong>
            <span class="badge">cv=${m.cv}</span>
            <span class="muted mono" style="font-size:11px;">#${m.seq} (${esc(m.rel)})</span>
          </div>
          <span class="mono muted" style="font-size:11px;">${esc(m.ts_str)}</span>
        </div>
        <div class="muted" style="font-size:11.5px;margin-top:4px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">${esc(m.scope || m.acceptance)}</div>
        <button class="iv-body-btn" data-tgt="iv-pre-${idx}">Toggle amended contract</button>
        <pre class="iv-pre" id="iv-pre-${idx}">[scope]\n${esc(m.scope)}\n\n[acceptance]\n${esc(m.acceptance)}</pre>
      </div>`;
    }
    if (it.kind === 'ask') {
      const k = it.data;
      const stCls = k.status === 'answered' ? 'ok' : (k.status === 'open' ? 'bad' : 'warn');
      return `<div class="iv-card">
        <div class="iv-top">
          <div style="display:flex;gap:5px;flex-wrap:wrap;align-items:center;">
            <span class="badge ${stCls}">Ask · ${esc(k.status)}</span>
            <strong class="mono">${esc(k.id)} on ${esc(k.nid)}</strong>
            <span class="badge">wait ${fmtDur(k.wait_s)}</span>
          </div>
          <span class="mono muted" style="font-size:11px;">${esc(k.created_str)}${k.answered_str ? ' -> ' + esc(k.answered_str) : ' -> awaiting answer'}</span>
        </div>
        <div style="font-size:11.5px;margin-top:4px;">${esc(k.question.slice(0, 180))}${k.question.length>180?'...':''}</div>
        ${k.answer ? `<div class="muted" style="font-size:11px;margin-top:3px;"><b>Answer:</b> ${esc(k.answer.slice(0, 180))}${k.answer.length>180?'...':''}</div>` : ''}
        <button class="iv-body-btn" data-tgt="iv-pre-${idx}">Toggle full Q&amp;A</button>
        <pre class="iv-pre" id="iv-pre-${idx}">[Question]\n${esc(k.question)}\n\n[Answer]\n${esc(k.answer || '(pending)')}</pre>
      </div>`;
    }
    const d = it.data;
    return `<div class="iv-card"><span class="badge pri">node_deps</span> <strong class="mono">${esc(d.from)} -&gt; ${esc(d.to)}</strong></div>`;
  }).join('');

  listEl.querySelectorAll('.iv-body-btn').forEach(btn => btn.addEventListener('click', () => {
    const pre = document.getElementById(btn.dataset.tgt);
    if (pre) pre.classList.toggle('open');
  }));
}

// 5. Gantt Filters & Swimlanes
function renderGanttFilters() {
  const leads = ['all', ...DATA.lead_ids];
  document.getElementById('f-lead').innerHTML = leads.map(lid =>
    `<button class="pill ${state.lead===lid?'active':''}" data-v="${lid}">${lid==='all'?'All':esc(lid)}</button>`
  ).join('');
  document.querySelectorAll('#f-lead .pill').forEach(b => b.addEventListener('click', () => {
    state.lead = b.dataset.v; renderLeads(); renderGanttFilters(); renderGantt();
  }));

  const stats = [['all','All'],['done','done'],['active','active'],['cancelled','cancelled'],['retried','retried']];
  document.getElementById('f-stat').innerHTML = stats.map(([k,lbl]) =>
    `<button class="pill ${state.status===k?'active':''}" data-v="${k}">${lbl}</button>`
  ).join('');
  document.querySelectorAll('#f-stat .pill').forEach(b => b.addEventListener('click', () => {
    state.status = b.dataset.v; renderGanttFilters(); renderGantt();
  }));

  const mp = buildTimeMapper();
  const marks = [];
  for (let i = 0; i <= 4; i++) marks.push(`<span>${fmtClockShort(mp.fromNorm(i / 4))}</span>`);
  document.getElementById('g-axis-marks').innerHTML = marks.join('');
}

function renderGantt() {
  const q = state.q.trim().toLowerCase();
  const filtered = DATA.nodes.filter(n => {
    if (state.lead !== 'all' && n.lead !== state.lead && n.id !== state.lead) return false;
    if (state.status === 'done' && n.st !== 'done') return false;
    if (state.status === 'active' && n.st !== 'active') return false;
    if (state.status === 'cancelled' && n.st !== 'cancelled') return false;
    if (state.status === 'retried' && n.ret === 0) return false;
    if (q && !(n.id.toLowerCase().includes(q) || n.key.toLowerCase().includes(q) || n.goal.toLowerCase().includes(q) || n.sum.toLowerCase().includes(q))) return false;
    return true;
  });

  document.getElementById('g-count').textContent = `Showing ${filtered.length} / ${DATA.nodes.length}`;
  const mp = buildTimeMapper();
  const pct = t => (mp.toNorm(t) * 100).toFixed(2);
  const gapHtml = mp.gapBands.map(g => `<div class="g-gap-band" style="left:${(g.u0*100).toFixed(2)}%;width:${((g.u1-g.u0)*100).toFixed(2)}%"></div>`).join('');

  const groups = new Map();
  for (const n of filtered) {
    const gk = n.d === 0 ? 'root' : n.lead;
    if (!groups.has(gk)) groups.set(gk, []);
    groups.get(gk).push(n);
  }

  let html = '';
  for (const [gk, arr] of groups.entries()) {
    const leadObj = DATA.leads.find(l => l.id === gk);
    const title = gk === 'root' ? `${DATA.meta.root_id} · Root Coordinator` : `${gk} · ${leadObj ? leadObj.key.replace(/^lead-/,'') : ''}`;
    html += `<div class="g-group-hdr"><span>${esc(title)}</span><span class="mono muted">${arr.length} nodes</span></div>`;
    arr.sort((a, b) => a.d - b.d || a.w - b.w || a.sp - b.sp);
    for (const n of arr) {
      let shortKey = n.key;
      if (n.d >= 2 && leadObj && leadObj.key && shortKey.startsWith(leadObj.key + '-')) {
        shortKey = shortKey.slice(leadObj.key.length + 1);
      } else if (n.d === 1 && shortKey.startsWith('lead-')) {
        shortKey = shortKey.slice(5);
      }
      const shortLbl = shortKey ? `${n.id} ${shortKey}` : `${n.id} (${n.d===0?'root':'node'})`;
      let bars = gapHtml;
      if (n.ivs.length > 0) {
        const firstS = n.ivs[0].s;
        const pSp = mp.toNorm(n.sp) * 100, pFs = mp.toNorm(firstS) * 100;
        if (pFs - pSp > 0.25) {
          bars += `<div class="g-wait" style="left:${pSp.toFixed(2)}%;width:${(pFs - pSp).toFixed(2)}%"></div>`;
        }
        for (const iv of n.ivs) {
          const p0 = mp.toNorm(iv.s) * 100, p1 = mp.toNorm(iv.e) * 100;
          const cls = n.d <= 1 ? (n.st==='active'?'active':'lead') : (iv.outcome === 'open' ? 'active' : (iv.outcome === 'node_failed' ? 'retried' : (n.st === 'done' && iv.outcome === 'report_done' ? 'done' : 'cancelled')));
          bars += `<div class="g-bar ${cls}" style="left:${p0.toFixed(2)}%;width:${Math.max(0.45, p1 - p0).toFixed(2)}%" title="${esc(n.id)} att#${iv.attempt} ${iv.outcome} (${fmtDur(iv.dur)})"></div>`;
        }
      } else {
        const p0 = mp.toNorm(n.sp) * 100, p1 = mp.toNorm(n.en) * 100;
        bars += `<div class="g-bar ${n.st}" style="left:${p0.toFixed(2)}%;width:${Math.max(0.45, p1 - p0).toFixed(2)}%"></div>`;
      }
      for (const an of (extNotesByNode[n.id] || [])) {
        bars += `<div class="g-mark ext" style="left:${pct(an.t)}%" title="Parent->Child Note ${esc(an.note_id)}: ${esc(an.author)}->${esc(an.nid)} [${esc(an.topic)}]"></div>`;
      }
      for (const am of (amendsByNode[n.id] || [])) {
        bars += `<div class="g-mark amend" style="left:${pct(am.t)}%" title="contract_amended #${am.seq}: ${esc(am.actor)}->${esc(am.nid)} cv=${am.cv}"></div>`;
      }
      const prefix = n.d >= 2 && n.w ? `<span class="muted">W${n.w}</span> ` : (n.d === 1 ? `<span style="color:var(--primary,var(--vlv-primary));font-weight:650;">L</span> ` : '');
      html += `<div class="g-row ${state.selectedId===n.id?'sel':''}" data-id="${n.id}">
        <div class="g-row-lbl" title="${esc(n.id + ' ' + n.goal)}">${prefix}${esc(shortLbl)}</div>
        <div class="g-track">${bars}</div>
      </div>`;
    }
  }
  const box = document.getElementById('gantt-body');
  box.innerHTML = html || '<div class="muted" style="padding:16px;text-align:center;">No matching nodes</div>';
  box.querySelectorAll('.g-row').forEach(r => r.addEventListener('click', () => {
    state.selectedId = r.dataset.id;
    box.querySelectorAll('.g-row.sel').forEach(x => x.classList.remove('sel'));
    r.classList.add('sel');
    renderInspector();
  }));
}

// 6. Inspector
function renderInspector() {
  const n = nodeById[state.selectedId] || DATA.nodes[0];
  const evs = eventsByNode[n.id] || [];
  const extN = extNotesByNode[n.id] || [];
  const stCls = n.st === 'done' ? 'ok' : (n.st === 'active' ? 'info' : (n.st === 'cancelled' ? 'bad' : 'warn'));
  const attSummary = n.ivs.map(iv => `att#${iv.attempt}: ${fmtClock(iv.s)}->${fmtClock(iv.e)} (active ${fmtDur(iv.dur)}, ${iv.outcome})`).join(' · ') || '-';
  document.getElementById('inspector').innerHTML = `
    <div class="insp-head">
      <div><strong class="mono">${esc(n.id)}</strong> <span class="muted mono">${esc(n.key)}</span></div>
      <div style="display:flex;gap:5px;flex-wrap:wrap;">
        <span class="badge ${stCls}">${esc(n.st)}</span>
        ${n.d >= 2 && n.w ? `<span class="badge">Wave ${n.w}</span>` : (n.d === 1 ? `<span class="badge info">Lead</span>` : '')}
        <span class="badge">att=${n.att} / ret=${n.ret} / cv=${n.cv}</span>
        ${extN.length ? `<span class="badge warn">${extN.length} ext note${extN.length>1?'s':''}</span>` : ''}
        <span class="badge">active ${fmtDur(n.dur)}</span>
      </div>
    </div>
    <div class="insp-grid">
      <div class="insp-kv">Parent: <strong>${esc(n.pid || '-')}</strong></div>
      <div class="insp-kv">Depth: <strong>depth=${n.d}</strong></div>
      <div class="insp-kv">Deps: <strong>${n.deps.length ? n.deps.join(', ') : '0'}</strong></div>
      <div class="insp-kv">Window: <strong>${fmtClock(n.sp)} -&gt; ${fmtClock(n.en)}</strong></div>
    </div>
    <div class="insp-box"><strong>Contract Goal:</strong> ${esc(n.goal)}</div>
    ${n.sum ? `<div class="insp-box"><strong>Last Report (${esc(n.rstat)}):</strong> ${esc(n.sum)}</div>` : ''}
    <div class="insp-box"><strong>Attempt Intervals:</strong> <span class="mono">${esc(attSummary)}</span></div>
    <div class="ev-mini">
      ${evs.map(e => `<div class="ev-line"><span class="muted">#${e[0]}</span><span>${fmtClock(e[1])}</span><span style="color:var(--primary,var(--vlv-primary))">${esc(e[2])}</span><span class="muted">by ${esc(e[4])}</span><span>${esc(e[5])}</span></div>`).join('')}
    </div>
  `;
}

// 7. Node Table Tab
function renderNodeTable() {
  const q = (document.getElementById('nt-q').value || '').trim().toLowerCase();
  const rows = DATA.nodes.filter(n => !q || n.id.toLowerCase().includes(q) || n.st.includes(q) || n.key.toLowerCase().includes(q) || n.goal.toLowerCase().includes(q) || n.sum.toLowerCase().includes(q));
  document.getElementById('nt-count').textContent = `${rows.length} / ${DATA.nodes.length} nodes`;
  document.getElementById('nt-tbody').innerHTML = rows.map(n => `
    <tr class="lead-row" data-id="${n.id}">
      <td class="mono"><b>${esc(n.id)}</b></td>
      <td class="mono muted">${esc(n.lead)}</td>
      <td class="mono">${n.w ? 'W'+n.w : '-'}</td>
      <td><span class="badge ${n.st==='done'?'ok':n.st==='active'?'info':'bad'}">${esc(n.st)}</span></td>
      <td class="mono">${n.att}/${n.ret}/${n.cv}</td>
      <td class="mono">${fmtDur(n.dur)}</td>
      <td style="max-width:340px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;" title="${esc(n.sum || n.goal)}">${esc(n.sum || n.goal)}</td>
    </tr>
  `).join('');
  document.querySelectorAll('#nt-tbody tr').forEach(tr => tr.addEventListener('click', () => {
    state.selectedId = tr.dataset.id; switchTab('gantt'); renderGantt(); renderInspector();
  }));
}

// 8. Notes Tab (pure topology relation filters)
function renderNotes() {
  const relCounts = { all: DATA.notes.length, ancestor: 0, self_run: 0, self_sub: 0 };
  for (const nt of DATA.notes) {
    if (nt.rel === 'ancestor') relCounts.ancestor++;
    else if (nt.rel === 'self' && nt.scope === 'run') relCounts.self_run++;
    else if (nt.rel === 'self' && nt.scope === 'subtree') relCounts.self_sub++;
  }
  const fTabs = [
    ['all', `All (${relCounts.all})`],
    ['ancestor', `Parent->Child (${relCounts.ancestor})`],
    ['self_run', `Self run (${relCounts.self_run})`],
    ['self_sub', `Self subtree (${relCounts.self_sub})`],
  ];
  document.getElementById('note-rel-filters').innerHTML = fTabs.map(([k, lbl]) =>
    `<button class="pill ${state.noteRel===k?'active':''}" data-k="${k}">${esc(lbl)}</button>`
  ).join('');
  document.querySelectorAll('#note-rel-filters .pill').forEach(b => b.addEventListener('click', () => {
    state.noteRel = b.dataset.k; renderNotes();
  }));

  const list = DATA.notes.filter(nt => {
    if (state.noteRel === 'ancestor') return nt.rel === 'ancestor';
    if (state.noteRel === 'self_run') return nt.rel === 'self' && nt.scope === 'run';
    if (state.noteRel === 'self_sub') return nt.rel === 'self' && nt.scope === 'subtree';
    return true;
  });
  document.getElementById('notes-list').innerHTML = list.map(nt => `
    <div class="note-card">
      <div style="display:flex;justify-content:space-between;flex-wrap:wrap;gap:6px;align-items:center;">
        <div style="display:flex;gap:5px;flex-wrap:wrap;align-items:center;">
          <strong class="mono">${esc(nt.id)}</strong>
          ${nt.rel==='ancestor' ? `<span class="badge warn">parent-&gt;child (${esc(nt.author)}-&gt;${esc(nt.nid)})</span>` : `<span class="badge">${esc(nt.rel)}</span>`}
          <span class="badge info">${esc(nt.scope)}</span>
          <span class="mono" style="font-size:11.5px;">${esc(nt.topic)}</span>
        </div>
        <div class="mono muted" style="font-size:11px;">by ${esc(nt.author)} on ${esc(nt.nid)} · ${esc(nt.ts_str)}</div>
      </div>
      <div class="note-body">${esc(prettyBody(nt.body))}</div>
    </div>
  `).join('');
}

// 9. Events Tab
function initEventsTab() {
  const types = Array.from(new Set(DATA.events.map(e => e[2]))).sort();
  const sel = document.getElementById('ev-type');
  sel.innerHTML = `<option value="all">All event types (${DATA.events.length})</option>` + types.map(t => `<option value="${t}">${t}</option>`).join('');
  sel.addEventListener('change', renderEvents);
  document.getElementById('ev-q').addEventListener('input', renderEvents);
  renderEvents();
}
function renderEvents() {
  const t = document.getElementById('ev-type').value;
  const q = (document.getElementById('ev-q').value || '').trim().toLowerCase();
  const list = DATA.events.filter(e => (t === 'all' || e[2] === t) && (!q || e[3].toLowerCase().includes(q) || e[4].toLowerCase().includes(q) || e[5].toLowerCase().includes(q)));
  document.getElementById('ev-count').textContent = `Showing ${Math.min(list.length, 300)} / ${list.length}`;
  document.getElementById('ev-tbody').innerHTML = list.slice(0, 300).map(e => `
    <tr>
      <td class="mono muted">${e[0]}</td>
      <td class="mono">${fmtClock(e[1])}</td>
      <td class="mono">${esc(e[2])}</td>
      <td class="mono"><b>${esc(e[3])}</b></td>
      <td class="mono muted">${esc(e[4])}</td>
      <td style="max-width:300px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;" title="${esc(e[5])}">${esc(e[5])}</td>
    </tr>
  `).join('');
}

function switchTab(name) {
  document.querySelectorAll('.tab-btn').forEach(b => b.classList.toggle('active', b.dataset.tab === name));
  document.querySelectorAll('.panel').forEach(p => p.classList.toggle('active', p.id === 'panel-' + name));
}
document.querySelectorAll('.tab-btn').forEach(b => b.addEventListener('click', () => switchTab(b.dataset.tab)));
document.getElementById('f-q').addEventListener('input', e => { state.q = e.target.value; renderGantt(); });
document.getElementById('nt-q').addEventListener('input', renderNodeTable);
document.getElementById('gap-toggle').addEventListener('click', () => {
  state.compressGaps = !state.compressGaps;
  renderHeaderAndKpis();
  renderConcurrencyChart();
  renderGanttFilters();
  renderGantt();
});

// Boot
renderHeaderAndKpis();
renderConcurrencyChart();
renderLeads();
renderInterventions();
renderGanttFilters();
renderGantt();
renderInspector();
renderNodeTable();
renderNotes();
initEventsTab();
</script>
</body>
</html>
"""


def main() -> None:
    parser = argparse.ArgumentParser(
        description="Generate a self-contained static HTML trace report from a Vill-V SQLite DB."
    )
    parser.add_argument("db", help="Path to villv.db (or a state directory containing villv.db)")
    parser.add_argument("output", nargs="?", help="Output HTML path (defaults to <db_dir>/trace.html)")
    parser.add_argument("--run", dest="run_id", default=None, help="Run ID to export (defaults to latest run)")
    parser.add_argument(
        "--gap-minutes",
        type=float,
        default=30.0,
        help="Compress zero-event quiescent gaps longer than N minutes (default: 30)",
    )
    parser.add_argument("--utc", action="store_true", help="Display timestamps in UTC instead of local timezone")
    parser.add_argument("--tz-offset", type=float, default=None, help="Explicit UTC offset in hours (e.g. 8, -5)")
    args = parser.parse_args()

    db_path = resolve_db_path(args.db)
    if not os.path.isfile(db_path):
        raise SystemExit(f"Error: SQLite database not found at {db_path}")

    out_path = args.output or os.path.join(os.path.dirname(os.path.abspath(db_path)), "trace.html")
    tz, tz_offset_sec, tz_label = resolve_timezone(args.utc, args.tz_offset)

    trace = extract_trace(
        db_path=db_path,
        run_id=args.run_id,
        gap_threshold_sec=max(1.0, args.gap_minutes * 60.0),
        tz=tz,
        tz_offset_sec=tz_offset_sec,
        tz_label=tz_label,
    )
    title = trace["meta"]["goal"] or trace["meta"]["run_id"]
    payload = json.dumps(trace, ensure_ascii=False, separators=(",", ":")).replace("</script>", "<\\/script>")
    html = HTML_TEMPLATE.replace("__TITLE__", title).replace("__DATA_JSON__", payload)
    os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
    with open(out_path, "w", encoding="utf-8") as f:
        f.write(html)

    m = trace["meta"]
    print(
        f"Wrote {out_path} ({len(html.encode('utf-8')):,} bytes, "
        f"{m['total_nodes']} nodes, {m['total_events']} events, "
        f"{m['total_ext_notes']} ext_notes, {m['total_amends']} amends, "
        f"{m['total_asks']} asks, {len(trace['gaps'])} gaps)"
    )


if __name__ == "__main__":
    main()
