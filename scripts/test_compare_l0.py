import copy
import functools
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

    def test_paired_differences_count_changed_numerators_and_denominators(self):
        m = self.compare()["groups"][0]["metrics"]
        self.assertEqual(m["top1"]["paired_differences"], 0)
        self.assertIsNone(m["extra_per_100"]["paired_differences"])
        self.new["rows"][1]["score"].update(correct=True, rank=1, extra=0)
        self.new["rows"][0]["score"].update(correct=False, rank=None, extra=None)
        m = self.compare()["groups"][0]["metrics"]
        self.assertEqual(m["top1"]["delta"], 0)
        self.assertEqual(m["top1"]["paired_differences"], 2)
        rate = c.rate(c.Draws([1, 1, 2, 2], 10, 1), [0]*4, [0]*4,
                      [1, 0, 1, 0], [0, 1, 1, 0])
        self.assertEqual(rate["paired_differences"], 2)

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


def improved(a, b, delta):
    return dict(candidate=a, reference=b, delta=delta,
                interval=sorted([delta*0.5, delta*1.5]) if delta else None,
                direction="better" if delta else "hold")


def faster(count, x=0, y=1):
    a, b = ((16+i)*1_000_000 for i in (x, y))
    return improved(latency(a, count), latency(b, count), a-b)


@functools.lru_cache(maxsize=None)
def synthetic_quality(x, y, stage):
    # Ten families with ten probes each. All native arms start from the
    # same cold predictions. Off changes no predictions after teaching.
    # Vary gains inside families and across them for genuine intervals.
    count = 10 if stage == "teach" else 100
    families = [i % 10 for i in range(count)]
    draws = c.Draws(families, 10_000, 1)

    def rows(arm):
        result, baseline = [], []
        for i, family in enumerate(families):
            slot = i//10
            odd = family % 2
            cold = 1 + odd if arm == 3 else 5 - odd
            hit = cold if stage == "cold" else [8 - odd, 6, cold, cold][arm]
            screen = 9 if arm != 3 else 3 + odd
            if stage == "teach":
                hit = screen = int(family < 9)
            correct = slot < hit
            baseline.append(slot < cold)
            score = dict(correct=correct, rank=1 if correct else 2 if slot < screen else None,
                         page_size=9, partial_only=None, unconverted=slot == 9,
                         target=None, corrected=False, extra=0 if correct else 2,
                         attempts=int(not correct))
            result.append(dict(pair=dict(chars=5), score=score))
        return result, baseline if stage == "trained" else None

    a, ca = rows(x)
    b, cb = rows(y)
    return {k: v for k, v in c.quality(draws, a, b, ca, cb).items()
            if k in ("top1", "first_screen", "unconverted", "extra_per_100",
                     "harm_after_training", "repeat_need")}


def quality_metrics(x, y, stage):
    if stage in ("restart", "switch"):
        stage = "trained"
    return copy.deepcopy(synthetic_quality(x, y, stage))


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
    baseline = dict(identity=pins, plans=dict(applications=[], presentation=[]))
    report = dict(identity=copy.deepcopy(pins), checks=checks, safety=safety,
                  fixed=dict(mock=[10, 8], librime=[10, 8]),
                  internal=dict(warmup=3, rounds=30, startup_ns=123, restart_ns=67,
                                rss_kib=120, swap_peak_kib=350, stress_words=1_000_000,
                                update=latency(1_000_000), ordinary=latency(5_000_000),
                                long=latency(15_000_000), personal=latency(500_000)),
                  human=dict(paired=True, randomized=True, blind=True, completion=True,
                             operations=True, candidate=3, reference=2, tied=1, trials=6),
                  applications=[], presentation=[], arms=[], comparisons=[])
    for app in ("gtk", "chromium", "electron", "terminal", "controlled"):
        for mode in ("stream_replace", "preedit_popup"):
            planned = dict(app=app, mode=mode, unknown=0, sensitive=0)
            row = dict(app=app, mode=mode, platform="hyprland", edit=True, focus=True,
                       offline=True, reconnect=True, rollback=True, private_local=True,
                       unknown_local=0, sensitive_local=0, violations=[])
            if app == "terminal":
                planned.update(echo=1, no_echo=1, scheduled=2)
                row.update(echo_local=1, no_echo_local=1)
            elif app == "controlled":
                planned.update(unknown=1, sensitive=2, scheduled=3)
                row.update(unknown_local=1, sensitive_local=2)
            else:
                planned.update(ordinary=2, sensitive=1, scheduled=3)
                row.update(ordinary=2, confirmed=2, temporary=0, unconfirmed=0, raw=0,
                           sensitive_local=1)
            baseline["plans"]["applications"].append(planned)
            report["applications"].append(row)
        if app not in ("terminal", "controlled"):
            for endpoint in ("stream_raw", "stream_final", "preedit_candidate"):
                baseline["plans"]["presentation"].append(dict(
                    app=app, endpoint=endpoint, observations_per_pass=10, families=10))
                report["presentation"].append(dict(
                    platform="hyprland", app=app, endpoint=endpoint, physical=True,
                    source="presentation", matched=True, missing=0, warmup=3,
                    rounds=30, families=10, **faster(300)))
    for phase in ("quality", "timing"):
        timing = phase == "timing"
        steps = [("cold", 0), ("teach", 1), ("trained", 1),
                 ("switch", 1), ("restart", 1)]
        strata = [dict(group="mining", variant="novel", stage=stage, step=step,
                       schedule=schedule, count=10 if timing or stage == "teach" else 100,
                       families=10, expected_updates_per_pass=20)
                  for stage, step in steps for schedule in ("varied", "repeat")]
        probes = 80 if timing else 800
        expected = dict(rows=probes+20, teach=20, probes=probes, bypassed=0,
                        observations=2400 if timing else probes, basic_keys_per_pass=3*probes)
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
                    librime_version=None if native else "1.18",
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
                rank = ["native_auto", "native_explicit", "native_off", "rime_off"]
                i, j = rank.index(x), rank.index(y)
                for st in strata:
                    if st["stage"] == "teach" and (timing or schedule):
                        continue
                    if schedule and st["schedule"] != "varied":
                        continue
                    metrics = (dict(first_ns=faster(300, i, j), update_ns=faster(600, i, j),
                                    sequence_ns=faster(300, i, j), boundary_ns=faster(300, i, j))
                               if timing else quality_metrics(i, j, st["stage"]))
                    g = dict(st, equal_training=not schedule, unequal_histories=0,
                             comparison="intended_treatment", safety_failures=[0, 0],
                             metrics=metrics)
                    del g["expected_updates_per_pass"]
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

    def test_native_cold_parity_is_required_and_never_claims_a_gain(self):
        group = self.report["comparisons"][0]["groups"][0]
        top = group["metrics"]["top1"]
        self.assertEqual((top["delta"], top["interval"], top["direction"],
                          top["paired_differences"]), (0, [0, 0], "hold", 0))
        for change in (dict(paired_differences=2), dict(interval=None),
                       dict(interval=[-0.1, 0.1]), dict(direction="better"),
                       dict(paired_differences=False), dict(wins=1, losses=1)):
            prior = copy.deepcopy(top)
            top.update(change)
            self.assertEqual(self.gate(self.report), "hold")
            top.update(prior)
        group.update(templates=10, by_template=copy.deepcopy(group["metrics"]))
        self.assertEqual(self.gate(self.report), "pass")
        group["by_template"]["top1"]["paired_differences"] = 2
        self.assertEqual(self.gate(self.report), "hold")

    def test_off_control_allows_different_populations_at_structural_extremes(self):
        g = self.report["comparisons"][1]["groups"][4]
        for name, value in (("harm_after_training", 0), ("repeat_need", 1)):
            m = g["metrics"][name]
            self.assertNotEqual(m["candidate"]["denominator"], m["reference"]["denominator"])
            self.assertGreater(m["paired_differences"], 0)
            self.assertEqual([m[s]["rate"] for s in ("candidate", "reference")], [value]*2)
            self.assertEqual((m["interval"], m["direction"]), ([0, 0], "hold"))
            n = m["paired_differences"]
            m["paired_differences"] = 0
            self.assertEqual(self.gate(self.report), "hold")
            m["paired_differences"] = n
        self.assertEqual(self.gate(self.report), "pass")

    def test_cold_discordance_must_explain_rate_control_discordance(self):
        for arm, name in ((0, "harm_after_training"), (1, "harm_after_training"),
                          (1, "repeat_need")):
            report = copy.deepcopy(self.report)
            metric = report["comparisons"][arm]["groups"][4]["metrics"][name]
            metric["paired_differences"] += 2
            self.assertEqual(self.gate(report), "hold")

    def test_only_preregistered_ties_are_controls(self):
        cold = quality_metrics(0, 1, "cold")["top1"]
        self.assertFalse(c._paired(cold, "top1", 100, native_cold=True))
        with self.assertRaises(ValueError):
            c._paired(cold, "top1", 100)
        with self.assertRaises(ValueError):
            c._paired(quality_metrics(2, 3, "cold")["top1"], "top1", 100, native_cold=True)
        for name in ("repeat_need", "top1"):
            tied = quality_metrics(0, 0, "trained")[name]
            with self.assertRaises(ValueError):
                c._paired(tied, name, 100)
        cost = quality_metrics(0, 1, "cold")["extra_per_100"]
        self.assertFalse(c._paired(cost, "extra_per_100", 100))
        cost["paired_differences"] = 2
        with self.assertRaises(ValueError):
            c._paired(cost, "extra_per_100", 100)

    def test_guardrail_ties_need_paired_identity_and_complete_intervals(self):
        for name in ("first_screen", "unconverted", "extra_per_100"):
            for change in (dict(paired_differences=1), dict(interval=None),
                           dict(paired_differences=None), dict(delta=1e-15)):
                report = copy.deepcopy(self.report)
                report["comparisons"][0]["groups"][0]["metrics"][name].update(change)
                self.assertEqual(self.gate(report), "hold")

    def test_no_improvement_cannot_be_substituted_for_learning_or_backend_gain(self):
        for name in ("top1", "repeat_need"):
            for arm in (0, 1):
                report = copy.deepcopy(self.report)
                metric = report["comparisons"][arm]["groups"][4]["metrics"][name]
                metric.update(interval=[0, 0], direction="hold", delta=0)
                metric["candidate"] = copy.deepcopy(metric["reference"])
                metric["paired_differences"] = 0
                self.assertEqual(self.gate(report), "hold")

    def test_ambiguous_lost_press_is_not_a_proven_cancellation(self):
        self.report["safety"]["uncertain_presses"] = 1
        self.assertEqual(self.gate(self.report), "fail")
        self.assertEqual(self.gate({"applications": [{"uncertain_presses": 1}]}), "fail")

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

    def test_either_cancellation_total_requires_proof_even_if_partial(self):
        for field in ("cancellation_cases", "cancelled_presses"):
            self.assertEqual(self.gate({"safety": {field: 1}}), "fail")
            self.assertEqual(c.evaluate_gate(None, {"safety": {field: 1}}), "fail")
            self.assertEqual(self.gate({"applications": [{field: 1, "cancellations": []}]}),
                             "fail")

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
        self.report["applications"][7]["no_echo_local"] = False
        self.assertEqual(self.gate(self.report), "hold")

    def test_private_counts_are_separate_and_independently_planned(self):
        for index, change in [(0, dict(ordinary=1, confirmed=1)),
                              (0, dict(sensitive_local=0, unknown_local=1)),
                              (0, dict(sensitive_local=True)),
                              (8, dict(unknown_local=0, sensitive_local=3)),
                              (8, dict(unknown_local=None))]:
            with self.subTest(index=index, change=change):
                report = copy.deepcopy(self.report)
                report["applications"][index].update(change)
                self.assertEqual(self.gate(report), "hold")
        self.baseline["plans"]["applications"][0]["scheduled"] += 1
        self.assertEqual(self.gate(self.report), "hold")

    def test_zero_unknown_coverage_cannot_pass(self):
        self.baseline["plans"]["applications"][8].update(unknown=0, scheduled=2)
        self.report["applications"][8]["unknown_local"] = 0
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
        candidate = latency(16_000_001, 300)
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

    def test_observed_rime_version_required_on_each_arm(self):
        for arm in self.report["arms"]:
            if arm["requested"] == "rime":
                version = arm.pop("librime_version")
                self.assertEqual(self.gate(self.report), "hold")
                arm["librime_version"] = "stale"
                self.assertEqual(self.gate(self.report), "hold")
                arm["librime_version"] = version

    def test_reused_arm_must_have_the_same_observations(self):
        # All individual rate, direction and denominator checks still pass.
        g = self.report["comparisons"][1]["groups"][0]
        g["metrics"]["first_screen"].update(
            candidate=dict(numerator=70, denominator=100, rate=0.7), delta=0.35,
            interval=[0.25, 0.45], wins=35, losses=0, paired_differences=35)
        self.assertEqual(self.gate(self.report), "hold")

    def test_mixed_known_counts_cannot_mask_reused_arm_drift(self):
        m = self.report["comparisons"][1]["groups"][0]["metrics"]["first_screen"]
        m.update(candidate=dict(numerator=70, denominator=100, rate=0.7,
                                known_numerator=90, known_denominator=100),
                 delta=0.35, interval=[0.25, 0.45], wins=35, losses=0, paired_differences=35)
        self.assertEqual(self.gate(self.report), "hold")
        del m["candidate"]["known_numerator"]
        del m["candidate"]["known_denominator"]
        self.assertEqual(self.gate(self.report), "hold")

    def test_partial_and_complete_count_fields_are_exclusive(self):
        for key in ("known_numerator", "known_denominator"):
            report = copy.deepcopy(self.report)
            m = report["comparisons"][1]["groups"][0]["metrics"]["first_screen"]
            m["candidate"][key] = 6
            self.assertEqual(self.gate(report), "hold")

    def test_reused_arm_timing_and_schedule_consistency(self):
        for pair, group, side in [(10, 0, "reference"), (14, 0, "candidate"),
                                  (14, 2, "reference")]:
            with self.subTest(pair=pair, group=group, side=side):
                report = copy.deepcopy(self.report)
                m = report["comparisons"][pair]["groups"][group]["metrics"]["first_ns"]
                m[side]["p50"] -= 1
                self.assertEqual(self.gate(report), "hold")

    def test_cross_checks_exclude_pair_dependent_outcomes(self):
        for i, pair in enumerate(self.report["comparisons"][:5]):
            pair["groups"][0]["metrics"]["newly_wrong"] = dict(
                candidate=dict(numerator=i, denominator=10, rate=i/10),
                reference=dict(numerator=0, denominator=10, rate=0))
        self.assertEqual(self.gate(self.report), "pass")

    def test_different_missingness_on_opponent_does_not_change_arm_counts(self):
        pairs = self.report["comparisons"]
        known = dict(known_numerator=2, known_denominator=10)
        for i in (0, 2, 3, 4):
            pairs[i]["groups"][0]["metrics"]["target"] = dict(
                candidate=dict(numerator=2, denominator=10, rate=0.2),
                reference=dict(numerator=2, denominator=10, rate=0.2))
        for pair in pairs[:4]:
            pair["groups"][1]["metrics"]["target"] = copy.deepcopy(
                pairs[4]["groups"][0]["metrics"]["target"])
        pairs[1]["groups"][0]["metrics"]["target"] = dict(
            candidate=known, reference=dict(known_numerator=0, known_denominator=0),
            missing_candidate=0, missing_reference=10)
        self.assertEqual(self.gate(self.report), "pass")
        known.update(numerator=1, denominator=10, rate=0.1)
        self.assertEqual(self.gate(self.report), "hold")
        for field in ("numerator", "denominator", "rate"):
            del known[field]
        known["known_numerator"] = 1
        self.assertEqual(self.gate(self.report), "hold")

    def test_malformed_observation_maps_hold(self):
        for name in ("metrics", "histograms", "base_membership"):
            report = copy.deepcopy(self.report)
            report["comparisons"][0]["groups"][0][name] = None
            self.assertEqual(self.gate(report), "hold")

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
        m.update(reference=dict(numerator=0, denominator=100, rate=0), delta=0.1,
                 interval=[0.05, 0.2], direction="worse", wins=0, losses=10,
                 paired_differences=10)
        self.assertEqual(self.gate(self.report), "fail")
        group = self.report["comparisons"][1]["groups"][0]
        group.update(templates=4, by_template=copy.deepcopy(group["metrics"]))
        self.assertEqual(self.gate(self.report), "fail")

    def test_metric_integrity_and_uncertainty(self):
        for change in (dict(delta=0.01), dict(interval=[float("nan"), 1]),
                       dict(interval=[-0.1, 0.2]), dict(interval=[0, 0]),
                       dict(candidate=dict(numerator=20, denominator=10, rate=2)),
                       dict(direction="worse")):
            report = copy.deepcopy(self.report)
            report["comparisons"][1]["groups"][0]["metrics"]["top1"].update(change)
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

    def test_equal_truncation_of_both_timing_arms(self):
        # Remove one key from all arms of one stratum, including schedule pairs.
        for pair in self.report["comparisons"][10:15]:
            metric = pair["groups"][0]["metrics"]["update_ns"]
            for side in ("candidate", "reference"):
                metric[side]["count"] -= 30
        self.assertEqual(self.gate(self.report), "hold")

    def test_independent_timing_plan_matches_basic_key_count(self):
        self.baseline["plans"]["timing"]["strata"][0]["expected_updates_per_pass"] -= 1
        self.assertEqual(self.gate(self.report), "hold")

    def test_equal_truncation_of_both_physical_frame_series(self):
        self.report["presentation"][0].update(faster(270))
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
