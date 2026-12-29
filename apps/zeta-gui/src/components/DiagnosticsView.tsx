import { AlertTriangle, CheckCircle2, RefreshCw, XCircle } from "lucide-react";
import type { ConfigSummary, DoctorReport } from "../types";
import { Button } from "./ui/button";
import { SettingsGroup, SettingsRow, SettingsSection } from "./ui/settings-list";

interface Props {
  report: DoctorReport | null;
  config: ConfigSummary | null;
  loading: boolean;
  onRunDoctor: () => void;
}

export function DiagnosticsView({ report, config, loading, onRunDoctor }: Props) {
  const checks = report?.checks ?? [];
  const okCount = checks.filter((c) => c.status === "ok").length;

  return (
    <div className="mx-auto max-w-[720px] space-y-6 px-7 py-6">
      <SettingsSection title="诊断概览">
        <SettingsGroup>
          <SettingsRow
            title={
              <span className="flex items-center gap-2">
                <span
                  className={`h-2 w-2 rounded-full ${
                    loading ? "bg-muted-foreground" : report?.ok ? "bg-emerald-400" : "bg-amber-400"
                  }`}
                />
                <span>{loading ? "检测中…" : report?.ok ? "所有核心组件正常" : "存在待检查项"}</span>
                {report && (
                  <span className="font-mono text-[12px] font-normal text-[#8f8f99] tabular-nums">
                    {okCount}/{checks.length}
                  </span>
                )}
              </span>
            }
            description={
              <span className="font-mono text-[11.5px]">
                {report ? `daemon v${report.daemon_version} · protocol v${report.protocol_version}` : "暂无体检结果"}
                {config?.config_path ? ` · ${config.config_path}` : ""}
              </span>
            }
          >
            <Button size="xs" variant="outline" onClick={onRunDoctor} disabled={loading}>
              <RefreshCw className={`h-3 w-3 ${loading ? "animate-spin" : ""}`} />
              重新检测
            </Button>
          </SettingsRow>
        </SettingsGroup>
      </SettingsSection>

      <SettingsSection title="详细检查项">
        <SettingsGroup>
          {checks.length === 0 ? (
            <div className="px-4 py-10 text-center text-[12px] text-[#8b8b96]">
              {loading ? "正在检查系统环境与模型连接…" : "暂无自检数据，请点击「重新检测」。"}
            </div>
          ) : (
            checks.map((check) => (
              <div key={check.id} className="flex items-start gap-3 px-4 py-3">
                <div className="mt-0.5 shrink-0">
                  {check.status === "ok" ? (
                    <CheckCircle2 className="h-4 w-4 text-emerald-400" />
                  ) : check.status === "warn" ? (
                    <AlertTriangle className="h-4 w-4 text-amber-400" />
                  ) : (
                    <XCircle className="h-4 w-4 text-red-400" />
                  )}
                </div>
                <div className="min-w-0 flex-1">
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[13px] font-medium text-[#ececee]">{check.title}</span>
                    <span
                      className={`text-[11px] font-medium ${
                        check.status === "ok"
                          ? "text-emerald-400"
                          : check.status === "warn"
                            ? "text-amber-400"
                            : "text-red-400"
                      }`}
                    >
                      {check.status === "ok" ? "通过" : check.status === "warn" ? "警告" : "失败"}
                    </span>
                  </div>
                  <div className="mt-0.5 font-mono text-[11.5px] text-[#9a9aa4] break-all">
                    {check.detail}
                  </div>
                  {check.hint && (
                    <div className="mt-1.5 text-[12px] text-amber-300/90">建议：{check.hint}</div>
                  )}
                </div>
              </div>
            ))
          )}
        </SettingsGroup>
      </SettingsSection>
    </div>
  );
}
