export function formatMb(bytes: number): string {
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function DownloadProgress({ label, message, task }: {
  label: string;
  message: string;
  task: { downloaded_bytes: number; total_bytes: number };
}) {
  const { downloaded_bytes: bytes, total_bytes: total } = task;
  const percent = total > 0 ? Math.min(100, Math.floor(bytes / total * 100)) : undefined;
  return (
    <div className="min-w-0 flex-1 space-y-1.5 text-[11.5px]">
      <div className="flex items-center justify-between gap-2">
        <span role="status">{message}</span>
        <span className="shrink-0 tabular-nums text-muted-foreground">
          {(bytes > 0 || total > 0) && formatMb(bytes)}
          {total > 0 && ` / ${formatMb(total)}`}
          {percent !== undefined && ` · ${percent}%`}
        </span>
      </div>
      {percent === undefined ? (
        <progress aria-label={label} className="block h-1.5 w-full accent-primary" />
      ) : (
        <div
          role="progressbar"
          aria-label={label}
          aria-valuenow={percent}
          className="h-1.5 overflow-hidden rounded-full bg-border"
        >
          <div className="h-full bg-primary motion-safe:transition-[width]"
            style={{ width: `${bytes / total * 100}%` }} />
        </div>
      )}
    </div>
  );
}
