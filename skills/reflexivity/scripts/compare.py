"""Compare explicitly selected beta.4+ (schema v3/v4) trace files. Durations are in milliseconds."""

import argparse
import json
from collections import Counter
from pathlib import Path


def read_trace(path):
    envelope = json.loads(path.read_bytes())
    if (
        not isinstance(envelope, dict)
        or envelope.get("command") != "trace"
        or envelope.get("ok") is not True
        or not isinstance(envelope.get("data"), dict)
        or not isinstance(envelope["data"].get("nodes"), list)
    ):
        raise ValueError(f"{path} must contain a successful vlv trace JSON snapshot, not an export receipt")
    return envelope["data"]


def describe(path, trace):
    nodes = trace["nodes"]
    index = {node["node_id"]: node for node in nodes}
    window, summary = trace["window"], trace["summary"]
    parents = []
    for node in nodes:
        if not node["child_ids"]:
            continue
        children = [index[child_id] for child_id in node["child_ids"]]
        closed = all(item["status"] in ("done", "cancelled") for item in [node, *children])
        parents.append({
            "node": node["node_id"],
            "key": node["idempotency_key"],
            "depth": node["depth"],
            "children": len(children),
            "claimed_children": sum(bool(child["intervals"]) for child in children),
            "child_reports": sum(len(child["report_revisions"]) for child in children),
            "after_last_child_ms": (
                node["updated_offset_ms"] - max(child["updated_offset_ms"] for child in children)
                if closed else None
            ),
        })
    return {
        "file": str(path),
        "source": trace["source"]["state_dir"],
        "run_id": trace["run"]["run_id"],
        "root_status": trace["run"]["root_status"],
        "start": window["start_at"],
        "cutoff": window["cutoff_at"],
        "seq": window["last_event_seq"],
        "wall_ms": window["wall_ms"],
        "events": summary["events"]["total"],
        "by_depth": dict(sorted(Counter(node["depth"] for node in nodes).items())),
        "node_count": trace["tree"]["total_nodes"],
        "leaf_count": trace["tree"]["non_root_leaves"],
        "claim_peak": summary["claim_concurrency"]["peak"],
        "open_claims": summary["open_claim_interval_count"],
        "dependencies": summary["dependencies"]["current_edges"],
        "notes": summary["notes"]["total"],
        "asks": summary["asks"]["total"],
        "retries": summary["retries"]["total_node_retries"],
        "parents": parents,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("traces", nargs="+", type=Path)
    args = parser.parse_args()
    results = [describe(path, read_trace(path)) for path in args.traces]
    print(json.dumps(sorted(results, key=lambda item: (item["start"], item["seq"], item["file"])), ensure_ascii=False, indent=2))
