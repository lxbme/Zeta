import {
  Bar,
  BarChart,
  CartesianGrid,
  Cell,
  Pie,
  PieChart,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts";
import type { StatsSnapshot } from "../types";
import { Badge } from "./ui/badge";

interface Props {
  stats: StatsSnapshot | null;
}

function formatUptime(secs: number): string {
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  if (h > 0) return `${h}h ${m}m`;
  if (m > 0) return `${m}m`;
  return `${secs}s`;
}

function formatCompact(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 10_000) return `${(n / 1_000).toFixed(1)}k`;
  return n.toLocaleString();
}

function ChartTooltip({
  active,
  payload,
  label,
  unit = "",
}: {
  active?: boolean;
  payload?: Array<{
    name?: string;
    value?: number;
    color?: string;
    payload?: { fill?: string; color?: string };
  }>;
  label?: string;
  unit?: string;
}) {
  if (!active || !payload || payload.length === 0) return null;
  return (
    <div className="rounded-[7px] border border-white/[0.12] bg-[#18181b]/95 px-2.5 py-1.5 text-[11.5px] shadow-lg">
      {label && <div className="mb-1 font-medium text-[#e4e4e7]">{label}</div>}
      <div className="space-y-0.5">
        {payload.map((entry, idx) => {
          const swatch = entry.color || entry.payload?.fill || entry.payload?.color || "#3b82f6";
          return (
            <div key={idx} className="flex items-center justify-between gap-4 tabular-nums">
              <span className="flex items-center gap-1.5 text-[#a1a1aa]">
                <span
                  className="inline-block h-2 w-2 rounded-[2px]"
                  style={{ backgroundColor: swatch }}
                />
                {entry.name}
              </span>
              <span className="font-mono font-medium text-white">
                {typeof entry.value === "number" ? entry.value.toLocaleString() : entry.value}
                {unit}
              </span>
            </div>
          );
        })}
      </div>
    </div>
  );
}

export function TelemetryDashboard({ stats }: Props) {
  const totalKeystrokes = stats?.total_keystrokes ?? 0;
  const l0 = stats?.l0_passthrough ?? 0;
  const l1 = stats?.l1_sync_evals ?? 0;
  const replaces = stats?.stream_replaces ?? 0;
  const tabPicks = stats?.tab_picks ?? 0;
  const undoFlips = stats?.undo_flips ?? 0;
  const l2Reqs = stats?.l2_requests ?? 0;
  const l2Errors = stats?.l2_errors ?? 0;

  const semTriggers = stats?.semantic_triggers ?? 0;
  const semSuggestions = stats?.semantic_suggestions ?? 0;
  const semAccepts = stats?.semantic_accepts ?? 0;
  const semAuto = stats?.semantic_auto_applies ?? 0;
  const semIgnores = stats?.semantic_ignores ?? 0;
  const semUndos = stats?.semantic_undos ?? 0;
  const semErrors = stats?.semantic_errors ?? 0;

  const acceptDenom = Math.max(1, semSuggestions + semAuto);
  const acceptRate =
    semSuggestions + semAuto > 0
      ? `${(((semAccepts + semAuto) / acceptDenom) * 100).toFixed(1)}%`
      : "—";

  const privacyPwd = stats?.privacy_password_blocks ?? 0;
  const privacyApp = stats?.privacy_app_blocks ?? 0;
  const privacySecret = stats?.privacy_secret_blocks ?? 0;
  const privacyTotal = privacyPwd + privacyApp + privacySecret;

  const cloudReqs = stats?.cloud_daily_requests ?? 0;
  const cloudMaxReqs = Math.max(1, stats?.daily_max_requests ?? 1500);
  const cloudCost = stats?.cloud_daily_estimated_cost_usd ?? 0;
  const cloudMaxCost = Math.max(0.01, stats?.daily_max_cost_usd ?? 0.5);
  const promptTokens = stats?.cloud_daily_prompt_tokens ?? 0;
  const compTokens = stats?.cloud_daily_completion_tokens ?? 0;
  const totalTokens = promptTokens + compTokens;

  const reqRatio = Math.min(100, (cloudReqs / cloudMaxReqs) * 100);
  const costRatio = Math.min(100, (cloudCost / cloudMaxCost) * 100);

  const routedTotal = l0 + l1;
  const l0Pct = routedTotal > 0 ? (l0 / routedTotal) * 100 : 0;
  const l1Pct = routedTotal > 0 ? (l1 / routedTotal) * 100 : 0;

  // Restrained monochrome + single accent palette
  const interactionData = [
    { name: "流式替换", count: replaces, fill: "#3b82f6" },
    { name: "L2 重排", count: l2Reqs, fill: "#a1a1aa" },
    { name: "Tab 选词", count: tabPicks, fill: "#71717a" },
    { name: "撤销翻转", count: undoFlips, fill: "#52525b" },
  ];
  const hasInteractions = interactionData.some((d) => d.count > 0);

  const l1P50 = stats?.l1_latency_p50_us ?? 0;
  const l1P99 = stats?.l1_latency_p99_us ?? 0;
  const l2P50 = stats?.l2_latency_p50_ms ?? 0;
  const l2P99 = stats?.l2_latency_p99_ms ?? 0;
  const semP50 = stats?.semantic_latency_p50_ms ?? 0;
  const semP99 = stats?.semantic_latency_p99_ms ?? 0;

  const latencyTiers = [
    {
      name: "L1 本地同步引擎",
      desc: "按键实时候选评估 · 目标 <10ms",
      p50: l1P50,
      p99: l1P99,
      unit: "μs",
      max: Math.max(200, l1P99 * 1.25),
      meta: `${l1.toLocaleString()} 次评估`,
    },
    {
      name: "L2 本地小模型重排",
      desc: "歧义短语异步重排 · 目标 <80ms",
      p50: l2P50,
      p99: l2P99,
      unit: "ms",
      max: Math.max(100, l2P99 * 1.25),
      meta: l2Errors > 0 ? `${l2Reqs} 次请求 · ${l2Errors} 异常` : `${l2Reqs} 次请求`,
    },
    {
      name: "L3 异步语境校验",
      desc: "停顿 700ms 后后台复核（不阻塞按键）",
      p50: semP50,
      p99: semP99,
      unit: "ms",
      max: Math.max(2500, semP99 * 1.2),
      meta: `${semTriggers} 次触发`,
    },
  ];

  const semanticBreakdown = [
    { name: "采纳建议", value: semAccepts, color: "#10b981" },
    { name: "自动回改", value: semAuto, color: "#3b82f6" },
    { name: "忽略建议", value: semIgnores, color: "#52525b" },
    { name: "撤回回改", value: semUndos, color: "#f59e0b" },
    { name: "调用异常", value: semErrors, color: "#ef4444" },
  ];
  const semanticTotalOutcomes = semanticBreakdown.reduce((acc, item) => acc + item.value, 0);
  const donutData =
    semanticTotalOutcomes > 0
      ? semanticBreakdown.filter((d) => d.value > 0)
      : [{ name: "暂无记录", value: 1, color: "#27272a" }];

  const privacyItems = [
    { name: "密码框直通", count: privacyPwd, color: "#3b82f6" },
    { name: "终端与黑名单", count: privacyApp, color: "#a1a1aa" },
    { name: "密钥正则拦截", count: privacySecret, color: "#f59e0b" },
  ];

  return (
    <div className="mx-auto max-w-[960px] space-y-6 px-7 py-6">
      {/* Unified 4-Column Metric Summary Strip (Zero floating cards) */}
      <div className="grid grid-cols-2 divide-y divide-white/[0.06] rounded-[10px] border border-white/[0.08] bg-[#19191c] lg:grid-cols-4 lg:divide-y-0 lg:divide-x">
        <div className="px-4 py-3.5">
          <div className="text-[11.5px] text-[#8b8b96]">总按键吞吐</div>
          <div className="mt-1.5 flex items-baseline gap-2">
            <span className="text-[22px] font-semibold tracking-tight text-white tabular-nums">
              {formatCompact(totalKeystrokes)}
            </span>
            <span className="text-[11.5px] text-[#757580] tabular-nums">
              运行 {formatUptime(stats?.uptime_secs ?? 0)}
            </span>
          </div>
          <div className="mt-1 text-[11.5px] text-[#757580] tabular-nums">
            自动替换 {replaces} 次 · {stats?.day_key ?? "today"}
          </div>
        </div>

        <div className="px-4 py-3.5">
          <div className="text-[11.5px] text-[#8b8b96]">本地同步延迟 (L1 P50)</div>
          <div className="mt-1.5 flex items-baseline gap-2">
            <span className="text-[22px] font-semibold tracking-tight text-white tabular-nums">
              {l1P50}
              <span className="ml-0.5 text-[13px] font-normal text-[#8b8b96]">μs</span>
            </span>
            <span className="text-[11.5px] text-[#757580] tabular-nums">P99 {l1P99}μs</span>
          </div>
          <div className="mt-1 text-[11.5px] text-[#757580] tabular-nums">
            L2 小模型 P50 {l2P50}ms
          </div>
        </div>

        <div className="px-4 py-3.5">
          <div className="text-[11.5px] text-[#8b8b96]">语义建议采纳率</div>
          <div className="mt-1.5 flex items-baseline gap-2">
            <span className="text-[22px] font-semibold tracking-tight text-white tabular-nums">
              {acceptRate}
            </span>
            <span className="text-[11.5px] text-[#757580] tabular-nums">触发 {semTriggers} 次</span>
          </div>
          <div className="mt-1 text-[11.5px] text-[#757580] tabular-nums">
            采纳 {semAccepts} · 建议 {semSuggestions} · 撤回 {semUndos}
          </div>
        </div>

        <div className="px-4 py-3.5">
          <div className="flex items-center justify-between">
            <span className="text-[11.5px] text-[#8b8b96]">今日云端估算</span>
            {stats?.cloud_budget_tripped && <Badge variant="destructive">已熔断</Badge>}
          </div>
          <div className="mt-1.5 flex items-baseline gap-2">
            <span className="text-[22px] font-semibold tracking-tight text-white tabular-nums">
              ${cloudCost.toFixed(4)}
            </span>
            <span className="text-[11.5px] text-[#757580] tabular-nums">
              / ${cloudMaxCost.toFixed(2)}
            </span>
          </div>
          <div className="mt-1 text-[11.5px] text-[#757580] tabular-nums">
            隐私拦截 {privacyTotal} 次 · {formatCompact(totalTokens)} tok
          </div>
        </div>
      </div>

      {/* Band 1: Unified 2-Column Panel — Input Activity & Tiered Latency */}
      <div className="grid grid-cols-1 divide-y divide-white/[0.06] rounded-[10px] border border-white/[0.08] bg-[#19191c] lg:grid-cols-2 lg:divide-y-0 lg:divide-x">
        {/* Left: Routing Ratio + Same-Scale Interaction Chart */}
        <div className="p-5 flex flex-col justify-between gap-5">
          <div>
            <h3 className="text-[13px] font-medium text-[#ececee]">输入路由与交互分布</h3>
            <p className="mt-0.5 text-[11.5px] text-[#7f7f89]">
              先看直通与评估占比，再对比同量级的替换与纠错操作
            </p>
          </div>

          {/* Routing Split Bar */}
          <div className="space-y-2">
            <div className="flex items-center justify-between text-[11.5px] tabular-nums">
              <span className="text-[#a1a1aa]">
                L0 零打断直通 <strong className="font-mono text-[#ececee]">{l0.toLocaleString()}</strong>{" "}
                <span className="text-[#757580]">({l0Pct.toFixed(0)}%)</span>
              </span>
              <span className="text-[#a1a1aa]">
                L1 本地评估 <strong className="font-mono text-[#ececee]">{l1.toLocaleString()}</strong>{" "}
                <span className="text-[#757580]">({l1Pct.toFixed(0)}%)</span>
              </span>
            </div>
            <div className="flex h-2 w-full overflow-hidden rounded-full bg-white/[0.07]">
              {routedTotal > 0 ? (
                <>
                  <div className="h-full bg-[#e4e4e7]" style={{ width: `${l0Pct}%` }} />
                  <div className="h-full bg-[#3b82f6]" style={{ width: `${l1Pct}%` }} />
                </>
              ) : (
                <div className="h-full w-full bg-white/[0.04]" />
              )}
            </div>
          </div>

          {/* Same-Scale Interaction Bar Chart */}
          <div className="relative h-[168px] w-full">
            <ResponsiveContainer width="100%" height="100%">
              <BarChart
                data={interactionData}
                margin={{ top: 6, right: 6, left: -20, bottom: 0 }}
                barCategoryGap="30%"
              >
                <CartesianGrid stroke="rgba(255,255,255,0.06)" strokeDasharray="3 3" vertical={false} />
                <XAxis
                  dataKey="name"
                  tick={{ fill: "#8f8f99", fontSize: 11.5 }}
                  axisLine={{ stroke: "rgba(255,255,255,0.08)" }}
                  tickLine={false}
                />
                <YAxis
                  tick={{ fill: "#70707a", fontSize: 11 }}
                  axisLine={false}
                  tickLine={false}
                  allowDecimals={false}
                />
                <Tooltip
                  cursor={{ fill: "rgba(255,255,255,0.03)" }}
                  content={<ChartTooltip unit=" 次" />}
                />
                <Bar
                  dataKey="count"
                  name="次数"
                  radius={[4, 4, 0, 0]}
                  maxBarSize={32}
                  isAnimationActive={false}
                >
                  {interactionData.map((entry, idx) => (
                    <Cell key={idx} fill={entry.fill} />
                  ))}
                </Bar>
              </BarChart>
            </ResponsiveContainer>
            {!hasInteractions && (
              <div className="pointer-events-none absolute inset-0 flex items-center justify-center pb-4 text-[12px] text-[#757580]">
                等待本会话打字采样
              </div>
            )}
          </div>
        </div>

        {/* Right: Independent-Scale Latency Rows (No nested cards) */}
        <div className="p-5 flex flex-col justify-between">
          <div className="flex items-start justify-between gap-2">
            <div>
              <h3 className="text-[13px] font-medium text-[#ececee]">分层响应延迟 (P50 / P99)</h3>
              <p className="mt-0.5 text-[11.5px] text-[#7f7f89]">
                各层独立标尺展示，避免微秒级与毫秒级互相压扁
              </p>
            </div>
            <div className="flex items-center gap-3 pt-0.5 text-[11px] text-[#7f7f89]">
              <span className="flex items-center gap-1">
                <span className="h-2 w-2 rounded-[2px] bg-[#3b82f6]" />
                P50
              </span>
              <span className="flex items-center gap-1">
                <span className="h-2 w-2 rounded-[2px] bg-[#3b82f6]/35" />
                P99
              </span>
            </div>
          </div>

          <div className="mt-5 divide-y divide-white/[0.06]">
            {latencyTiers.map((tier) => {
              const p50Pct =
                tier.p50 > 0 ? Math.max(4, Math.min(100, (tier.p50 / tier.max) * 100)) : 0;
              const p99Pct =
                tier.p99 > 0 ? Math.max(p50Pct + 2, Math.min(100, (tier.p99 / tier.max) * 100)) : 0;

              return (
                <div key={tier.name} className="py-3.5 first:pt-0 last:pb-0 space-y-2">
                  <div className="flex items-baseline justify-between gap-2">
                    <div>
                      <div className="text-[12.5px] font-medium text-[#e4e4e7]">{tier.name}</div>
                      <div className="text-[11px] text-[#757580]">
                        {tier.desc} · {tier.meta}
                      </div>
                    </div>
                    <div className="text-right font-mono text-[12px] tabular-nums shrink-0">
                      <span className="text-[#ececee]">
                        {tier.p50}
                        {tier.unit}
                      </span>
                      <span className="mx-1 text-[#52525b]">/</span>
                      <span className="text-[#8f8f99]">
                        {tier.p99}
                        {tier.unit}
                      </span>
                    </div>
                  </div>
                  <div className="relative h-1.5 w-full overflow-hidden rounded-full bg-white/[0.07]">
                    {p99Pct > 0 && (
                      <div
                        className="absolute inset-y-0 left-0 rounded-full bg-[#3b82f6]/35"
                        style={{ width: `${p99Pct}%` }}
                      />
                    )}
                    {p50Pct > 0 && (
                      <div
                        className="absolute inset-y-0 left-0 rounded-full bg-[#3b82f6]"
                        style={{ width: `${p50Pct}%` }}
                      />
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      </div>

      {/* Band 2: Unified 2-Column Panel — Semantic Loop & Privacy/Quota */}
      <div className="grid grid-cols-1 divide-y divide-white/[0.06] rounded-[10px] border border-white/[0.08] bg-[#19191c] lg:grid-cols-2 lg:divide-y-0 lg:divide-x">
        {/* Left: Semantic Donut */}
        <div className="p-5">
          <div className="flex items-baseline justify-between mb-4">
            <div>
              <h3 className="text-[13px] font-medium text-[#ececee]">语境纠错闭环</h3>
              <p className="mt-0.5 text-[11.5px] text-[#7f7f89]">异步同音错字建议的采纳与忽略占比</p>
            </div>
            <span className="font-mono text-[11.5px] text-[#757580] tabular-nums">
              {semanticTotalOutcomes} 次
            </span>
          </div>

          <div className="grid grid-cols-12 items-center gap-4">
            <div className="relative col-span-5 h-[152px]">
              <ResponsiveContainer width="100%" height="100%">
                <PieChart>
                  <Pie
                    data={donutData}
                    dataKey="value"
                    nameKey="name"
                    cx="50%"
                    cy="50%"
                    startAngle={90}
                    endAngle={-270}
                    innerRadius={44}
                    outerRadius={62}
                    stroke="#19191c"
                    strokeWidth={donutData.length > 1 ? 2 : 0}
                    paddingAngle={donutData.length > 1 ? 2 : 0}
                    isAnimationActive={false}
                  >
                    {donutData.map((entry, idx) => (
                      <Cell key={idx} fill={entry.color} />
                    ))}
                  </Pie>
                  <Tooltip content={<ChartTooltip unit=" 次" />} />
                </PieChart>
              </ResponsiveContainer>
              <div className="pointer-events-none absolute inset-0 flex flex-col items-center justify-center">
                <span className="text-[17px] font-semibold text-white tabular-nums">
                  {acceptRate}
                </span>
                <span className="text-[10.5px] text-[#757580]">采纳率</span>
              </div>
            </div>

            <div className="col-span-7 divide-y divide-white/[0.05]">
              {semanticBreakdown.map((item) => {
                const pct =
                  semanticTotalOutcomes > 0
                    ? ((item.value / semanticTotalOutcomes) * 100).toFixed(0)
                    : "0";
                return (
                  <div
                    key={item.name}
                    className="flex items-center justify-between py-1.5 text-[12px] tabular-nums"
                  >
                    <span className="flex items-center gap-2 text-[#a1a1aa]">
                      <span
                        className="h-2 w-2 rounded-full"
                        style={{ backgroundColor: item.color }}
                      />
                      {item.name}
                    </span>
                    <span className="font-mono text-[#ececee]">
                      {item.value}
                      <span className="ml-2 inline-block w-8 text-right text-[#757580]">{pct}%</span>
                    </span>
                  </div>
                );
              })}
            </div>
          </div>
        </div>

        {/* Right: Privacy Guardrails & Cloud Quotas */}
        <div className="p-5 flex flex-col justify-between gap-5">
          {/* Privacy */}
          <div className="space-y-2.5">
            <div className="flex items-baseline justify-between">
              <h3 className="text-[13px] font-medium text-[#ececee]">隐私拦截统计</h3>
              <span className="font-mono text-[11.5px] text-[#a1a1aa] tabular-nums">
                累计 {privacyTotal} 次
              </span>
            </div>
            <div className="flex h-2 w-full overflow-hidden rounded-full bg-white/[0.07]">
              {privacyTotal > 0 ? (
                privacyItems.map((item) =>
                  item.count > 0 ? (
                    <div
                      key={item.name}
                      style={{
                        width: `${(item.count / privacyTotal) * 100}%`,
                        backgroundColor: item.color,
                      }}
                      title={`${item.name}: ${item.count}`}
                    />
                  ) : null
                )
              ) : (
                <div className="w-full bg-white/[0.04]" />
              )}
            </div>
            <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px] tabular-nums">
              {privacyItems.map((item) => (
                <span key={item.name} className="flex items-center gap-1.5 text-[#8f8f99]">
                  <span
                    className="h-1.5 w-1.5 rounded-full"
                    style={{ backgroundColor: item.color }}
                  />
                  {item.name}
                  <strong className="font-mono font-medium text-[#e4e4e7]">{item.count}</strong>
                </span>
              ))}
            </div>
          </div>

          {/* Quotas */}
          <div className="border-t border-white/[0.06] pt-4 space-y-3">
            <div className="flex items-baseline justify-between">
              <h3 className="text-[13px] font-medium text-[#ececee]">云端配额与 Token</h3>
              <span className="font-mono text-[11px] text-[#757580] tabular-nums">
                In {formatCompact(promptTokens)} / Out {formatCompact(compTokens)}
              </span>
            </div>

            <div className="space-y-2.5">
              <div>
                <div className="mb-1 flex justify-between text-[11.5px] tabular-nums">
                  <span className="text-[#8f8f99]">日请求配额</span>
                  <span className="font-mono text-[#d4d4d8]">
                    {cloudReqs} / {cloudMaxReqs} ({reqRatio.toFixed(1)}%)
                  </span>
                </div>
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-white/[0.07]">
                  <div
                    className="h-full rounded-full bg-[#e4e4e7]"
                    style={{ width: `${Math.max(reqRatio, cloudReqs > 0 ? 1.5 : 0)}%` }}
                  />
                </div>
              </div>

              <div>
                <div className="mb-1 flex justify-between text-[11.5px] tabular-nums">
                  <span className="text-[#8f8f99]">日费用软上限</span>
                  <span className="font-mono text-[#d4d4d8]">
                    ${cloudCost.toFixed(4)} / ${cloudMaxCost.toFixed(2)} ({costRatio.toFixed(2)}%)
                  </span>
                </div>
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-white/[0.07]">
                  <div
                    className={`h-full rounded-full ${
                      costRatio > 80 ? "bg-amber-400" : "bg-emerald-400"
                    }`}
                    style={{ width: `${Math.max(costRatio, cloudCost > 0 ? 1.5 : 0)}%` }}
                  />
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
