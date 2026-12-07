import { AlertTriangle, CheckCircle2, RefreshCw, XCircle } from "lucide-react";
import type { DoctorReport } from "../types";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "./ui/table";

interface Props {
  report: DoctorReport | null;
  loading: boolean;
  onRunDoctor: () => void;
}

export function DiagnosticsView({ report, loading, onRunDoctor }: Props) {
  const checks = report?.checks ?? [];
  const okCount = checks.filter((c) => c.status === "ok").length;

  return (
    <div className="flex flex-col">
      <div className="flex items-center justify-between px-5 py-3.5 border-b border-zinc-800/80">
        <div className="flex items-center gap-2.5">
          <Badge variant={report?.ok ? "success" : "warning"}>
            {report?.ok ? "HEALTHY" : "CHECK REQUIRED"}
          </Badge>
          <span className="text-xs text-zinc-300 tabular-nums">
            {okCount} / {checks.length} 项自检通过
          </span>
          {report && (
            <span className="font-mono text-[11px] text-zinc-500">
              daemon {report.daemon_version} · protocol v{report.protocol_version}
            </span>
          )}
        </div>
        <Button size="sm" variant="outline" onClick={onRunDoctor} disabled={loading}>
          <RefreshCw className={`w-3 h-3 ${loading ? "animate-spin" : ""}`} />
          重新检测
        </Button>
      </div>

      <Table>
        <TableHeader>
          <TableRow className="hover:bg-transparent">
            <TableHead className="pl-5 w-10">状态</TableHead>
            <TableHead className="w-56">检查项</TableHead>
            <TableHead className="pr-5">实时详情</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {checks.map((check) => (
            <TableRow key={check.id}>
              <TableCell className="pl-5">
                {check.status === "ok" ? (
                  <CheckCircle2 className="w-4 h-4 text-emerald-400" />
                ) : check.status === "warn" ? (
                  <AlertTriangle className="w-4 h-4 text-amber-400" />
                ) : (
                  <XCircle className="w-4 h-4 text-red-400" />
                )}
              </TableCell>
              <TableCell className="font-medium text-zinc-100">{check.title}</TableCell>
              <TableCell className="pr-5">
                <div className="font-mono text-[11px] text-zinc-300">{check.detail}</div>
                {check.hint && <div className="text-[11px] text-amber-400/90 mt-1">{check.hint}</div>}
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </div>
  );
}
