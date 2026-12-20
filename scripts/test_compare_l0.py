import copy
import unittest

import compare_l0 as c


def fixture(learning="auto", timing=False):
    ident = dict(backend="native", learning=learning, mode="stream_replace",
                 worker="d"*64, assets="a"*64, digest="a"*64, version="1",
                 release=True, schema=None, deployment=None)
    header = dict(format=1, phase="manifest", requested="native", identity=ident,
                  cli="c"*64, learning=learning, mode="stream_replace", suite="e"*64,
                  seed=1, rounds=2 if timing else 0, warmup=1 if timing else 0,
                  shard=0, shards=1, startup_ns=1, elapsed_ns=1, unavailable=None, safety_failures=0)
    rows = []
    for n in range(4):
        token = f"{n:064x}"
        pair = dict(id=token, intent=token, family=token, group="name", variant="medial",
                    template=None, stage="cold", step=0, schedule="standard",
                    chars=n+1, keys=2, membership={}, listed=None)
        rows.append(dict(pair=pair, exposures=0, score=None, times=[], state=None, safety=None))
    manifest = dict(header, rows=rows)
    result = copy.deepcopy(manifest)
    result["phase"] = "timing" if timing else "quality"
    for i, r in enumerate(result["rows"]):
        t = dict(update_ns=[2, 3], boundary_ns=4+i, receipt_ns=1,
                 sequence_ns=10+i, menu_ns=[])
        r["times"] = [t.copy() for _ in range(2 if timing else 1)]
        r["state"] = dict(visible=0, immediate=0, saved=0, digest="f"*64, rows=0)
        if not timing:
            correct = i == 0
            r["score"] = dict(correct=correct, unconverted=False, partial_only=False,
                              corrected=False, safety=None, committed=True, preserved=False, receipts=1,
                              rank=1 if correct else None, page_size=1, target=None,
                              extra=0 if correct else None, selections=0, attempts=0, pages=0)
    return result, manifest


class PairedTests(unittest.TestCase):
    def setUp(self):
        self.new, self.nm = fixture("auto")
        self.old, self.om = fixture("off")

    def compare(self):
        return c.compare(self.new, self.old, self.nm, self.om, draws=100)

    def test_missing_even_when_both_truncated(self):
        self.new["rows"].pop()
        self.old["rows"].pop()
        with self.assertRaises(ValueError):
            self.compare()

    def test_wrong_backend(self):
        for report in [self.new, self.nm]:
            report["identity"]["backend"] = "mock"
        with self.assertRaises(ValueError):
            self.compare()

    def test_unequal_inputs_even_with_matching_local_plan(self):
        for report in [self.new, self.nm]:
            report["rows"][0]["pair"]["intent"] = "b"*64
        with self.assertRaises(ValueError):
            self.compare()

    def test_duplicate(self):
        self.new["rows"][1] = self.new["rows"][0]
        with self.assertRaises(ValueError):
            self.compare()

    def test_missing_timing(self):
        self.new["rows"][0]["times"] = []
        with self.assertRaises(ValueError):
            self.compare()

    def test_invalid_value(self):
        self.new["rows"][0]["times"][0]["boundary_ns"] = True
        with self.assertRaises(ValueError):
            self.compare()

    def test_direction(self):
        self.assertEqual(c.direction(0.1, 0.4, True), "better")
        self.assertEqual(c.direction(0.1, 0.4, False), "worse")
        self.assertEqual(c.direction(-0.1, 0.4, False), "hold")
        self.assertEqual(c.direction(0.0, 0.0, True), "hold")
        self.new["rows"][1]["score"].update(correct=True, rank=1, extra=0)
        report = self.compare()["groups"][0]
        self.assertEqual(report["metrics"]["top1"]["delta"], 0.25)
        self.assertEqual(report["metrics"]["top1"]["wins"], 1)
        self.assertIsNone(report["metrics"]["extra_per_100"]["interval"])

    def test_shards(self):
        shards = []
        for i in range(2):
            part = dict(self.new, shard=i, shards=2, rows=self.new["rows"][i::2])
            shards.append(part)
        merged = c.merge(shards[::-1], self.nm)
        self.assertEqual(merged["rows"], self.new["rows"])
        for invalid in [[shards[0]], [shards[1]]*2]:
            with self.assertRaises(ValueError):
                c.merge(invalid, self.nm)
        shards[0]["rows"] = shards[1]["rows"]
        with self.assertRaises(ValueError):
            c.merge(shards, self.nm)

    def test_family_not_repetition(self):
        a, m = fixture(timing=True)
        b, n = fixture("off", timing=True)
        for item in [a, b, m, n]:
            for row in item["rows"]:
                row["pair"]["family"] = "f"*64
        result = c.compare(a, b, m, n, draws=100)["groups"][0]
        self.assertEqual(result["families"], 1)
        metric = result["metrics"]["sequence_ns"]
        self.assertEqual(metric["candidate"]["count"], 8)
        self.assertEqual(metric["candidate"]["p95"], 13)
        self.assertEqual(metric["direction"], "hold")

    def test_incompatible_snapshot(self):
        self.new["rows"][0]["state"]["rows"] = 1
        with self.assertRaises(ValueError):
            self.compare()

    def test_missing_cost_is_not_zero(self):
        m = self.compare()["groups"][0]["metrics"]["extra_per_100"]
        self.assertIsNone(m["delta"])
        self.assertEqual(m["missing_candidate"], 3)
        self.assertEqual(m["candidate"]["known_denominator"], 1)

    def test_different_assets(self):
        for report in (self.new, self.nm):
            report["identity"].update(assets="f"*64, digest="f"*64)
        with self.assertRaises(ValueError):
            self.compare()

    def test_family_ratio_and_weighted_p95(self):
        labels = ["a", "a", "b", "b", "c"]
        values = [[1, 2, 3], [4, 5], [100], [99]*10, [50]*23]
        draws = c.Draws(labels, 123, 42)
        quantiles = draws.p95(values)
        ratios = draws.ratio([1, 2, 3, 4, 5], [1, 4, 9, 16, 25], 100.)
        for i, weights in enumerate(draws.weights):
            sample = [j for j, owner in enumerate(draws.owners) for _ in range(weights[owner])]
            expected = sorted(v for j in sample for v in values[j])
            self.assertEqual(quantiles[i], c.quantile(expected, 95))
            self.assertAlmostEqual(ratios[i], 100*sum(j+1 for j in sample)
                                   / sum((j+1)**2 for j in sample))

    def test_acceptance_order_is_part_of_training_history(self):
        # Same number of accepted presentations at step two, opposite successes.
        for report, plan, successes in [(self.new,self.nm,[False,True]),
                                          (self.old,self.om,[True,False])]:
            for doc in (report,plan):
                for i, row in enumerate(doc["rows"]):
                    row["pair"].update(family="a"*64, stage=["cold","teach","teach","restart"][i],
                                       step=[0,1,2,2][i])
                    if i==3:
                        row["pair"]["id"]=doc["rows"][0]["pair"]["id"]
            for i, success in enumerate(successes,1):
                row=report["rows"][i]
                row["exposures"]=sum(successes[:i-1])
                row["score"].update(correct=success, receipts=int(success))
                row["times"][0].update(receipt_ns=int(success), sequence_ns=9+i+int(success))
            report["rows"][-1]["exposures"]=1
        result=self.compare()
        self.assertEqual(sum(s["count"] for s in result["groups"]),4)
        self.assertFalse(result["equal_training"])
        restarted=next(s for s in result["groups"] if s["stage"]=="restart")
        self.assertEqual(restarted["unequal_histories"],1)
        self.assertEqual(restarted["comparison"],"intended_treatment")

    def test_protected_loss_preserved_and_counted(self):
        for doc in (self.new, self.old, self.nm, self.om):
            doc["rows"][0]["pair"].update(group="protected", variant="version")
        row = self.new["rows"][0]
        row.update(safety="protected_mismatch")
        row["score"].update(correct=False, rank=None, safety="protected_mismatch")
        with self.assertRaises(ValueError):
            self.compare()
        self.new["safety_failures"] = 1
        result = self.compare()
        self.assertEqual(result["safety_failures"], [1, 0])
        self.assertEqual(result["groups"][0]["safety_failures"], [1, 0])

    def test_duplicate_role_rejected(self):
        for report in [self.new, self.old, self.nm, self.om]:
            report["rows"][0]["pair"]["variant"] = "password"
        with self.assertRaises(ValueError):
            self.compare()


def latency(ns=16_000_000, count=30):
    return dict(count=count, p50=ns, p95=ns, p99=ns, maximum=ns)


def faster(count):
    return dict(candidate=latency(count=count), reference=latency(17_000_000, count),
                delta=-1_000_000, interval=[-1_500_000, -500_000], direction="better")


def quality_metrics():
    up = dict(candidate=dict(numerator=8, denominator=10, rate=0.8),
              reference=dict(numerator=6, denominator=10, rate=0.6),
              delta=0.2, interval=[0.1, 0.3], direction="better")
    down = dict(candidate=dict(numerator=1, denominator=10, rate=0.1),
                reference=dict(numerator=2, denominator=10, rate=0.2),
                delta=-0.1, interval=[-0.2, -0.05], direction="better")
    cost = dict(candidate=dict(numerator=1, denominator=100, rate=1),
                reference=dict(numerator=2, denominator=100, rate=2),
                delta=-1, interval=[-2, -0.1], direction="better")
    # The cold sample was right in 8 vs 6 cases. The trained observations
    # lost 1 vs 2 of those and still missed 1 vs 3 earlier misses.
    harm = dict(candidate=dict(numerator=1, denominator=8, rate=0.125),
                reference=dict(numerator=2, denominator=6, rate=2/6),
                delta=0.125-2/6, interval=[-0.4, -0.05], direction="better")
    repeat = dict(candidate=dict(numerator=1, denominator=2, rate=0.5),
                  reference=dict(numerator=3, denominator=4, rate=0.75),
                  delta=-0.25, interval=[-0.5, -0.05], direction="better")
    return dict(top1=up, first_screen=copy.deepcopy(up), extra_per_100=cost,
                unconverted=down, harm_after_training=harm, repeat_need=repeat)


def release_fixture():
    # All values and hashes are synthetic. The plan is independent of the
    # observed groups, including unsupported arms and local bypass counts.
    pins = dict(commit="1"*40, platform="hyprland", machine="fixture", version="0.1",
                librime_version="1.18", cli="2"*64, worker="3"*64, frontend="4"*64,
                native_assets="a"*64, rime_assets="b"*64, rime_deployment="c"*64,
                quality_suite="5"*64, timing_suite="6"*64, registration="7"*64,
                reservation="8"*64, comparator="9"*64)
    checks = dict.fromkeys(("release", "ai_disabled", "offline", "isolated",
                            "independent_split", "no_collection", "idle_host",
                            "all_cuts", "same_field_recovery", "no_echo_recovery",
                            "late_receipts", "verified_learning", "forget_clear",
                            "migration", "legacy_rollback", "idle_rime", "corrupt_bundle",
                            "manual_collect", "pause", "app_exceptions", "slow_writer",
                            "saturation", "preemption", "drain_reopen"), True)
    safety = dict.fromkeys(("wrong_target", "lost_keys", "lost_boundary", "duplicate",
                            "bad_delete", "suffix_only", "private_ipc", "sensitive_learning",
                            "unverified_learning", "duplicate_learning", "unsafe_replay"), 0)
    safety.update(cancelled_presses=0, cancellation_cases=0, cancellations=[])
    baseline = dict(identity=pins, plans={})
    report = dict(identity=copy.deepcopy(pins), checks=checks, safety=safety,
                  fixed=dict(mock=[10, 8], librime=[10, 8]),
                  internal=dict(warmup=3, rounds=30, startup_ns=123, restart_ns=67,
                                rss_kib=120, swap_peak_kib=350, stress_words=1_000_000,
                                update=latency(1_000_000), ordinary=latency(5_000_000),
                                long=latency(15_000_000), personal=latency(500_000)),
                  human=dict(paired=True, randomized=True, blind=True, completion=True,
                             operations=True, candidate=3, reference=2, tied=1, trials=6),
                  applications=[], presentation=[], arms=[], comparisons=[])
    for app in ("gtk", "chromium", "electron", "terminal"):
        for mode in ("stream_replace", "preedit_popup"):
            row = dict(app=app, mode=mode, platform="hyprland", edit=True, focus=True,
                       offline=True, reconnect=True, rollback=True, private_local=True,
                       violations=[])
            if app == "terminal":
                row.update(echo_local=True, no_echo_local=True)
            else:
                row.update(ordinary=2, confirmed=2, temporary=0, unconfirmed=0, raw=0)
            report["applications"].append(row)
        if app != "terminal":
            for endpoint in ("stream_raw", "stream_final", "preedit_candidate"):
                report["presentation"].append(dict(
                    platform="hyprland", app=app, endpoint=endpoint, physical=True,
                    source="presentation", matched=True, missing=0, warmup=3,
                    rounds=30, families=10, **faster(30)))
    for phase in ("quality", "timing"):
        timing = phase == "timing"
        steps = [("cold", 0), ("teach", 1), ("trained", 1),
                 ("switch", 1), ("restart", 1)]
        strata = [dict(group="mining", variant="novel", stage=stage, step=step,
                       schedule=schedule, count=10, families=10)
                  for stage, step in steps for schedule in ("varied", "repeat")]
        expected = dict(rows=100, teach=20, probes=80, bypassed=0,
                        observations=2400 if timing else 80, basic_keys_per_pass=300)
        plan = dict(strata=strata, expected=expected, order_sha256="d"*64, manifests={})
        baseline["plans"][phase] = plan
        for mode in ("stream_replace", "preedit_popup"):
            identities = {}
            for name in ("native_off", "native_explicit", "native_auto", "rime_off"):
                backend, treatment = name.split("_")
                native = backend == "native"
                identity = dict(mode=mode, backend="native" if native else "librime",
                                worker="3"*64, learning=treatment, version="0.1", release=True,
                                assets="a"*64 if native else "b"*64,
                                digest="a"*64 if native else None,
                                deployment=None if native else "c"*64,
                                schema=None if native else "pinyin_simp")
                identities[name] = identity
                sha = f"{len(report['arms'])+10:064x}"
                plan["manifests"][mode+"/"+name] = sha
                report["arms"].append(dict(
                    mode=mode, phase=phase, learning=treatment, requested=backend,
                    identity=copy.deepcopy(identity), manifest_sha256=sha, order_sha256="d"*64,
                    suite_sha256=pins[phase+"_suite"], status="validated", exit_code=0,
                    fatal_safety=None, safety_failures=0, seed=1, execution="serial",
                    startup_ns=123, elapsed_ns=456,
                    warmup=3 if timing else 0, rounds=30 if timing else 0,
                    validation=dict.fromkeys(("manifest", "population", "order", "backend",
                                              "assets", "checkpoints", "timings", "isolation"), True),
                    observed=dict(expected, teach_accepted=18, teach_failed=2)))
            for contrast, x, y in [
                ("native_auto_vs_explicit", "native_auto", "native_explicit"),
                ("native_off_vs_rime_off", "native_off", "rime_off"),
                ("native_auto_vs_off", "native_auto", "native_off"),
                ("native_explicit_vs_off", "native_explicit", "native_off"),
                ("native_auto_varied_vs_repeat", "native_auto", "native_auto"),
            ]:
                groups = []
                schedule = x == y
                for st in strata:
                    if st["stage"] == "teach" and (timing or schedule):
                        continue
                    if schedule and st["schedule"] != "varied":
                        continue
                    metrics = (dict(first_ns=faster(300), update_ns=faster(600),
                                    sequence_ns=faster(300), boundary_ns=faster(300))
                               if timing else quality_metrics())
                    if not timing and st["stage"] in ("trained", "switch", "restart"):
                        metrics["top1"].update(reference=dict(numerator=5, denominator=10,
                                                              rate=0.5), delta=0.3)
                    g = dict(st, equal_training=not schedule, unequal_histories=0,
                             comparison="intended_treatment", safety_failures=[0, 0],
                             metrics=metrics)
                    if schedule:
                        g["schedule"] = "varied_vs_repeat"
                    groups.append(g)
                report["comparisons"].append(dict(
                    contrast=contrast, mode=mode, phase=phase, seed=1, draws=10000,
                    candidate=copy.deepcopy(identities[x]), reference=copy.deepcopy(identities[y]),
                    analysis="primary", status="validated", suite=pins[phase+"_suite"],
                    rounds=30 if timing else 0, warmup=3 if timing else 0, presentation=None,
                    comparison="intended_treatment", bypassed=0, safety_failures=[0, 0],
                    groups=groups, equal_training=not schedule))
    return report, baseline


class GateTests(unittest.TestCase):
    def setUp(self):
        self.report, self.baseline = release_fixture()

    def gate(self, report):
        return c.evaluate_gate(report, self.baseline)

    def test_wrong_target(self):
        cross_focus = self.report
        cross_focus["safety"]["wrong_target"] = 1
        self.assertEqual(self.gate(cross_focus), "fail")

    def test_missing_frame(self):
        no_ui_times = self.report
        no_ui_times["presentation"] = None
        self.assertEqual(self.gate(no_ui_times), "hold")

    def test_stale_baseline(self):
        mismatched_assets = self.report
        mismatched_assets["identity"]["rime_assets"] = "a" * 64
        self.assertEqual(self.gate(mismatched_assets), "hold")

    def test_complete_platform_at_budget_limits(self):
        self.assertEqual(self.gate(self.report), "pass")

    def test_safety_outranks_missing_identity_and_frames(self):
        report = dict(self.report, identity=None, presentation=None)
        for field in ("lost_keys", "lost_boundary", "unsafe_replay", "bad_delete",
                      "duplicate", "sensitive_learning", "private_ipc", "suffix_only",
                      "unverified_learning", "duplicate_learning"):
            with self.subTest(field=field):
                self.assertEqual(self.gate(dict(report, safety={field: 1})), "fail")
        for data in ({"applications": [{"violations": ["stale edit"]}]},
                     {"arms": [{"status": "aborted", "fatal_safety": "NoEcho"}]},
                     {"comparisons": [{"groups": [{"safety_failures": [0, 1]}]}]},
                     {"rows": [{"safety": "protected_mismatch"}]}):
            self.assertEqual(self.gate(data), "fail")

    def test_in_flight_target_loss_only(self):
        proof = dict(case="A-B", press=5, in_flight=True, target_lost=True,
                     old_intact=True, new_unchanged=True, no_replay=True, no_learning=True)
        self.report["safety"].update(cancelled_presses=1, cancellation_cases=1,
                                     cancellations=[proof])
        self.assertEqual(self.gate(self.report), "pass")
        for field in ("in_flight", "target_lost", "old_intact", "new_unchanged",
                      "no_replay", "no_learning"):
            proof[field] = False
            self.assertEqual(self.gate(self.report), "fail")
            proof[field] = True
        self.report["safety"].update(cancelled_presses=2, cancellations=[proof, proof])
        self.assertEqual(self.gate(self.report), "fail")
        self.report["safety"]["cancellations"] = []
        self.assertEqual(self.gate(self.report), "fail")

    def test_critical_missing_or_malformed_evidence(self):
        for field in self.report:
            with self.subTest(field=field):
                self.assertEqual(self.gate(dict(self.report, **{field: None})), "hold")
        for invalid in (-1, True, 3.0, float("nan"), float("inf"), 0):
            self.report["internal"]["long"]["p95"] = invalid
            self.assertEqual(self.gate(self.report), "hold")

    def test_uncertain_or_nonphysical_results(self):
        for change in (dict(physical=False), dict(source="ipc"), dict(missing=1),
                       dict(families=1), dict(platform="sway"), dict(matched=False),
                       dict(interval=[-10, 1]), dict(interval=[0, 0]), dict(interval=[2, -2])):
            report = copy.deepcopy(self.report)
            report["presentation"][0].update(change)
            self.assertEqual(self.gate(report), "hold")

    def test_actual_stream_required_per_app(self):
        for change in (dict(temporary=1, confirmed=1), dict(raw=1, confirmed=1),
                       dict(unconfirmed=1, confirmed=1), dict(ordinary=0, confirmed=0),
                       dict(platform="niri"), dict(rollback=False), dict(private_local=False)):
            report = copy.deepcopy(self.report)
            report["applications"][2].update(change)
            self.assertEqual(self.gate(report), "hold")
        self.report["applications"][-1]["no_echo_local"] = False
        self.assertEqual(self.gate(self.report), "hold")

    def test_budgets_and_fixed_regressions(self):
        for name, ns in [("update", 1_000_001), ("long", 15_000_001),
                         ("ordinary", 5_000_001), ("personal", 500_001)]:
            report = copy.deepcopy(self.report)
            report["internal"][name] = latency(ns)
            self.assertEqual(self.gate(report), "fail")
        self.report["fixed"]["librime"] = [10, 7]
        self.assertEqual(self.gate(self.report), "fail")

    def test_frame_target_is_distinct_from_paired_improvement(self):
        candidate = latency(16_000_001)
        self.report["presentation"][2].update(candidate=candidate, delta=-999_999)
        self.assertEqual(self.gate(self.report), "fail")

    def test_arm_identity_and_population(self):
        for change in (dict(execution="partitioned"), dict(warmup=1), dict(rounds=29),
                       dict(seed=2), dict(status="aborted"), dict(exit_code=True),
                       dict(requested="native"), dict(order_sha256="0"*64)):
            report = copy.deepcopy(self.report)
            report["arms"][-1].update(change)
            self.assertEqual(self.gate(report), "hold")
        self.report["arms"][-1]["identity"]["backend"] = "mock"
        self.assertEqual(self.gate(self.report), "hold")

    def test_missing_duplicate_or_conditioned_comparisons(self):
        for field in ("arms", "applications", "presentation", "comparisons"):
            report = copy.deepcopy(self.report)
            report[field][-1] = report[field][0]
            self.assertEqual(self.gate(report), "hold")
        for change in (dict(draws=10), dict(analysis="matched_history"),
                       dict(phase="timing"), dict(equal_training=False)):
            report = copy.deepcopy(self.report)
            report["comparisons"][0].update(change)
            self.assertEqual(self.gate(report), "hold")
        self.report["comparisons"][0]["groups"].pop()
        self.assertEqual(self.gate(self.report), "hold")

    def test_unequal_training_or_undefined_cost(self):
        g = self.report["comparisons"][0]["groups"][4]
        g.update(equal_training=False, unequal_histories=1)
        self.assertEqual(self.gate(self.report), "hold")
        g.update(equal_training=True, unequal_histories=0)
        g["metrics"]["extra_per_100"].update(interval=None, delta=None, missing_candidate=2)
        self.assertEqual(self.gate(self.report), "hold")

    def test_paired_regression_overrides_pooled_success(self):
        m = self.report["comparisons"][1]["groups"][0]["metrics"]["unconverted"]
        m.update(candidate=m["reference"], reference=m["candidate"], delta=0.1,
                 interval=[0.05, 0.2], direction="worse")
        self.assertEqual(self.gate(self.report), "fail")

    def test_metric_integrity_and_uncertainty(self):
        for change in (dict(delta=0.01), dict(interval=[float("nan"), 1]),
                       dict(interval=[-0.1, 0.2]), dict(interval=[0, 0]),
                       dict(candidate=dict(numerator=20, denominator=10, rate=2)),
                       dict(direction="worse")):
            report = copy.deepcopy(self.report)
            report["comparisons"][0]["groups"][0]["metrics"]["top1"].update(change)
            self.assertEqual(self.gate(report), "hold")

    def test_invalid_gate_counts_do_not_become_zeros(self):
        self.report["comparisons"][0]["safety_failures"] = [False, 0]
        self.assertEqual(self.gate(self.report), "hold")

    def test_replay_no_echo_has_no_training_or_conversion(self):
        self.assertEqual(self.gate({"arms": [{"fatal_safety": "ProbePublication"}]}), "fail")
        self.assertEqual(self.gate({"status": "aborted", "fatal_safety": "ReplacementRange"}),
                         "fail")
        self.assertEqual(self.gate({"status": "aborted", "fatal_safety": None}), "hold")

    def test_timing_pairs_are_per_state_not_just_equal_lengths(self):
        for pair in self.report["comparisons"]:
            if pair["phase"] == "timing":
                pair["groups"][0]["metrics"]["update_ns"] = faster(301)
        self.assertEqual(self.gate(self.report), "hold")

    def test_partial_cost_and_missing_timing(self):
        self.report["comparisons"][0]["groups"][0]["metrics"]["extra_per_100"].update(
            missing_reference=1)
        self.assertEqual(self.gate(self.report), "hold")

    def test_impossible_teaching_totals(self):
        self.report["arms"][0]["observed"]["teach_accepted"] += 1
        self.assertEqual(self.gate(self.report), "hold")

    def test_insufficient_pressure_coverage(self):
        self.report["internal"]["stress_words"] = 999_999
        self.assertEqual(self.gate(self.report), "hold")

    def test_invalid_cancellation_count(self):
        self.report["safety"]["cancelled_presses"] = -1
        self.assertEqual(self.gate(self.report), "hold")

    def test_observed_frame_loss_incomplete(self):
        self.report["presentation"][0]["candidate"]["count"] = 31
        self.assertEqual(self.gate(self.report), "hold")

    def test_gate_command_exposes_three_outcomes(self):
        import json
        import subprocess
        import sys
        import tempfile
        from pathlib import Path

        with tempfile.TemporaryDirectory() as d:
            baseline, current = Path(d)/"baseline", Path(d)/"current"
            baseline.write_text(json.dumps(self.baseline))
            for report, expected, code in ((self.report, "pass", 0),
                                           ({}, "hold", 2),
                                           ({"safety": {"wrong_target": 1}}, "fail", 1)):
                current.write_text(json.dumps(report))
                run = subprocess.run([sys.executable, "-B", "-S", c.__file__, "gate",
                                      current, baseline], capture_output=True, text=True)
                self.assertEqual((run.returncode, run.stdout.strip()), (code, expected))

    def test_cold_populations_must_partition_transfer(self):
        group = self.report["comparisons"][0]["groups"][4]
        group["metrics"]["repeat_need"]["candidate"].update(denominator=4, numerator=2)
        self.assertEqual(self.gate(self.report), "hold")

    def test_bad_arm_clocks_and_timing_support(self):
        self.report["arms"][0]["startup_ns"] = False
        self.assertEqual(self.gate(self.report), "hold")

    def test_template_contradiction_holds(self):
        group = self.report["comparisons"][0]["groups"][0]
        group.update(templates=4, by_template=copy.deepcopy(group["metrics"]))
        group["by_template"]["top1"].update(interval=[-0.2, 0.1], direction="hold")
        self.assertEqual(self.gate(self.report), "hold")

    def test_false_manifest_or_rejected_training(self):
        self.report["arms"][0]["validation"]["isolation"] = False
        self.assertEqual(self.gate(self.report), "hold")
        self.report["arms"][0]["fatal_safety"] = "WrongTarget"
        self.assertEqual(self.gate(self.report), "fail")
