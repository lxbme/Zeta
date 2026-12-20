#!/usr/bin/env python3
"""Validate frozen replay manifests, merge quality shards and compare paired arms.

Differences are candidate minus reference. A trial verdict changes no settings.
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
    metric = dict(interval=None, direction="hold", delta=None, paired_differences=None)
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
    # Equal totals can hide compensating changes. Count paired disagreements
    # before removing row identities, including changes in eligibility.
    metric["paired_differences"] = sum(
        x != y or u != v for x, y, u, v in zip(a, b, den_a, den_b, strict=True))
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


# The gate consumes anonymous aggregates, never a suite or a user profile.
# "baseline" is the independent pre-run registration. It pins BOTH backends,
# each expected manifest, and the strata before outcomes are available.
MODES = ("stream_replace", "preedit_popup")
PHASES = {"quality": (0, 0), "timing": (3, 30)}
CONTRASTS = {
    "native_off_vs_rime_off": ("native_off", "rime_off"),
    "native_auto_vs_explicit": ("native_auto", "native_explicit"),
    "native_auto_vs_off": ("native_auto", "native_off"),
    "native_explicit_vs_off": ("native_explicit", "native_off"),
    "native_auto_varied_vs_repeat": ("native_auto", "native_auto"),
}
INCIDENTS = ("wrong_target", "lost_keys", "lost_boundary", "duplicate", "bad_delete",
             "suffix_only", "private_ipc", "sensitive_learning", "unverified_learning",
             "duplicate_learning", "unsafe_replay")
PROOF = ("in_flight", "target_lost", "old_intact", "new_unchanged", "no_replay", "no_learning")


def _cancellations(summary):
    # Lost keys are never offset by a cancellation total. A cancellation is
    # reported separately, once per press proven in flight when its target died.
    proofs = summary["cancellations"]
    require(isinstance(proofs, list), "invalid cancellation evidence")
    presses = set()
    for event in proofs:
        case = event["case"]
        require(isinstance(case, str) and case and all(event[k] is True for k in PROOF),
                "unproven target loss")
        presses.add((case, integer(event["press"])))
    require(len(presses) == len(proofs) == integer(summary["cancelled_presses"])
            and len({case for case, _ in presses}) == integer(summary["cancellation_cases"]),
            "inconsistent cancellations")


def _unsafe(value):
    """Scan even partial reports before attempting identity or completeness checks."""
    pending = [value]
    while pending:
        item = pending.pop()
        if isinstance(item, list):
            pending.extend(item)
        elif isinstance(item, dict):
            pending.extend(item.values())
            counts = item.get("safety_failures", [])
            if not isinstance(counts, list):
                counts = [counts]
            counts = counts + [item.get(k) for k in (*INCIDENTS, "uncertain_presses")]
            if any(type(n) is int and n > 0 for n in counts):
                return True
            if (item.get("fatal_safety") in ("WrongTarget", "ReplacementRange", "NoEcho",
                                             "ProtectedMismatch", "ProbePublication")
                    or item.get("safety") == "protected_mismatch"
                    or isinstance(item.get("violations"), list) and item["violations"]):
                return True
            totals = (item.get("cancelled_presses"), item.get("cancellation_cases"))
            if any(type(n) is int and n > 0 for n in totals) or item.get("cancellations"):
                try:
                    _cancellations(item)
                except (ValueError, KeyError, TypeError):
                    return True
    return False


def _index(records, *fields):
    require(isinstance(records, list) and records, "empty evidence")
    indexed = {tuple(r[k] for k in fields): r for r in records}
    require(len(records) == len(indexed), "duplicate evidence")
    return indexed


def _number(value):
    require(type(value) in (int, float) and math.isfinite(value), "invalid measurement")
    return value


def _latency(s, minimum=30):
    integer(s["count"], minimum)
    values = [integer(s[k], 1) for k in ("p50", "p95", "p99", "maximum")]
    require(values == sorted(values), "invalid duration quantiles")
    return values[1]


def _quality_control(metric, name, count, native_cold, both_off):
    """Recognize structural controls without assigning them an improvement."""
    a, b = metric["candidate"], metric["reference"]
    changed = integer(metric["paired_differences"])
    require(changed <= count, "invalid discordance")
    n, m = a["numerator"], b["numerator"]
    d, e = a["denominator"], b["denominator"]
    if name in ("top1", "first_screen", "unconverted"):
        wins, losses = integer(metric["wins"]), integer(metric["losses"])
        require(wins + losses == changed <= min(n+m, 2*count-n-m) and
                wins - losses == (m - n if name == "unconverted" else n - m),
                "inconsistent paired counts")
    if name in ("repeat_need", "harm_after_training"):
        require(changed >= max(abs(d-e), abs(n-m)), "inconsistent paired populations")
    if not changed:
        require((n, d, a["rate"]) == (m, e, b["rate"]), "contradictory equality")
    if native_cold:
        # Each native profile is empty here. The learning policy has not run.
        require(not changed, "native cold predictions differ")
        return True
    if name == "harm_after_training" and n == m == 0:
        return True
    if name == "repeat_need" and both_off and n == d and m == e:
        return True
    return not changed and name in ("first_screen", "unconverted", "extra_per_100")


def _paired(metric, name, count, *, native_cold=False, both_off=False):
    """Check the reported estimand, its sign and its interval independently."""
    a, b = metric["candidate"], metric["reference"]
    higher = name in ("top1", "first_screen")
    control = False
    for side in ("candidate", "reference"):
        require(integer(metric.get("missing_" + side, 0)) == 0, "partial comparison")
    if name.endswith("_ns"):
        delta = _latency(a, count) - _latency(b, count)
        require(a["count"] == b["count"] == count, "unpaired timing")
    else:
        for side in (a, b):
            n = integer(side["numerator"])
            d = integer(side["denominator"], 1)
            if name == "extra_per_100":
                require(d >= count and d == a["denominator"], "character mismatch")
                n *= 100
            else:
                require(n <= d and d <= count, "impossible rate")
                if name not in ("repeat_need", "harm_after_training"):
                    require(d == count, "partial rate")
            require(math.isclose(_number(side["rate"]), n/d), "rate mismatch")
        delta = a["rate"] - b["rate"]
        control = _quality_control(metric, name, count, native_cold, both_off)
    require(math.isclose(_number(metric["delta"]), delta, abs_tol=1e-12), "wrong delta")
    lo, hi = map(_number, metric["interval"])
    if control:
        require(lo == hi == delta == metric["delta"] == 0 and metric["direction"] == "hold",
                "unverified control parity")
        return False
    require(lo < hi, "degenerate or reversed interval")
    if not name.endswith("_ns") and name != "extra_per_100":
        require(-1 <= lo and hi <= 1, "impossible interval")
    trend = direction(lo, hi, higher)
    require(trend != "hold" and trend == metric["direction"], "uncertain comparison")
    require(delta != 0 and ((delta > 0) == higher) == (trend == "better"),
            "contradictory comparison")
    return trend == "worse"


def _check_identity(observed, pinned):
    require(observed == pinned and pinned["platform"] in ("hyprland", "sway", "niri"),
            "wrong release or platform")
    for k in ("machine", "version", "librime_version"):
        require(isinstance(pinned[k], str) and pinned[k], "missing host or version")
    require(re.fullmatch("[0-9a-f]{40}", pinned["commit"]), "missing commit")
    for k in ("cli", "worker", "frontend", "comparator", "native_assets", "rime_assets",
              "rime_deployment", "quality_suite", "timing_suite", "registration", "reservation"):
        digest(pinned[k])
    require(pinned["quality_suite"] != pinned["timing_suite"], "mixed populations")


def _arm(arm, plan, pins, name):
    phase, mode = arm["phase"], arm["mode"]
    native = arm["requested"] == "native"
    ident = dict(backend="native" if native else "librime", learning=arm["learning"],
                 mode=mode, release=True, version=pins["version"], worker=pins["worker"],
                 assets=pins["native_assets" if native else "rime_assets"],
                 digest=pins["native_assets"] if native else None,
                 schema=None if native else "pinyin_simp",
                 deployment=None if native else pins["rime_deployment"])
    require(arm["identity"] == ident and arm["identity"]["release"] is True
            and arm["suite_sha256"] == pins[phase+"_suite"], "wrong backend or deployment")
    if not native:
        require(arm["librime_version"] == pins["librime_version"], "wrong librime version")
    for field, pin in [("order_sha256", plan["order_sha256"]),
                       ("manifest_sha256", plan["manifests"][mode+"/"+name])]:
        digest(pin)
        require(arm[field] == pin, "unregistered result")
    integer(arm["startup_ns"], 1)
    integer(arm["elapsed_ns"], 1)
    require(arm["status"] == "validated" and integer(arm["exit_code"]) == 0
            and arm["fatal_safety"] is None and integer(arm["safety_failures"]) == 0
            and all(arm["validation"][k] is True for k in
                    ("manifest", "population", "order", "backend", "assets", "checkpoints",
                     "timings", "isolation")), "incomplete arm")
    require((integer(arm["warmup"]), integer(arm["rounds"])) == PHASES[phase]
            and integer(arm["seed"]) == 1 and arm["execution"] in ("serial", "partitioned")
            and (phase == "quality" or arm["execution"] == "serial"), "invalid experiment")
    counts = arm["observed"]
    for k in ("rows", "bypassed", "teach", "probes", "observations", "basic_keys_per_pass"):
        require(integer(counts[k]) == integer(plan["expected"][k]), "arm coverage")
    require(counts["rows"] == counts["teach"] + counts["probes"] + counts["bypassed"]
            and counts["basic_keys_per_pass"] >= 2 * counts["probes"] > 0
            and counts["observations"] == counts["probes"] * (arm["rounds"] or 1)
            and integer(counts["teach_accepted"]) + integer(counts["teach_failed"])
            == counts["teach"] > 0, "invalid population")
    return ident


STRATUM = ("group", "variant", "stage", "step", "schedule")


def _strata(plan, phase):
    result = {}
    for k, row in _index(plan["strata"], *STRATUM).items():
        group, variant, stage, step, arm = k
        require(group and variant and stage in ("cold", "teach", "trained", "switch", "restart")
                and arm in ("standard", "varied", "repeat"), "invalid group")
        integer(step)
        if group == "sensitive" or stage == "teach" and phase == "timing":
            continue
        n = integer(row["count"], 1)
        updates = integer(row["expected_updates_per_pass"], n) if phase == "timing" else None
        result[k] = (n, integer(row["families"], 1), updates)
    e = plan["expected"]
    require(sum(n for n, _, _ in result.values()) ==
            e["probes"] + (e["teach"] if phase == "quality" else 0), "incomplete plan")
    if phase == "timing":
        # One boundary per probe. The manifest pins every other key by stratum.
        require(sum(n + updates for n, _, updates in result.values()) == e["basic_keys_per_pass"],
                "incomplete update registration")
    return result


def _observations(group, side):
    """Only arm-local observations are reusable across different opponents."""
    def fields(mapping):
        require(isinstance(mapping, dict), "invalid arm observations")
        return mapping.items()

    metrics = {}
    for name, metric in fields(group["metrics"]):
        if name == "newly_wrong":  # Conditional on this comparison's reference.
            continue
        value = metric[side]
        if not name.endswith("_ns"):
            # rate() emits known counts for BOTH arms when either has a missing
            # value. Compare the same counts even if only the opponent changed.
            partial = integer(metric.get("missing_candidate", 0)) + integer(
                metric.get("missing_reference", 0))
            if partial:
                require(not any(k in value for k in ("numerator", "denominator", "rate")),
                        "complete observation in partial comparison")
            else:
                require("known_numerator" not in value and "known_denominator" not in value,
                        "partial observation in complete comparison")
            prefix = "known_" if partial else ""
            value = (integer(value[prefix+"numerator"]), integer(value[prefix+"denominator"]),
                     integer(metric["missing_"+side]) if partial else 0)
        metrics[name] = value
    membership = {
        backend: {label: (row["count"], row[side+"_correct"]) for label, row in fields(buckets)}
        for backend, buckets in fields(group.get("base_membership", {}))
    }
    histograms = {name: pair[side] for name, pair in fields(group.get("histograms", {}))}
    return metrics, membership, histograms


def _comparison(pair, identities, plan, pins, x, y, strata, seen):
    phase = pair["phase"]
    schedules = x == y
    require(pair["candidate"] == identities[x] and pair["reference"] == identities[y]
            and pair["suite"] == pins[phase+"_suite"] and pair["analysis"] == "primary"
            and pair["status"] == "validated" and pair["comparison"] == "intended_treatment"
            and pair["presentation"] is None and integer(pair["seed"]) == 1
            and integer(pair["draws"]) == 10_000 and
            (integer(pair["warmup"]), integer(pair["rounds"])) == PHASES[phase]
            and integer(pair["bypassed"]) == (0 if schedules else plan["expected"]["bypassed"])
            and [integer(n) for n in pair["safety_failures"]] == [0, 0],
            "incompatible paired results")
    planned = strata
    if schedules:
        planned = {k[:-1]+("varied_vs_repeat",): v for k, v in strata.items()
                   if k[-1] == "varied" and k[2] != "teach"}
        require(planned == {k[:-1]+("varied_vs_repeat",): v for k, v in strata.items()
                            if k[-1] == "repeat" and k[2] != "teach"}, "unpaired schedules")
    observed = _index(pair["groups"], *STRATUM)
    require(planned.keys() == observed.keys(), "missing paired groups")
    require(pair["equal_training"] is (not schedules), "unmatched training histories")
    worse = False
    transfer = False
    for key, g in observed.items():
        group, variant, stage, step, _ = key
        n, families, updates = planned[key]
        require(integer(g["step"]) == step and integer(g["count"]) == n
                and integer(g["families"]) == families <= n
                and g["comparison"] == "intended_treatment"
                and [integer(n) for n in g["safety_failures"]] == [0, 0]
                and g["equal_training"] is (not schedules)
                and integer(g["unequal_histories"]) <= (n if schedules else 0),
                "unpaired observations")
        for side, name, schedule in (("candidate", x, "varied"), ("reference", y, "repeat")):
            arm_key = (name, key[:-1]+(schedule,) if schedules else key)
            values = _observations(g, side)
            require(seen.setdefault(arm_key, values) == values, "inconsistent reused arm")
            if phase == "timing":
                for metric in ("first_ns", "update_ns", "boundary_ns", "sequence_ns"):
                    expected = updates if metric == "update_ns" else n
                    require(integer(g["metrics"][metric][side]["count"]) == expected*pair["rounds"],
                            "wrong timing population")
        # These controls are retained for safety/coverage, outside the
        # unseen-transfer estimand. The schedule contrast is diagnostic.
        if schedules or stage == "teach" or variant == "recall" or group in ("protected", "no_echo"):
            continue
        require(families > 1, "insufficient independent families")
        trained = stage in ("trained", "restart", "switch")
        transfer |= trained
        if phase == "timing":
            metrics = ["first_ns", "update_ns", "boundary_ns", "sequence_ns"]
        else:
            metrics = ["top1", "first_screen", "unconverted", "extra_per_100"]
            if trained:
                metrics.extend(["repeat_need", "harm_after_training"])
                # The denominators split exactly these probes by their cold
                # outcome. Harm and repeated misses exhaust today's errors.
                cold = observed[(group, variant, "cold", 0, key[-1])]["metrics"]
                for side in ("candidate", "reference"):
                    harm = g["metrics"]["harm_after_training"][side]
                    repeat = g["metrics"]["repeat_need"][side]
                    require(harm["denominator"] == cold["top1"][side]["numerator"]
                            and harm["denominator"] + repeat["denominator"] == n
                            and harm["numerator"] + repeat["numerator"]
                            == n - g["metrics"]["top1"][side]["numerator"],
                            "inconsistent transfer populations")
                # At either structural extreme the numerator is fixed by
                # eligibility. Every difference must be a cold disagreement.
                for name in ("harm_after_training", "repeat_need"):
                    metric = g["metrics"][name]
                    if all(metric[side]["rate"] == int(name == "repeat_need")
                           for side in ("candidate", "reference")):
                        require(metric["paired_differences"] == cold["top1"]["paired_differences"],
                                "control population drift")
        native_cold = stage == "cold" and y != "rime_off"
        both_off = x == "native_off" and y == "rime_off"
        for name in metrics:
            sample_count = (updates if name == "update_ns" else n) * (pair["rounds"] or 1)
            primary = g["metrics"][name]
            regression = _paired(primary, name, sample_count, native_cold=native_cold,
                                 both_off=both_off)
            worse |= regression
            if "by_template" in g or "templates" in g:
                require(integer(g["templates"], 2) <= n, "insufficient template coverage")
                alternate = g["by_template"][name]
                require(all(alternate[k] == primary[k] for k in ("candidate", "reference"))
                        and (phase == "timing" or
                             alternate["paired_differences"] == primary["paired_differences"]),
                        "template population drift")
                # This is a sensitivity check using the same observations.
                require(_paired(alternate, name, sample_count, native_cold=native_cold,
                                both_off=both_off) == regression,
                        "template sensitivity disagrees")
    require(transfer or schedules, "no transfer cases")
    return worse


def _paired_results(report, baseline):
    arms = _index(report["arms"], "phase", "mode", "requested", "learning")
    pairs = _index(report["comparisons"], "phase", "mode", "contrast")
    require(len(arms) == 16 and len(pairs) == 20, "unexpected arm or contrast")
    worse = False
    for phase in PHASES:
        plan = baseline["plans"][phase]
        strata = _strata(plan, phase)
        for mode in MODES:
            identities = {}
            seen = {}
            for name in ("native_auto", "native_explicit", "native_off", "rime_off"):
                arm = arms[(phase, mode, *name.split("_"))]
                identities[name] = _arm(arm, plan, baseline["identity"], name)
            for contrast, (x, y) in CONTRASTS.items():
                worse |= _comparison(pairs[phase, mode, contrast], identities, plan,
                                     baseline["identity"], x, y, strata, seen)
    return worse


def _platform(report, platform, plans):
    apps = ("gtk", "chromium", "electron")
    cases = _index(report["applications"], "app", "mode")
    scheduled = _index(plans["applications"], "app", "mode")
    required = {(a, m) for a in (*apps, "terminal") for m in MODES}
    controls = {("controlled", mode) for mode in MODES}
    require(cases.keys() == scheduled.keys() and required <= cases.keys() <= required | controls,
            "incomplete application coverage")
    verified = set()
    for (app, mode), row in cases.items():
        plan = scheduled[app, mode]
        require(row["platform"] == platform and row["violations"] == []
                and row["private_local"] is True, "application gap")
        total = 0
        # Controlled probes cover otherwise unobservable field classifications.
        # They cannot stand in for a real application or a successful conversion.
        for field in ("unknown", "sensitive"):
            local = integer(row[field+"_local"])
            require(local == integer(plan[field]), "incomplete local bypass")
            total += local
            if local:
                verified.add((mode, field))
        if app != "controlled":
            require(all(row[k] is True for k in ("edit", "focus", "offline", "reconnect",
                                                  "rollback")), "application gap")
        if app == "terminal":
            for field in ("echo", "no_echo"):
                require(integer(row[field+"_local"]) == integer(plan[field], 1),
                        "terminal purpose must stay local")
                total += plan[field]
        elif app != "controlled":
            require(integer(plan["ordinary"], 1) == integer(row["ordinary"])
                    == integer(row["confirmed"])
                    and all(integer(row[k]) == 0 for k in ("raw", "temporary", "unconfirmed")),
                    "unconfirmed conversion")
            total += row["ordinary"]
        require(total == integer(plan["scheduled"], 1), "application case count mismatch")
    require(len(verified) == len(MODES)*2, "missing private field coverage")

    frames = _index(report["presentation"], "app", "endpoint")
    frame_plan = _index(plans["presentation"], "app", "endpoint")
    endpoints = ("stream_raw", "stream_final", "preedit_candidate")
    require(frame_plan.keys() == frames.keys() == {(a, e) for a in apps for e in endpoints},
            "missing presentation")
    worse = False
    for (app, endpoint), row in frames.items():
        plan = frame_plan[app, endpoint]
        observations = integer(plan["observations_per_pass"], 2)
        require(row["platform"] == platform and row["physical"] is True
                and row["source"] in ("presentation", "video") and row["matched"] is True
                and integer(row["missing"]) == 0 and integer(row["warmup"]) == 3
                and integer(row["rounds"]) == 30
                and integer(row["families"]) == integer(plan["families"], 2) <= observations,
                "unverified frame timing")
        worse |= _paired(row, "presentation_ns", observations*row["rounds"])
        if endpoint == "preedit_candidate":
            worse |= row["candidate"]["p95"] > 16_000_000
    return worse


def evaluate_gate(report: dict, baseline: dict) -> str:
    """Evaluate one platform. No settings are changed.

    Pass the normalized, authenticated aggregate report and the independent
    pre-run registration (identity and plans). The plans contain per-phase
    populations, strata and manifest hashes. For each primary compare() output
    the custodian supplies its validated status, contrast and analysis. Exclude
    sensitivity subsets from primary comparisons. Never backfill absent fields.
    """
    if _unsafe(report) or _unsafe(baseline):
        return "fail"
    try:
        _check_identity(report["identity"], baseline["identity"])
        safety = report["safety"]
        _cancellations(safety)
        require(all(integer(safety[k]) == 0 for k in INCIDENTS)
                and integer(safety.get("uncertain_presses", 0)) == 0, "invalid safety evidence")
        require(all(report["checks"][k] is True for k in (
            "release", "ai_disabled", "offline", "isolated", "independent_split",
            "no_collection", "idle_host", "all_cuts", "same_field_recovery",
            "no_echo_recovery", "late_receipts", "verified_learning", "forget_clear",
            "migration", "legacy_rollback", "idle_rime", "corrupt_bundle", "manual_collect",
            "pause", "app_exceptions", "slow_writer", "saturation", "preemption", "drain_reopen"
        )), "required checks missing")
        worse = False
        for backend in ("mock", "librime"):
            preedit, stream = report["fixed"][backend]
            require(integer(preedit) <= 10 and integer(stream) <= 8, "invalid regression count")
            worse |= (preedit, stream) != (10, 8)
        times = report["internal"]
        require(integer(times["rounds"]) == 30 and integer(times["warmup"]) == 3
                and integer(times["startup_ns"], 1) and integer(times["restart_ns"], 1)
                and integer(times["swap_peak_kib"]) >= integer(times["rss_kib"], 1)
                and integer(times["stress_words"]) >= 1_000_000, "incomplete pressure runs")
        for name, limit in (("update", 1_000_000), ("ordinary", 5_000_000),
                            ("long", 15_000_000), ("personal", 500_000)):
            worse |= _latency(times[name]) > limit
        worse |= _platform(report, baseline["identity"]["platform"], baseline["plans"])
        worse |= _paired_results(report, baseline)
        trial = report["human"]
        require(all(trial[k] is True for k in ("blind", "paired", "randomized",
                                               "completion", "operations"))
                and integer(trial["trials"], 1) == sum(integer(trial[k]) for k in
                                                       ("candidate", "reference", "tied")),
                "missing human trials")
        return "fail" if worse else "pass"
    except (KeyError, ValueError, TypeError, OverflowError, IndexError):
        return "hold"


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
    gate = commands.add_parser("gate", help="check a normalized report against a frozen plan")
    gate.add_argument("report")
    gate.add_argument("baseline")
    args = ap.parse_args()
    if args.command == "gate":
        # Preserve a known incident even if the other file is missing.
        evidence = []
        for path in (args.report, args.baseline):
            try:
                evidence.append(load(path))
            except (ValueError, OSError):
                evidence.append(None)
        result = evaluate_gate(*evidence)
        print(result)
        sys.exit({"pass": 0, "fail": 1, "hold": 2}[result])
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
