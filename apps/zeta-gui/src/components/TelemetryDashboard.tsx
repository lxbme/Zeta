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
import { ShieldCheck } from "lucide-react";
import type { DaemonStatus, InputMode, SemanticApplyMode, StatsSnapshot } from "../types";
import { Badge } from "./ui/badge";
import { Tabs, TabsList, TabsTrigger } from "./ui/tabs";

interface Props {
  status: DaemonStatus | null;
  stats: StatsSnapshot | null;
  onModeChange: (mode: InputMode) => void;
  onSemanticChange: (mode: "off" | SemanticApplyMode) => void;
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
  payload?: Array<{ name?: string; value?: number; color?: string }>;
  label?: string;
  unit?: string;
}) {
  if (!active || !payload || payload.length === 0) return null;
  return (
    <div className="rounded-md border border-zinc-800 bg-zinc-950/95 px-2.5 py-1.5 text-[11px] shadow-xl">
      {label && <div className="mb-1 font-medium text-zinc-300">{label}</div>}
      <div className="space-y-0.5">
        {payload.map((entry, idx) => (
          <div key={idx} className="flex items-center justify-between gap-4 tabular-nums">
            <span className="flex items-center gap-1.5 text-zinc-400">
              <span
                className="inline-block h-2 w-2 rounded-[2px]"
                style={{ backgroundColor: entry.color || "#e4e4e7" }}
              />
              {entry.name}
            </span>
            <span className="font-mono font-medium text-zinc-100">
              {typeof entry.value === "number" ? entry.value.toLocaleString() : entry.value}
              {unit}
            </span>
          </div>
        ))}
      </div>
    </div>
  );
}

export function TelemetryDashboard({ status, stats, onModeChange, onSemanticChange }: Props) {
  const totalKeystrokes = stats?.total_keystrokes ?? 0;
  const l0 = stats?.l0_passthrough ?? 0;
  const l1 = stats?.l1_sync_evals ?? 0;
  const replaces = stats?.stream_replaces ?? 0;
  const tabPicks = stats?.tab_picks ?? 0;
  const undoFlips = stats?.undo_flips ?? 0;
  const l2Reqs = stats?.l2_requests ?? 0;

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

  // Chart 1: Pipeline activity breakdown
  const pipelineData = [
    { name: "L0 零打断直通", count: l0, fill: "#e4e4e7" },
    { name: "L1 本地评估", count: l1, fill: "#a1a1aa" },
    { name: "流式原地替换", count: replaces, fill: "#3b82f6" },
    { name: "L2 小模型重排", count: l2Reqs, fill: "#8b5cf6" },
    { name: "Tab 候选选词", count: tabPicks, fill: "#10b981" },
    { name: "Alt+⌫ 撤销翻转", count: undoFlips, fill: "#f59e0b" },
  ];

  // Chart 2: Multi-tier latency comparison (ms)
  const l1P50Ms = Number(((stats?.l1_latency_p50_us ?? 0) / 1000).toFixed(2));
  const l1P99Ms = Number(((stats?.l1_latency_p99_us ?? 0) / 1000).toFixed(2));
  const latencyData = [
    {
      tier: "L1 同步引擎",
      P50: l1P50Ms,
      P99: l1P99Ms,
      rawLabel: `${stats?.l1_latency_p50_us ?? 0}μs / ${stats?.l1_latency_p99_us ?? 0}μs`,
    },
    {
      tier: "L2 本地模型",
      P50: stats?.l2_latency_p50_ms ?? 0,
      P99: stats?.l2_latency_p99_ms ?? 0,
      rawLabel: `${stats?.l2_latency_p50_ms ?? 0}ms / ${stats?.l2_latency_p99_ms ?? 0}ms`,
    },
    {
      tier: "云端语义校验",
      P50: stats?.semantic_latency_p50_ms ?? 0,
      P99: stats?.semantic_latency_p99_ms ?? 0,
      rawLabel: `${stats?.semantic_latency_p50_ms ?? 0}ms / ${stats?.semantic_latency_p99_ms ?? 0}ms`,
    },
  ];

  // Chart 3: Semantic verification outcome donut
  const semanticBreakdown = [
    { name: "采纳建议", value: semAccepts, color: "#10b981" },
    { name: "无感回改", value: semAuto, color: "#3b82f6" },
    { name: "忽略建议", value: semIgnores, color: "#52525b" },
    { name: "撤回回改", value: semUndos, color: "#f59e0b" },
    { name: "调用异常", value: semErrors, color: "#ef4444" },
  ];
  const semanticTotalOutcomes = semanticBreakdown.reduce((acc, item) => acc + item.value, 0);
  const donutData =
    semanticTotalOutcomes > 0
      ? semanticBreakdown.filter((d) => d.value > 0)
      : [{ name: "暂无记录", value: 1, color: "#27272a" }];

  // Chart 4: Privacy blocks
  const privacyItems = [
    { name: "密码框直通", count: privacyPwd, color: "#3b82f6" },
    { name: "终端/黑名单应用", count: privacyApp, color: "#a855f7" },
    { name: "密钥正则拦截", count: privacySecret, color: "#f59e0b" },
  ];

  const semanticTabValue = !status?.semantic_enabled
    ? "off"
    : status.semantic_apply_mode === "auto_apply"
      ? "auto_apply"
      : "suggest";

  return (
    <div className="flex flex-col">
      {/* Unified Hairline KPI Strip (Zero floating cards) */}
      <div className="grid grid-cols-2 lg:grid-cols-4 divide-y lg:divide-y-0 divide-x divide-zinc-800/80 border-b border-zinc-800/80">
        <div className="px-5 py-4">
          <div className="text-[11px] font-medium text-zinc-500">总按键吞吐</div>
          <div className="mt-1.5 flex items-baseline gap-2">
            <span className="text-2xl font-semibold tracking-tight text-zinc-50 tabular-nums">
              {formatCompact(totalKeystrokes)}
            </span>
            <span className="text-[11px] text-zinc-500 tabular-nums">
              运行时长 {formatUptime(stats?.uptime_secs ?? 0)}
            </span>
          </div>
          <div className="mt-1 text-[11px] text-zinc-500 tabular-nums">
            直通 {formatCompact(l0)} · 替换 {replaces} 次
          </div>
        </div>

        <div className="px-5 py-4">
          <div className="text-[11px] font-medium text-zinc-500">本地同步延迟 (L1 P50)</div>
          <div className="mt-1.5 flex items-baseline gap-2">
            <span className="text-2xl font-semibold tracking-tight text-zinc-50 tabular-nums">
              {stats?.l1_latency_p50_us ?? 0}
              <span className="ml-0.5 text-sm font-normal text-zinc-400">μs</span>
            </span>
            <span className="text-[11px] text-zinc-500 tabular-nums">
              P99 {stats?.l1_latency_p99_us ?? 0}μs
            </span>
          </div>
          <div className="mt-1 text-[11px] text-zinc-500 tabular-nums">
            L2 小模型 P50 {stats?.l2_latency_p50_ms ?? 0}ms · 请求 {l2Reqs}
          </div>
        </div>

        <div className="px-5 py-4">
          <div className="text-[11px] font-medium text-zinc-500">语义建议采纳率</div>
          <div className="mt-1.5 flex items-baseline gap-2">
            <span className="text-2xl font-semibold tracking-tight text-zinc-50 tabular-nums">
              {acceptRate}
            </span>
            <span className="text-[11px] text-zinc-500 tabular-nums">
              触发 {semTriggers} 次
            </span>
          </div>
          <div className="mt-1 text-[11px] text-zinc-500 tabular-nums">
            采纳 {semAccepts} · 建议 {semSuggestions} · 撤回 {semUndos}
          </div>
        </div>

        <div className="px-5 py-4">
          <div className="flex items-center justify-between">
            <span className="text-[11px] font-medium text-zinc-500">今日云端估算</span>
            {stats?.cloud_budget_tripped && <Badge variant="warning">已熔断</Badge>}
          </div>
          <div className="mt-1.5 flex items-baseline gap-2">
            <span className="text-2xl font-semibold tracking-tight text-zinc-50 tabular-nums">
              ${cloudCost.toFixed(4)}
            </span>
            <span className="text-[11px] text-zinc-500 tabular-nums">
              / ${cloudMaxCost.toFixed(2)}
            </span>
          </div>
          <div className="mt-1 text-[11px] text-zinc-500 tabular-nums">
            请求 {cloudReqs} / {cloudMaxReqs} · {formatCompact(totalTokens)} tok
          </div>
        </div>
      </div>

      {/* Primary Charts Band: Pipeline Distribution + Tiered Latency */}
      <div className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-zinc-800/80 border-b border-zinc-800/80">
        {/* Left: Input Pipeline Funnel */}
        <div className="lg:col-span-7 p-5">
          <div className="flex items-center justify-between mb-4">
            <div>
              <h3 className="text-xs font-medium text-zinc-200">输入管道分流与交互分布</h3>
              <p className="text-[11px] text-zinc-500 mt-0.5">
                L0 零打断直通与各层解码、原地替换、人工介入频次统计
              </p>
            </div>
            <span className="font-mono text-[11px] text-zinc-500 tabular-nums">
              {stats?.day_key ?? "today"}
            </span>
          </div>

          <div className="h-[210px] w-full">
            <ResponsiveContainer width="100%" height="100%">
              <BarChart
                data={pipelineData}
                layout="vertical"
                margin={{ top: 2, right: 28, left: 4, bottom: 2 }}
                barCategoryGap={10}
              >
                <CartesianGrid stroke="#27272a" strokeDasharray="3 3" horizontal={false} />
                <XAxis
                  type="number"
                  tick={{ fill: "#71717a", fontSize: 11 }}
                  axisLine={{ stroke: "#27272a" }}
                  tickLine={false}
                  allowDecimals={false}
                />
                <YAxis
                  type="category"
                  dataKey="name"
                  width={116}
                  tick={{ fill: "#a1a1aa", fontSize: 11 }}
                  axisLine={false}
                  tickLine={false}
                />
                <Tooltip
                  cursor={{ fill: "rgba(255,255,255,0.03)" }}
                  content={<ChartTooltip unit=" 次" />}
                />
                <Bar
                  dataKey="count"
                  name="触发次数"
                  radius={[0, 4, 4, 0]}
                  maxBarSize={18}
                  isAnimationActive={false}
                >
                  {pipelineData.map((entry, index) => (
                    <Cell key={index} fill={entry.fill} />
                  ))}
                </Bar>
              </BarChart>
            </ResponsiveContainer>
          </div>
        </div>

        {/* Right: Latency P50 / P99 Comparison */}
        <div className="lg:col-span-5 p-5 flex flex-col justify-between">
          <div className="flex items-center justify-between mb-4">
            <div>
              <h3 className="text-xs font-medium text-zinc-200">分层引擎延迟 (P50 / P99)</h3>
              <p className="text-[11px] text-zinc-500 mt-0.5">单位：毫秒 (ms)</p>
            </div>
            <div className="flex items-center gap-3 text-[11px] text-zinc-400">
              <span className="flex items-center gap-1.5">
                <span className="h-2 w-2 rounded-[2px] bg-zinc-200" />
                P50
              </span>
              <span className="flex items-center gap-1.5">
                <span className="h-2 w-2 rounded-[2px] bg-zinc-600" />
                P99
              </span>
            </div>
          </div>

          <div className="relative h-[168px] w-full">
            <ResponsiveContainer width="100%" height="100%">
              <BarChart
                data={latencyData}
                margin={{ top: 4, right: 8, left: -12, bottom: 0 }}
                barGap={4}
              >
                <CartesianGrid stroke="#27272a" strokeDasharray="3 3" vertical={false} />
                <XAxis
                  dataKey="tier"
                  tick={{ fill: "#a1a1aa", fontSize: 11 }}
                  axisLine={{ stroke: "#27272a" }}
                  tickLine={false}
                />
                <YAxis
                  tick={{ fill: "#71717a", fontSize: 11 }}
                  axisLine={false}
                  tickLine={false}
                />
                <Tooltip
                  cursor={{ fill: "rgba(255,255,255,0.03)" }}
                  content={<ChartTooltip unit=" ms" />}
                />
                <Bar
                  dataKey="P50"
                  name="P50 延迟"
                  fill="#e4e4e7"
                  radius={[3, 3, 0, 0]}
                  maxBarSize={24}
                  isAnimationActive={false}
                />
                <Bar
                  dataKey="P99"
                  name="P99 延迟"
                  fill="#52525b"
                  radius={[3, 3, 0, 0]}
                  maxBarSize={24}
                  isAnimationActive={false}
                />
              </BarChart>
            </ResponsiveContainer>
            {latencyData.every((d) => d.P50 === 0 && d.P99 === 0) && (
              <div className="pointer-events-none absolute inset-0 flex items-center justify-center pb-5">
                <span className="rounded border border-zinc-800/80 bg-zinc-950/90 px-2.5 py-1 text-[11px] text-zinc-500">
                  等待本会话打字采样后绘制柱图
                </span>
              </div>
            )}
          </div>

          <div className="mt-3 grid grid-cols-3 gap-2 border-t border-zinc-800/70 pt-2.5 text-[11px]">
            {latencyData.map((item) => (
              <div key={item.tier}>
                <div className="text-zinc-500">{item.tier}</div>
                <div className="font-mono text-zinc-300 tabular-nums mt-0.5">{item.rawLabel}</div>
              </div>
            ))}
          </div>
        </div>
      </div>

      {/* Secondary Charts Band: Semantic Donut + Privacy & Cloud Quota */}
      <div className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-zinc-800/80 border-b border-zinc-800/80">
        {/* Left: Semantic Outcomes Donut */}
        <div className="lg:col-span-6 p-5">
          <div className="mb-3">
            <h3 className="text-xs font-medium text-zinc-200">语义校验决策闭环</h3>
            <p className="text-[11px] text-zinc-500 mt-0.5">
              异步语境纠偏的采纳、忽略与撤回占比
            </p>
          </div>

          <div className="grid grid-cols-12 items-center gap-4">
            <div className="col-span-5 relative h-[156px]">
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
                    outerRadius={64}
                    stroke="#09090b"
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
                <span className="text-lg font-semibold text-zinc-100 tabular-nums">
                  {semanticTotalOutcomes}
                </span>
                <span className="text-[10px] text-zinc-500">闭环次数</span>
              </div>
            </div>

            <div className="col-span-7 space-y-2">
              {semanticBreakdown.map((item) => {
                const pct =
                  semanticTotalOutcomes > 0
                    ? ((item.value / semanticTotalOutcomes) * 100).toFixed(0)
                    : "0";
                return (
                  <div
                    key={item.name}
                    className="flex items-center justify-between text-xs border-b border-zinc-800/50 pb-1.5 last:border-0 last:pb-0"
                  >
                    <span className="flex items-center gap-2 text-zinc-400">
                      <span
                        className="h-2 w-2 rounded-full"
                        style={{ backgroundColor: item.color }}
                      />
                      {item.name}
                    </span>
                    <span className="font-mono text-[11px] text-zinc-200 tabular-nums">
                      {item.value}
                      <span className="ml-1.5 text-zinc-500 w-8 inline-block text-right">
                        {pct}%
                      </span>
                    </span>
                  </div>
                );
              })}
            </div>
          </div>
        </div>

        {/* Right: Privacy Guardrails & Cloud Quota Meters */}
        <div className="lg:col-span-6 p-5 flex flex-col justify-between gap-4">
          {/* Privacy Guardrails */}
          <div>
            <div className="flex items-center justify-between mb-2.5">
              <div className="flex items-center gap-1.5">
                <ShieldCheck className="w-3.5 h-3.5 text-emerald-400" />
                <h3 className="text-xs font-medium text-zinc-200">零泄露隐私拦截分布</h3>
              </div>
              <span className="font-mono text-[11px] text-zinc-400 tabular-nums">
                累计拦截 {privacyTotal} 次
              </span>
            </div>

            {/* Proportional stacked strip */}
            <div className="flex h-2 w-full overflow-hidden rounded-full bg-zinc-900 border border-zinc-800/80">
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
                <div className="w-full bg-zinc-800/40" />
              )}
            </div>

            <div className="mt-2.5 grid grid-cols-3 gap-2">
              {privacyItems.map((item) => (
                <div key={item.name} className="flex items-center justify-between text-[11px]">
                  <span className="flex items-center gap-1.5 text-zinc-500 truncate">
                    <span
                      className="h-1.5 w-1.5 shrink-0 rounded-full"
                      style={{ backgroundColor: item.color }}
                    />
                    {item.name}
                  </span>
                  <span className="font-mono text-zinc-200 tabular-nums">{item.count}</span>
                </div>
              ))}
            </div>
          </div>

          {/* Cloud Budget & Token Quota */}
          <div className="border-t border-zinc-800/70 pt-3.5 space-y-3">
            <div className="flex items-center justify-between">
              <h3 className="text-xs font-medium text-zinc-200">云端预算熔断与 Token 消耗</h3>
              <span className="font-mono text-[11px] text-zinc-500 tabular-nums">
                Prompt {formatCompact(promptTokens)} / Out {formatCompact(compTokens)}
              </span>
            </div>

            <div className="space-y-2">
              <div>
                <div className="flex justify-between text-[11px] mb-1">
                  <span className="text-zinc-400">日请求配额</span>
                  <span className="font-mono text-zinc-300 tabular-nums">
                    {cloudReqs} / {cloudMaxReqs} ({reqRatio.toFixed(1)}%)
                  </span>
                </div>
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-zinc-900">
                  <div
                    className="h-full rounded-full bg-zinc-200 transition-all"
                    style={{ width: `${Math.max(reqRatio, cloudReqs > 0 ? 1.5 : 0)}%` }}
                  />
                </div>
              </div>

              <div>
                <div className="flex justify-between text-[11px] mb-1">
                  <span className="text-zinc-400">日费用软上限</span>
                  <span className="font-mono text-zinc-300 tabular-nums">
                    ${cloudCost.toFixed(4)} / ${cloudMaxCost.toFixed(2)} ({costRatio.toFixed(2)}%)
                  </span>
                </div>
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-zinc-900">
                  <div
                    className={`h-full rounded-full transition-all ${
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

      {/* Linear-style Inline Runtime Controls (Hairline rows, zero cards) */}
      <div className="divide-y divide-zinc-800/80">
        <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-3 px-5 py-3.5">
          <div>
            <div className="text-xs font-medium text-zinc-200">输入交互模式</div>
            <div className="text-[11px] text-zinc-500 mt-0.5">
              流式原地替换默认英文零打断上屏，句末自动替换；传统弹窗为经典拼音选词条
            </div>
          </div>
          <Tabs
            value={status?.input_mode ?? "stream_replace"}
            onValueChange={(v) => onModeChange(v as InputMode)}
          >
            <TabsList>
              <TabsTrigger value="stream_replace">流式原地替换</TabsTrigger>
              <TabsTrigger value="preedit_popup">传统候选弹窗</TabsTrigger>
            </TabsList>
          </Tabs>
        </div>

        <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-3 px-5 py-3.5">
          <div>
            <div className="text-xs font-medium text-zinc-200">异步语义校验大脑</div>
            <div className="text-[11px] text-zinc-500 mt-0.5">
              停顿 700ms 后由大模型结合上下文复核同音词，轻提示模式按 Alt+Return 一键采纳
            </div>
          </div>
          <Tabs
            value={semanticTabValue}
            onValueChange={(v) => onSemanticChange(v as "off" | SemanticApplyMode)}
          >
            <TabsList>
              <TabsTrigger value="suggest">轻提示采纳</TabsTrigger>
              <TabsTrigger value="auto_apply">无感回改</TabsTrigger>
              <TabsTrigger value="off">关闭</TabsTrigger>
            </TabsList>
          </Tabs>
        </div>
      </div>
    </div>
  );
}
