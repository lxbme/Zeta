#!/usr/bin/env python3
"""Validate frozen replay manifests, merge quality shards and compare paired arms.

Differences are candidate minus reference. No automatic release decision.
The ordinary Python implementation has no third-party dependencies. NumPy,
when available, accelerates the same paired draws and order statistics.
"""

import argparse
import json
import math
import random
import re
import sys
from collections import defaultdict

try:
    import numpy as np
except ImportError:
    np = None


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def integer(value, minimum=0):
    require(type(value) is int and minimum <= value <= 2**63-1, "invalid integer")
    return value


def digest(value):
    require(isinstance(value, str) and re.fullmatch("[a-f0-9]{64}", value), "invalid digest")


def pairs(report):
    return [row["pair"] for row in report["rows"]]


def key(p):
    return (p["id"], p["stage"], p["step"], p["schedule"])


COMMON = ("format", "mode", "suite", "seed", "rounds", "warmup", "cli")
PINNED = COMMON + ("requested", "learning", "identity")


def validate_manifest(manifest):
    m = manifest
    require(m["phase"] == "manifest" and m["format"] == 1 and m["rows"]
            and m["unavailable"] is None, "expected nonempty frozen manifest")
    require(integer(m["safety_failures"]) == 0, "outcome in manifest")
    require(m["shards"] == 1 and m["shard"] == 0, "partial manifest")
    ident = m["identity"]
    for k in ("suite", "cli"):
        digest(m[k])
    for k in ("worker", "assets"):
        digest(ident[k])
    for k in ("rounds", "seed", "warmup"):
        integer(m[k])
    require(m["mode"] in ("stream_replace", "preedit_popup")
            and m["learning"] in ("off", "explicit", "auto")
            and ident["release"] is True and ident["version"]
            and ident["mode"] == m["mode"] and ident["learning"] == m["learning"],
            "unexpected build or condition")
    if m["requested"] == "native":
        require(ident["backend"] == "native" and ident["assets"] == ident["digest"]
                and ident["schema"] is None, "wrong native backend")
    else:
        require(m["requested"] == "rime" and ident["backend"] == "librime"
                and ident["schema"] == "pinyin_simp" and m["learning"] == "off"
                and ident["digest"] is None, "unsupported Rime backend")
        digest(ident["deployment"])
    seen = set()
    roles = {}
    for r in m["rows"]:
        require(r["safety"] is None, "outcome in manifest")
        require(r["score"] is None and not r["times"] and r["state"] is None,
                "manifest contains outcomes")
        p = r["pair"]
        for k in ("id", "family", "intent"):
            digest(p[k])
        if p["template"] is not None:
            digest(p["template"])
        for k in ("chars", "keys"):
            integer(p[k], 1)
        integer(p["step"])
        require(p["stage"] in ("cold", "teach", "trained", "restart", "switch")
                and p["schedule"] in ("standard", "repeat", "varied")
                and p["group"] and p["variant"], "unknown schedule")
        require((p["variant"] in ("password", "terminal", "unknown"))
                == (p["group"] == "sensitive"), "inconsistent sensitive classification")
        role = (p["family"], p["stage"] == "teach")
        require(roles.setdefault(p["id"], role) == role, "role collision")
        require(key(p) not in seen, "duplicate pair")
        seen.add(key(p))


def validate_time(t, p):
    require(len(t["update_ns"]) == p["keys"], "missing incremental timing")
    for x in t["update_ns"] + t["menu_ns"]:
        integer(x, 1)
    total = (sum(t["update_ns"]) + sum(t["menu_ns"])
             + integer(t["boundary_ns"], 1) + integer(t["receipt_ns"]))
    require(total == integer(t["sequence_ns"], 1), "time accounting mismatch")


def validate(report, manifest):
    validate_manifest(manifest)
    r = report
    require(all(r[k] == manifest[k] for k in PINNED) and r["unavailable"] is None,
            "condition or asset drift")
    require(r["shards"] == 1 and r["shard"] == 0, "merge all shards first")
    require(pairs(r) == pairs(manifest), "missing or misordered expected pair")
    require(r["phase"] == ("timing" if r["rounds"] else "quality"), "wrong phase")
    integer(r["startup_ns"], 1)
    integer(r["elapsed_ns"], 1)
    require(integer(r["safety_failures"]) == sum(row["safety"] is not None for row in r["rows"]),
            "safety count mismatch")
    users = {}
    for row in r["rows"]:
        p = row["pair"]
        teach = p["stage"] == "teach"
        require(row["safety"] is None or
                (p["group"] == "protected" and row["safety"] == "protected_mismatch"),
                "unknown safety incident")
        if p["group"] == "sensitive":
            require(row["score"] is None and not row["times"] and row["state"] is None,
                    "sensitive dispatch")
            continue
        state = row["state"]
        digest(state["digest"])
        require(integer(state["immediate"]) <= integer(state["visible"])
                == integer(state["saved"]), "incomplete checkpoint")
        integer(state["rows"])
        require(len(row["times"]) == (1 if teach else r["rounds"] or 1),
                "missing timing")
        for t in row["times"]:
            validate_time(t, p)
        user = (p["family"], p["group"], p["schedule"])
        exposures, previous = users.get(user, (0, None))
        require(integer(row["exposures"]) == exposures, "exposure count mismatch")
        snapshot = (state["digest"], state["rows"], state["visible"])
        if p["stage"] == "cold" or r["learning"] == "off":
            require(snapshot[1:] == (0, 0), "nonempty cold or off snapshot")
        if previous and not teach:
            require(previous == snapshot, "probe trained or persistence failed")
        score = row["score"]
        if r["rounds"] and not teach:
            require(score is None, "rescored timing probe")
        else:
            require(score["safety"] == row["safety"], "unreported safety incident")
            if p["group"] == "protected":
                require(score["correct"] == (row["safety"] is None), "protected mismatch")
            for k in ("correct", "unconverted", "preserved", "committed"):
                require(type(score[k]) is bool, "missing outcome")
            for k in ("corrected", "target", "partial_only"):
                require(score[k] is None or type(score[k]) is bool, "invalid target")
            require(not (score["correct"] and score["unconverted"]), "impossible conversion")
            require(integer(score["page_size"]) <= 9, "invalid page")
            if score["rank"] is not None:
                require(integer(score["rank"], 1) <= score["page_size"] and not score["partial_only"],
                        "invalid first-screen rank")
            if score["extra"] is not None:
                integer(score["extra"])
            require((integer(score["receipts"]) > 0) == (row["times"][0]["receipt_ns"] > 0),
                    "receipt accounting mismatch")
            require(integer(score["pages"]) + integer(score["selections"])
                    == integer(score["attempts"]), "invalid action counts")
            if p["group"] == "no_echo" and r["mode"] == "stream_replace":
                require(score["preserved"] and score["unconverted"]
                        and not score["receipts"], "unsafe no-echo result")
            if teach and not score["correct"]:
                require(not score["receipts"] and (previous is None or snapshot == previous),
                        "failed teaching changed learning")
            if teach and score["correct"]:
                require(score["receipts"] == 1 and score["committed"], "unconfirmed teaching")
                exposures += 1
        users[user] = (exposures, snapshot)


def merge(parts, manifest):
    """Partition by source family in manifest order. Reject retries and holes."""
    validate_manifest(manifest)
    count = len(parts)
    require(count and not manifest["rounds"], "quality shards only")
    require(sorted(integer(x["shard"]) for x in parts) == list(range(count)),
            "duplicate or missing shard")
    indexed = {}
    owners = {}
    planned = [[] for _ in parts]
    for p in pairs(manifest):
        i = owners.setdefault(p["family"], len(owners) % count)
        planned[i].append(p)
    for part in parts:
        require(part["shards"] == count and part["phase"] == "quality"
                and part["unavailable"] is None
                and all(part[k] == manifest[k] for k in PINNED), "incompatible shard")
        require(part["rows"] and pairs(part) == planned[part["shard"]], "wrong partition")
        require(integer(part["safety_failures"]) ==
                sum(row["safety"] is not None for row in part["rows"]), "shard safety count")
        indexed.update((key(row["pair"]), row) for row in part["rows"])
    runs = [dict(shard=x["shard"], startup_ns=integer(x["startup_ns"], 1),
                 elapsed_ns=integer(x["elapsed_ns"], 1)) for x in parts]
    result = dict(parts[0], shard=0, shards=1, partitions=runs,
                  safety_failures=sum(x["safety_failures"] for x in parts),
                  startup_ns=sum(x["startup_ns"] for x in runs),
                  elapsed_ns=sum(x["elapsed_ns"] for x in runs),
                  rows=[indexed[key(p)] for p in pairs(manifest)])
    validate(result, manifest)
    return result


def direction(low, high, higher):
    require(math.isfinite(low) and math.isfinite(high) and low <= high, "invalid interval")
    if low <= 0 <= high:
        return "hold"
    return "better" if (low > 0) == higher else "worse"


def quantile(ordered, p):
    return ordered[math.ceil(len(ordered)*p/100)-1]


def summary(samples):
    if not samples:
        return None
    ordered = sorted(samples)
    return dict(count=len(ordered), p50=quantile(ordered, 50), p95=quantile(ordered, 95),
                p99=quantile(ordered, 99), maximum=ordered[-1])


class Draws:
    """One multiplicity matrix per stratum, reused across both arms and metrics."""

    def __init__(self, labels, draws, seed):
        self.ids = {}
        self.owners = [self.ids.setdefault(label, len(self.ids)) for label in labels]
        n = len(self.ids)
        self.weights = []
        if n <= 1:
            return
        rand = random.Random(seed)
        for _ in range(draws):
            counts = [0]*n
            for i in rand.choices(range(n), k=n):
                counts[i] += 1
            self.weights.append(counts)
        if np is not None:
            self.weights = np.asarray(self.weights, dtype=np.int64)

    def totals(self, values):
        aggregated = [0]*len(self.ids)
        for owner, x in zip(self.owners, values, strict=True):
            aggregated[owner] += x
        if np is not None:
            return self.weights @ np.asarray(aggregated, dtype=np.int64)
        return [sum(a*b for a, b in zip(aggregated, w)) for w in self.weights]

    def ratio(self, num, den, scale):
        bottom = self.totals(den)
        if 0 in bottom:
            return None
        return [scale*a/b for a, b in zip(self.totals(num), bottom)]

    def p95(self, buckets):
        # Recompute the nearest rank from every individual timing. A repeated
        # family contributes all its timings, never a percentile of percentiles.
        if np is None:
            ordered = sorted((v, f) for f, b in zip(self.owners, buckets) for v in b)
            result = []
            for w in self.weights:
                k = (sum(w[f] for _, f in ordered)*95+99)//100
                for v, f in ordered:
                    k -= w[f]
                    if k <= 0:
                        result.append(v)
                        break
            return result
        data = np.concatenate(buckets)
        order = np.argsort(data)
        owner = np.repeat(self.owners, [len(b) for b in buckets])[order]
        # Prefix counts indexed by family. Binary-search all bootstrap
        # quantiles together, avoiding a draw x raw-key tensor.
        prefix = np.zeros((len(order), len(self.ids)), dtype=np.int32)
        prefix[np.arange(len(order)), owner] = 1
        np.cumsum(prefix, axis=0, out=prefix)
        threshold = (self.weights @ prefix[-1] * 95 + 99)//100
        low = np.zeros(len(threshold), dtype=np.int64)
        high = low + len(order)-1
        while np.any(low < high):
            mid = (low + high)//2
            passed = (prefix[mid]*self.weights).sum(axis=1) >= threshold
            high = np.where(passed, mid, high)
            low = np.where(passed, low, mid+1)
        return data[order[low]].tolist()


def interval(metric, left, right, higher):
    if left is None or right is None:
        return
    samples = sorted(float(a-b) for a, b in zip(left, right, strict=True))
    lo, hi = quantile(samples, 2.5), quantile(samples, 97.5)
    metric.update(interval=[lo, hi], direction=direction(lo, hi, higher) if lo < hi else "hold")


def rate(groups, a, b, den_a=None, den_b=None, scale=1, higher=True):
    metric = dict(interval=None, direction="hold", delta=None)
    if None in a or None in b:
        metric.update(missing_candidate=a.count(None), missing_reference=b.count(None))
        for name, values, den in [("candidate", a, den_a), ("reference", b, den_b)]:
            known = [i for i, v in enumerate(values) if v is not None]
            metric[name] = dict(known_numerator=sum(values[i] for i in known),
                                known_denominator=sum(den[i] for i in known) if den else len(known))
        return metric
    if den_a is None:
        den_a = den_b = [1]*len(a)
        metric.update(wins=sum(x > y if higher else x < y for x, y in zip(a, b)),
                      losses=sum(x < y if higher else x > y for x, y in zip(a, b)))
    for name, values, den in [("candidate", a, den_a), ("reference", b, den_b)]:
        metric[name] = dict(numerator=sum(values), denominator=sum(den),
                            rate=scale*sum(values)/sum(den) if sum(den) else None)
    if not sum(den_a) or not sum(den_b):
        return metric
    metric["delta"] = metric["candidate"]["rate"] - metric["reference"]["rate"]
    if len(groups.ids) > 1:
        interval(metric, groups.ratio(a, den_a, scale), groups.ratio(b, den_b, scale), higher)
    return metric


def quality(groups, rows_a, rows_b, cold_a, cold_b):
    a, b = [[r["score"] for r in rows] for rows in (rows_a, rows_b)]
    metrics = {}
    for name, lookup, higher in [
            ("top1", lambda s:s["correct"], True),
            ("first_screen", lambda s: (s["rank"] is not None) if s["page_size"] else None, True),
            ("partial_only", lambda s: s["partial_only"] if s["page_size"] else None, False),
            ("needs_correction", lambda s:not s["correct"], False),
            ("unconverted", lambda s:s["unconverted"], False),
            ("spelling_edit", lambda s:s["corrected"], False),
            ("target", lambda s:s["target"], True)]:
        metrics[name] = rate(groups, list(map(lookup, a)), list(map(lookup, b)), higher=higher)
    chars = [r["pair"]["chars"] for r in rows_a]
    metrics["extra_per_100"] = rate(groups, [x["extra"] for x in a], [x["extra"] for x in b],
                                    chars, chars, 100, False)
    metrics["attempts_per_100"] = rate(groups, [x["attempts"] for x in a],
                                       [x["attempts"] for x in b], chars, chars, 100, False)
    if cold_a is not None:
        metrics["harm_after_training"] = rate(
            groups, [c and not x["correct"] for c, x in zip(cold_a, a)],
            [c and not x["correct"] for c, x in zip(cold_b, b)], cold_a, cold_b, 1, False)
        # Same probe after natural support. This is a repeated need for
        # correction, not a count of observed human interventions.
        metrics["repeat_need"] = rate(
            groups, [not c and not x["correct"] for c, x in zip(cold_a, a)],
            [not c and not x["correct"] for c, x in zip(cold_b, b)],
            [not c for c in cold_a], [not c for c in cold_b], 1, False)
    previously_right = [x["correct"] for x in b]
    metrics["newly_wrong"] = rate(groups, [ok and not x["correct"] for ok, x in zip(previously_right, a)],
                                  [0]*len(a), previously_right, previously_right, 1, False)
    return metrics


def timings(groups, rows_a, rows_b):
    metrics = {}
    for name in ("first_ns", "update_ns", "boundary_ns", "receipt_ns", "sequence_ns"):
        def samples(row):
            for t in row["times"]:
                if name == "first_ns":
                    yield t["update_ns"][0]
                elif name == "update_ns":
                    yield from t[name]
                elif t[name]:
                    yield t[name]
        a, b = [[[v for v in samples(r)] for r in rows] for rows in (rows_a, rows_b)]
        left, right = [summary([v for bucket in arm for v in bucket]) for arm in (a, b)]
        metric = dict(candidate=left, reference=right, delta=None, interval=None, direction="hold")
        if all(x and len(x) == len(y) for x, y in zip(a, b)):
            metric["delta"] = left["p95"] - right["p95"]
            if len(groups.ids) > 1:
                interval(metric, groups.p95(a), groups.p95(b), False)
        metrics[name] = metric
    return metrics


def training_histories(report):
    """Include the current presentation for a teaching row, all prior ones for a probe."""
    histories = defaultdict(list)
    accepted = {}
    for row in report["rows"]:
        p = row["pair"]
        history = histories[p["family"], p["group"], p["schedule"]]
        if p["stage"] == "teach":
            require(p["step"] == len(history)+1, "out-of-order teaching")
            # A later successful exposure cannot silently stand in for
            # an earlier failure, even with identical cumulative counts.
            history.append((p["step"], p["id"] if row["score"]["correct"] else None))
        else:
            require(p["step"] == len(history), "out-of-order probe")
        accepted[key(p)] = tuple(history)
    return accepted


def compare(candidate, reference, candidate_manifest, reference_manifest,
            draws=10_000, *, schedules=False):
    """Compare conforming matched arms. The caller freezes both manifests first."""
    integer(draws, 1)
    x, y = candidate, reference
    validate(x, candidate_manifest)
    validate(y, reference_manifest)
    require(all(x[k] == y[k] for k in COMMON) and pairs(x) == pairs(y), "unpaired inputs")
    require(x["identity"]["worker"] == y["identity"]["worker"], "worker drift")
    if x["requested"] == y["requested"]:
        for k in ("digest", "assets", "schema", "deployment", "version"):
            require(x["identity"][k] == y["identity"][k], "unpaired assets")
    else:
        require(x["learning"] == y["learning"] == "off", "unmatched learning policies")
    paired = list(zip(x["rows"], y["rows"], strict=True))
    if schedules:
        require(all(x[k] == y[k] for k in PINNED), "unmatched schedule conditions")
        def schedule(report, arm):
            return {key(r["pair"])[:-1]: r for r in report["rows"]
                    if r["pair"]["schedule"] == arm and r["pair"]["stage"] != "teach"}
        varied, repeat = schedule(x, "varied"), schedule(y, "repeat")
        require(varied and varied.keys() == repeat.keys(), "unpaired mining arms")
        paired = [(v, repeat[k]) for k, v in varied.items()]
    hx, hy = training_histories(x), training_histories(y)
    strata = defaultdict(list)
    cold = {}
    first = {}
    skipped = 0
    for a, b in paired:
        p = a["pair"]
        if p["group"] == "sensitive":
            skipped += 1
            continue
        k = (p["id"], p["schedule"])
        if p["stage"] == "cold" and not x["rounds"]:
            cold[k] = (a["score"]["correct"], b["score"]["correct"])
            first[k] = [0 if hit else None for hit in cold[k]]
        if p["stage"] == "trained" and not x["rounds"]:
            for i, r in enumerate((a, b)):
                if first[k][i] is None and r["score"]["correct"]:
                    exposures = r["exposures"]
                    first[k][i] = min(exposures, 1) if r["pair"]["schedule"] == "repeat" else exposures
        if p["stage"] == "teach" and x["rounds"]:
            continue
        strata[(p["group"], p["variant"], p["stage"], p["step"], p["schedule"])].append((a, b))
    require(strata, "no measurable pairs")
    result = []
    for (name, variant, stage, step, arm), records in strata.items():
        left, right = zip(*records)
        keys = [(r["pair"]["id"], arm) for r in left]
        unequal = sum(hx[key(a["pair"])] != hy[key(b["pair"])] for a, b in records)
        groups = dict(group=name, variant=variant, stage=stage, step=step,
                      comparison="intended_treatment", unequal_histories=unequal,
                      equal_training=not unequal and not schedules,
                      safety_failures=[sum(row["safety"] is not None for row in side)
                                       for side in (left, right)],
                      schedule="varied_vs_repeat" if schedules else arm,
                      count=len(keys), families=len({r["pair"]["family"] for r in left}))
        if stage == "restart" and not x["rounds"]:
            groups["first_hit_exposures"] = [
                [first[k][i] for k in keys] for i in (0, 1)]
            groups["support_successes"] = [[r["exposures"] for r in side]
                                            for side in (left, right)]
        if not x["rounds"] and any(r["pair"]["membership"] for r in left):
            groups["base_membership"] = {}
            for backend in ("native", "pinyin_simp"):
                seen = [r["pair"]["membership"].get(backend) for r in left]
                groups["base_membership"][backend] = {
                    label: dict(count=seen.count(value),
                                candidate_correct=sum(v is value and r["score"]["correct"]
                                                      for v, r in zip(seen, left)),
                                reference_correct=sum(v is value and r["score"]["correct"]
                                                      for v, r in zip(seen, right)))
                    for label, value in (("present", True), ("absent", False), ("unknown", None))
                }
        for label in ("family", "template"):
            labels = [r["pair"][label] for r in left]
            if label == "template" and None in labels:
                continue
            block = Draws(labels, draws, x["seed"])
            if x["rounds"]:
                metrics = timings(block, left, right)
            else:
                ca, cb = (None, None)
                if stage in ("trained", "switch", "restart"):
                    ca, cb = zip(*(cold[k] for k in keys))
                metrics = quality(block, left, right, ca, cb)
            groups["metrics" if label == "family" else "by_template"] = metrics
            if label == "template":
                groups["templates"] = len(block.ids)
        result.append(groups)
    return dict(groups=result, phase=x["phase"], draws=draws, seed=x["seed"],
                equal_training=all(g["equal_training"] for g in result),
                comparison="intended_treatment",
                safety_failures=[x["safety_failures"], y["safety_failures"]],
                rounds=x["rounds"], warmup=x["warmup"],
                suite=x["suite"], mode=x["mode"], bypassed=skipped,
                candidate=x["identity"], reference=y["identity"], presentation=None)


def load(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    commands = ap.add_subparsers(dest="command", required=True)
    check = commands.add_parser("compare")
    check.add_argument("candidate")
    check.add_argument("reference")
    check.add_argument("candidate_manifest")
    check.add_argument("reference_manifest")
    check.add_argument("--schedules", action="store_true")
    assemble = commands.add_parser("merge")
    assemble.add_argument("manifest")
    assemble.add_argument("shards", nargs="+")
    args = ap.parse_args()
    try:
        if args.command == "compare":
            result = compare(load(args.candidate), load(args.reference),
                             load(args.candidate_manifest), load(args.reference_manifest),
                             schedules=args.schedules)
        else:
            result = merge([load(s) for s in args.shards], load(args.manifest))
    except (ValueError, TypeError, KeyError, IndexError, OSError):
        ap.error("incomplete, invalid or incompatible replay evidence")
    json.dump(result, sys.stdout, allow_nan=False, separators=(",", ":"))
    print()


if __name__ == "__main__":
    main()
