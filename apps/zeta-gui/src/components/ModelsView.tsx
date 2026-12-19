import { useEffect, useState } from "react";
import { ChevronRight, ChevronsUpDown, Download, Loader2 } from "lucide-react";
import { EndpointManager } from "./EndpointManager";
import type {
  AssetStatusDto,
  ConfigSummary,
  DownloadMirror,
  LlmProfileDto,
  LlmProfileUpsert,
  LocalBackendMode,
  ModelsOverviewDto,
  ProfileProbeResult,
  RuntimeBackend,
  RuntimeConfigPatch,
  SemanticApplyMode,
} from "../types";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { SettingsGroup, SettingsRow, SettingsSection } from "./ui/settings-list";
import { Tabs, TabsList, TabsTrigger } from "./ui/tabs";

interface Props {
  models: ModelsOverviewDto | null;
  config: ConfigSummary | null;
  assets: AssetStatusDto | null;
  mirror: DownloadMirror;
  onMirrorChange: (mirror: DownloadMirror) => void;
  onSelectBackend: (mode: LocalBackendMode, modelId?: string, ollamaProfile?: string) => void;
  onDownload: (modelId: string) => void;
  onInstallRuntime: (backend?: RuntimeBackend) => Promise<void>;
  onUpdateRuntime: (patch: RuntimeConfigPatch, message?: string) => Promise<void>;
  onUpsertProfile: (profile: LlmProfileUpsert) => Promise<void>;
  onDeleteProfile: (name: string) => Promise<void>;
  onProbeProfile: (name: string) => Promise<ProfileProbeResult | null>;
}

function sidecarText(state?: string): { label: string; dot: string } {
  switch (state) {
    case "running":
      return { label: "运行中", dot: "bg-emerald-400" };
    case "starting":
      return { label: "启动中", dot: "bg-[#3b82f6]" };
    case "sleeping":
      return { label: "休眠中", dot: "bg-zinc-400" };
    case "missing_binary":
      return { label: "未检测到 llama-server", dot: "bg-amber-400" };
    case "missing_model":
      return { label: "尚未下载模型", dot: "bg-amber-400" };
    case "error":
      return { label: "启动异常", dot: "bg-red-400" };
    default:
      return { label: "待机", dot: "bg-zinc-500" };
  }
}

function ModelPicker({
  layer,
  label,
  value,
  profiles,
  onChange,
}: {
  layer: "L2" | "L3";
  label: string;
  value: string;
  profiles: LlmProfileDto[];
  onChange: (value: string) => void;
}) {
  const isL2 = layer === "L2";
  const selected =
    profiles.some((p) => p.name === value) ||
    (isL2 && (value === "disabled" || value === "managed_local"));

  return (
    <label className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
      <span className="flex items-center gap-2 text-sm font-medium">
        <span className="rounded-md bg-secondary px-2 py-0.5 font-mono text-xs font-semibold">
          {layer}
        </span>
        {label}
      </span>
      <span className="relative w-full max-w-[310px]">
        <select
          aria-label={`${layer} ${label}`}
          value={selected ? value : ""}
          onChange={(e) => onChange(e.target.value)}
          disabled={!isL2 && !profiles.length}
          className="h-9 w-full cursor-pointer appearance-none truncate rounded-lg border border-border bg-background pr-8 pl-3 text-[13px] focus-visible:outline-ring disabled:cursor-default disabled:text-muted-foreground"
        >
          {!selected && (
            <option disabled value="">
              {profiles.length ? "请选择节点" : "暂无节点"}
            </option>
          )}
          {profiles.map((p) => (
            <option key={p.name} value={p.name}>
              {p.name}　/　{p.model}
            </option>
          ))}
          {isL2 && (
            <>
              <option value="managed_local">内置托管模型</option>
              <option value="disabled">关闭 L2</option>
            </>
          )}
        </select>
        <ChevronsUpDown className="pointer-events-none absolute top-1/2 right-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
      </span>
    </label>
  );
}

export function ModelsView({
  models,
  config,
  assets,
  mirror,
  onMirrorChange,
  onSelectBackend,
  onDownload,
  onInstallRuntime,
  onUpdateRuntime,
  onUpsertProfile,
  onDeleteProfile,
  onProbeProfile,
}: Props) {
  const activeProfile = models?.active_profile ?? config?.llm_active_profile ?? "";
  const profiles: LlmProfileDto[] = models?.profiles ?? [];
  const activeDownload = models?.active_download;
  const sysRam = models?.system_ram_gb ?? 0;
  const sidecar = sidecarText(models?.sidecar_state);

  const semanticEnabled = models?.semantic_enabled ?? config?.semantic_enabled ?? false;
  const semanticApplyMode = models?.semantic_apply_mode ?? config?.semantic_apply_mode ?? "suggest";
  const semanticProfileName = models?.semantic_profile ?? config?.semantic_profile ?? "";
  const semanticProfile = profiles.find((p) => p.name === semanticProfileName);

  const semanticMode = semanticEnabled && semanticProfile ? semanticApplyMode : "off";

  // L3 policy / budget form state
  const liveIdleMs = models?.semantic_idle_ms ?? config?.semantic_idle_ms ?? 700;
  const liveMaxReq = models?.daily_max_requests ?? config?.daily_max_requests ?? 1500;
  const liveMaxCost = models?.daily_max_cost_usd ?? config?.daily_max_cost_usd ?? 0.5;

  const [idleMsInput, setIdleMsInput] = useState(String(liveIdleMs));
  const [maxReqInput, setMaxReqInput] = useState(String(liveMaxReq));
  const [maxCostInput, setMaxCostInput] = useState(String(liveMaxCost));
  const [savingL3Policy, setSavingL3Policy] = useState(false);

  useEffect(() => {
    setIdleMsInput(String(liveIdleMs));
    setMaxReqInput(String(liveMaxReq));
    setMaxCostInput(String(liveMaxCost));
  }, [liveIdleMs, liveMaxReq, liveMaxCost]);

  const policySummary = [
    `${liveIdleMs} ms`,
    liveMaxReq ? `${liveMaxReq.toLocaleString()} 次` : "次数不限",
    liveMaxCost
      ? liveMaxCost.toLocaleString("en-US", {
          style: "currency",
          currency: "USD",
          maximumFractionDigits: 6,
        })
      : "预算不限",
  ].join("　·　");

  const l3PolicyDirty =
    Number(idleMsInput) !== liveIdleMs ||
    Number(maxReqInput) !== liveMaxReq ||
    Number(maxCostInput) !== liveMaxCost;

  const handleBackendSwitch = (name: string) => {
    if (name === "disabled" || name === "managed_local") {
      onSelectBackend(name);
    } else {
      onSelectBackend("external_ollama", undefined, name);
    }
  };

  const handleSemanticModeChange = (mode: "off" | SemanticApplyMode) => {
    if (mode === "off") {
      return onUpdateRuntime({ semantic_enabled: false }, "L3 已关闭");
    }
    if (!semanticProfile) return;
    return onUpdateRuntime({ semantic_enabled: true, semantic_apply_mode: mode }, "纠错方式已更新");
  };

  const handleSaveL3Policy = async () => {
    setSavingL3Policy(true);
    try {
      await onUpdateRuntime(
        {
          semantic_idle_ms: Number(idleMsInput),
          daily_max_requests: Number(maxReqInput),
          daily_max_cost_usd: Number(maxCostInput),
        },
        "设置已保存"
      );
    } finally {
      setSavingL3Policy(false);
    }
  };

  return (
    <div className="mx-auto max-w-[760px] space-y-6 px-7 py-6">
      <EndpointManager
        profiles={profiles}
        activeProfile={activeProfile}
        semanticProfile={semanticProfileName}
        semanticEnabled={semanticEnabled}
        onUpsertProfile={onUpsertProfile}
        onDeleteProfile={onDeleteProfile}
        onProbeProfile={onProbeProfile}
      />

      <SettingsSection title="模型分配">
        <SettingsGroup>
          <ModelPicker
            layer="L2"
            label="实时选词"
            value={activeProfile}
            profiles={profiles}
            onChange={handleBackendSwitch}
          />
          <ModelPicker
            layer="L3"
            label="语境纠错"
            value={semanticProfileName}
            profiles={profiles}
            onChange={(name) => void onUpdateRuntime({ semantic_profile: name }, "L3 节点已更新")}
          />
        </SettingsGroup>
      </SettingsSection>

      <SettingsSection title="L3 纠错设置">
        <SettingsGroup>
          <SettingsRow title="纠错方式">
            <Tabs
              value={semanticMode}
              onValueChange={(v) => void handleSemanticModeChange(v as "off" | SemanticApplyMode)}
            >
              <TabsList
                aria-label="纠错方式"
                className="has-focus-visible:ring-2 has-focus-visible:ring-ring"
              >
                <TabsTrigger disabled={!semanticProfile} value="suggest">
                  轻提示
                </TabsTrigger>
                <TabsTrigger disabled={!semanticProfile} value="auto_apply">
                  自动回改
                </TabsTrigger>
                <TabsTrigger value="off">关闭</TabsTrigger>
              </TabsList>
            </Tabs>
          </SettingsRow>
          <details className="group px-4">
            <summary className="flex cursor-pointer list-none flex-wrap items-center gap-2 py-3.5 text-[13px]">
              <ChevronRight className="size-4 group-open:rotate-90" />
              触发延迟与每日限额
              <span className="ml-auto text-xs text-muted-foreground tabular-nums">
                {policySummary}
              </span>
            </summary>
            <form
              className="space-y-3 pb-4"
              onSubmit={(e) => {
                e.preventDefault();
                void handleSaveL3Policy();
              }}
            >
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                <label className="grid gap-1.5 text-xs">
                  停顿时长 (ms)
                  <Input
                    type="number"
                    min={200}
                    max={5000}
                    required
                    value={idleMsInput}
                    onChange={(e) => setIdleMsInput(e.target.value)}
                  />
                </label>
                <label className="grid gap-1.5 text-xs">
                  每日请求上限 (次)
                  <Input
                    type="number"
                    min={0}
                    max={4294967295}
                    required
                    value={maxReqInput}
                    onChange={(e) => setMaxReqInput(e.target.value)}
                  />
                </label>
                <label className="grid gap-1.5 text-xs">
                  每日预算 (USD)
                  <Input
                    type="number"
                    min={0}
                    step="any"
                    required
                    value={maxCostInput}
                    onChange={(e) => setMaxCostInput(e.target.value)}
                  />
                </label>
              </div>
              <div className="flex items-center justify-between">
                <span className="text-xs text-muted-foreground">每日限额为 0 时不限制</span>
                <Button type="submit" size="xs" disabled={!l3PolicyDirty || savingL3Policy}>
                  {savingL3Policy && <Loader2 className="size-3.5 animate-spin" />}
                  保存设置
                </Button>
              </div>
            </form>
          </details>
        </SettingsGroup>
      </SettingsSection>

      {activeProfile === "managed_local" && (
        <SettingsSection
          title="L2 内置托管模型"
          action={
            models?.sidecar_error && (
              <span className="text-xs text-destructive">{models.sidecar_error}</span>
            )
          }
        >
          <SettingsGroup>
            <SettingsRow
              title="运行环境 (llama-server)"
              description={
                models?.server_bin_found
                  ? models.server_bin_path
                  : assets?.active_task?.kind === "llama_runtime"
                    ? assets.active_task.message
                    : "未安装"
              }
            >
              {models?.server_bin_found ? (
                <span className="flex items-center gap-1.5 text-[12px] text-[#a1a1aa]">
                  <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
                  已就绪
                </span>
              ) : (
                <Button
                  size="xs"
                  disabled={
                    assets?.active_task?.kind === "llama_runtime" &&
                    (assets.active_task.stage === "downloading" ||
                      assets.active_task.stage === "extracting" ||
                      assets.active_task.stage === "resolving")
                  }
                  onClick={() => onInstallRuntime("auto")}
                >
                  {assets?.active_task?.kind === "llama_runtime" &&
                  (assets.active_task.stage === "downloading" ||
                    assets.active_task.stage === "extracting" ||
                    assets.active_task.stage === "resolving") ? (
                    <Loader2 className="h-3 w-3 animate-spin" />
                  ) : (
                    <Download className="h-3 w-3" />
                  )}
                  安装运行时
                </Button>
              )}
            </SettingsRow>
            <SettingsRow
              title="托管服务状态"
              description={`本机内存 ${sysRam} GB · 闲置 ${Math.round((models?.idle_sleep_secs ?? 900) / 60)} 分钟自动休眠`}
            >
              <div className="flex items-center gap-2 text-[12px] text-[#d4d4d8]">
                <span className={`h-1.5 w-1.5 rounded-full ${sidecar.dot}`} />
                <span>{sidecar.label}</span>
                {models?.sidecar_port && (
                  <span className="font-mono text-[11px] text-[#757580]">
                    :{models.sidecar_port}
                  </span>
                )}
              </div>
            </SettingsRow>
            <SettingsRow title="模型下载源">
              <Tabs value={mirror} onValueChange={(v) => onMirrorChange(v as DownloadMirror)}>
                <TabsList>
                  <TabsTrigger value="hf_mirror">hf-mirror</TabsTrigger>
                  <TabsTrigger value="hugging_face">HuggingFace</TabsTrigger>
                  <TabsTrigger value="auto">自动</TabsTrigger>
                </TabsList>
              </Tabs>
            </SettingsRow>
            {(models?.models ?? []).map((item) => {
              const isDownloading =
                activeDownload?.model_id === item.entry.id &&
                activeDownload.status === "downloading";
              const dlPct =
                isDownloading && activeDownload.total_bytes > 0
                  ? Math.min(
                      100,
                      Math.round(
                        (activeDownload.downloaded_bytes / activeDownload.total_bytes) * 100
                      )
                    )
                  : 0;
              const sizeStr =
                item.entry.size_mb >= 1000
                  ? `${(item.entry.size_mb / 1024).toFixed(2)} GB`
                  : `${item.entry.size_mb} MB`;

              return (
                <SettingsRow
                  key={item.entry.id}
                  title={
                    <span className="flex flex-wrap items-center gap-2">
                      <span>{item.entry.display_name}</span>
                      {item.entry.recommended && <Badge variant="info">推荐</Badge>}
                      {!item.active && item.installed && <Badge variant="secondary">已下载</Badge>}
                    </span>
                  }
                  description={`${sizeStr} · ≥${item.entry.min_ram_gb} GB RAM`}
                >
                  {isDownloading ? (
                    <div className="w-36 space-y-1">
                      <div className="flex items-center justify-between text-[11px] text-[#a1a1aa] tabular-nums">
                        <span className="flex items-center gap-1">
                          <Loader2 className="h-3 w-3 animate-spin" />
                          下载中
                        </span>
                        <span className="font-mono">{dlPct}%</span>
                      </div>
                      <div className="h-1 w-full overflow-hidden rounded-full bg-white/[0.1]">
                        <div
                          className="h-full bg-[#3b82f6] transition-all"
                          style={{ width: `${Math.max(dlPct, 3)}%` }}
                        />
                      </div>
                    </div>
                  ) : item.installed ? (
                    <Button
                      size="xs"
                      variant={item.active ? "secondary" : "default"}
                      disabled={item.active}
                      onClick={() => onSelectBackend("managed_local", item.entry.id)}
                    >
                      {item.active ? "使用中" : "启用"}
                    </Button>
                  ) : (
                    <Button
                      size="xs"
                      variant={item.entry.recommended ? "default" : "outline"}
                      onClick={() => onDownload(item.entry.id)}
                    >
                      <Download className="h-3 w-3" />
                      下载
                    </Button>
                  )}
                </SettingsRow>
              );
            })}
          </SettingsGroup>
        </SettingsSection>
      )}
    </div>
  );
}
