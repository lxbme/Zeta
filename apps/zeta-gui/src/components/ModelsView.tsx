import { Check, Cpu, Download, Loader2, Server } from "lucide-react";
import type { DownloadMirror, LocalBackendMode, ModelsOverviewDto } from "../types";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "./ui/table";
import { Tabs, TabsList, TabsTrigger } from "./ui/tabs";

interface Props {
  models: ModelsOverviewDto | null;
  mirror: DownloadMirror;
  onMirrorChange: (mirror: DownloadMirror) => void;
  onSelectBackend: (mode: LocalBackendMode, modelId?: string, ollamaProfile?: string) => void;
  onDownload: (modelId: string) => void;
}

function sidecarBadge(state?: string) {
  switch (state) {
    case "running":
      return <Badge variant="success">运行中</Badge>;
    case "starting":
      return <Badge variant="info">启动中</Badge>;
    case "sleeping":
      return <Badge variant="secondary">空闲休眠</Badge>;
    case "missing_binary":
      return <Badge variant="warning">未检测到 llama-server</Badge>;
    case "missing_model":
      return <Badge variant="warning">未下载模型</Badge>;
    case "error":
      return <Badge variant="destructive">异常</Badge>;
    default:
      return <Badge variant="outline">已停止</Badge>;
  }
}

export function ModelsView({ models, mirror, onMirrorChange, onSelectBackend, onDownload }: Props) {
  const activeProfile = models?.active_profile ?? "";
  const activeBackend: LocalBackendMode =
    activeProfile === "managed_local"
      ? "managed_local"
      : activeProfile === "disabled"
        ? "disabled"
        : "external_ollama";

  const ollamaProfiles = (models?.available_profiles ?? []).filter(
    (p) => p !== "managed_local" && p !== "disabled"
  );

  const activeDownload = models?.active_download;

  return (
    <div className="flex flex-col">
      {/* Top Inline Runtime Status Strip */}
      <div className="grid grid-cols-2 lg:grid-cols-4 divide-y lg:divide-y-0 divide-x divide-zinc-800/80 border-b border-zinc-800/80">
        <div className="px-5 py-3.5">
          <div className="text-[11px] text-zinc-500">当前 L2 推理 Profile</div>
          <div className="mt-1 font-mono text-sm font-medium text-zinc-100 truncate">
            {activeProfile || "—"}
          </div>
        </div>
        <div className="px-5 py-3.5">
          <div className="text-[11px] text-zinc-500">自托管 Sidecar 状态</div>
          <div className="mt-1 flex items-center gap-2">
            {sidecarBadge(models?.sidecar_state)}
            {models?.sidecar_port && (
              <span className="font-mono text-[11px] text-zinc-500">:{models.sidecar_port}</span>
            )}
          </div>
        </div>
        <div className="px-5 py-3.5">
          <div className="text-[11px] text-zinc-500">本机系统内存</div>
          <div className="mt-1 font-mono text-sm font-medium text-zinc-100 tabular-nums">
            {models?.system_ram_gb ?? 0} GB
          </div>
        </div>
        <div className="px-5 py-3.5">
          <div className="text-[11px] text-zinc-500">空闲自动休眠</div>
          <div className="mt-1 font-mono text-sm font-medium text-zinc-100 tabular-nums">
            {Math.round((models?.idle_sleep_secs ?? 900) / 60)} 分钟
          </div>
        </div>
      </div>

      {/* Linear-style Settings Rows */}
      <div className="divide-y divide-zinc-800/80 border-b border-zinc-800/80">
        <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-3 px-5 py-3.5">
          <div>
            <div className="text-xs font-medium text-zinc-200">本地小模型推理后端</div>
            <div className="text-[11px] text-zinc-500 mt-0.5">
              支持 Zeta 托管 llama-server（开机即用、空闲自动卸载显存）、外部 Ollama 或纯离线 L1
            </div>
          </div>
          <Tabs
            value={activeBackend}
            onValueChange={(v) => {
              const mode = v as LocalBackendMode;
              if (mode === "external_ollama") {
                onSelectBackend(mode, undefined, ollamaProfiles[0] || "local_qwen3_1_7b");
              } else if (mode === "managed_local") {
                const installed = models?.models.find((m) => m.installed);
                onSelectBackend(mode, installed?.entry.id ?? "qwen3-1.7b-q4");
              } else {
                onSelectBackend("disabled");
              }
            }}
          >
            <TabsList>
              <TabsTrigger value="managed_local">自托管 Sidecar</TabsTrigger>
              <TabsTrigger value="external_ollama">外部 Ollama</TabsTrigger>
              <TabsTrigger value="disabled">纯离线</TabsTrigger>
            </TabsList>
          </Tabs>
        </div>

        <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-3 px-5 py-3.5">
          <div>
            <div className="text-xs font-medium text-zinc-200">GGUF 模型下载源</div>
            <div className="text-[11px] text-zinc-500 mt-0.5">
              支持 HTTP Range 断点续传；中国大陆环境推荐使用 hf-mirror 镜像
            </div>
          </div>
          <Tabs value={mirror} onValueChange={(v) => onMirrorChange(v as DownloadMirror)}>
            <TabsList>
              <TabsTrigger value="hf_mirror">hf-mirror 镜像</TabsTrigger>
              <TabsTrigger value="hugging_face">HuggingFace</TabsTrigger>
              <TabsTrigger value="auto">自动</TabsTrigger>
            </TabsList>
          </Tabs>
        </div>

        {ollamaProfiles.length > 0 && (
          <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-3 px-5 py-3.5">
            <div className="flex items-center gap-2">
              <Server className="w-3.5 h-3.5 text-zinc-500" />
              <div>
                <div className="text-xs font-medium text-zinc-200">外部 Ollama / 云端端点 Profile</div>
                <div className="text-[11px] text-zinc-500 mt-0.5">
                  直接复用 config.toml 中已配置的推理节点
                </div>
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-1.5">
              {ollamaProfiles.map((profile) => {
                const isActive = activeProfile === profile;
                return (
                  <Button
                    key={profile}
                    size="sm"
                    variant={isActive ? "default" : "outline"}
                    onClick={() => onSelectBackend("external_ollama", undefined, profile)}
                    className="font-mono"
                  >
                    {isActive && <Check className="w-3 h-3" />}
                    {profile}
                  </Button>
                );
              })}
            </div>
          </div>
        )}
      </div>

      {/* GGUF Model Catalog Table */}
      <div className="px-5 py-4 border-b border-zinc-800/80 flex items-center justify-between">
        <div>
          <h3 className="text-xs font-medium text-zinc-200">自托管 GGUF 模型目录</h3>
          <p className="text-[11px] text-zinc-500 mt-0.5">
            {models?.server_bin_found
              ? `已检测到 llama-server：${models.server_bin_path}`
              : "未在 PATH 中检测到 llama-server，安装 llama.cpp 后即可启用自托管 Sidecar"}
          </p>
        </div>
        {models?.sidecar_error && <Badge variant="destructive">{models.sidecar_error}</Badge>}
      </div>

      <Table>
        <TableHeader>
          <TableRow className="hover:bg-transparent">
            <TableHead className="pl-5">模型</TableHead>
            <TableHead>说明与硬件建议</TableHead>
            <TableHead className="w-24 text-right">体积</TableHead>
            <TableHead className="w-36">状态</TableHead>
            <TableHead className="w-32 pr-5 text-right">操作</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {(models?.models ?? []).map((item) => {
            const isDownloading =
              activeDownload?.model_id === item.entry.id && activeDownload.status === "downloading";
            const dlPct =
              isDownloading && activeDownload.total_bytes > 0
                ? Math.min(
                    100,
                    Math.round((activeDownload.downloaded_bytes / activeDownload.total_bytes) * 100)
                  )
                : 0;

            return (
              <TableRow key={item.entry.id}>
                <TableCell className="pl-5">
                  <div className="flex items-center gap-2">
                    <Cpu className="w-3.5 h-3.5 text-zinc-500 shrink-0" />
                    <div>
                      <div className="font-medium text-zinc-100 flex items-center gap-1.5">
                        {item.entry.display_name}
                        {item.entry.recommended && <Badge variant="info">推荐</Badge>}
                      </div>
                      <div className="font-mono text-[10px] text-zinc-500 mt-0.5">
                        {item.entry.id} · ≥{item.entry.min_ram_gb}GB RAM
                      </div>
                    </div>
                  </div>
                </TableCell>
                <TableCell className="text-zinc-400 max-w-xs">{item.entry.description}</TableCell>
                <TableCell className="text-right font-mono text-zinc-300 tabular-nums">
                  {item.entry.size_mb >= 1000
                    ? `${(item.entry.size_mb / 1024).toFixed(2)} GB`
                    : `${item.entry.size_mb} MB`}
                </TableCell>
                <TableCell>
                  {isDownloading ? (
                    <div className="space-y-1">
                      <div className="flex items-center justify-between text-[10px] text-zinc-400 tabular-nums">
                        <span className="flex items-center gap-1">
                          <Loader2 className="w-3 h-3 animate-spin" />
                          下载中
                        </span>
                        <span>{dlPct}%</span>
                      </div>
                      <div className="h-1 w-full rounded-full bg-zinc-800 overflow-hidden">
                        <div
                          className="h-full bg-zinc-100 transition-all"
                          style={{ width: `${dlPct}%` }}
                        />
                      </div>
                    </div>
                  ) : item.active ? (
                    <Badge variant="success">当前生效</Badge>
                  ) : item.installed ? (
                    <Badge variant="secondary">已就绪</Badge>
                  ) : (
                    <Badge variant="outline">未下载</Badge>
                  )}
                </TableCell>
                <TableCell className="pr-5 text-right">
                  {item.installed ? (
                    <Button
                      size="sm"
                      variant={item.active ? "secondary" : "default"}
                      disabled={item.active}
                      onClick={() => onSelectBackend("managed_local", item.entry.id)}
                    >
                      {item.active ? "使用中" : "启用"}
                    </Button>
                  ) : (
                    <Button
                      size="sm"
                      variant="outline"
                      disabled={isDownloading}
                      onClick={() => onDownload(item.entry.id)}
                    >
                      <Download className="w-3 h-3" />
                      下载
                    </Button>
                  )}
                </TableCell>
              </TableRow>
            );
          })}
        </TableBody>
      </Table>
    </div>
  );
}
