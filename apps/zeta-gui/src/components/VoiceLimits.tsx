import { useEffect, useId, useRef, useState } from "react";
import { ChevronDown, Minus, Plus } from "lucide-react";
import type { VoiceConfig } from "../types";

const limits = [
  { field: "max_duration_secs", label: "单次录音上限", max: 300 },
  { field: "timeout_secs", label: "识别超时", max: 180 },
] as const;
const min = 5;

interface SecondsProps {
  label: string;
  value: number;
  max: number;
  onChange: (change: (previous: number) => number) => void;
}

function Seconds({ label, value, max, onChange }: SecondsProps) {
  const id = useId();
  const [draft, setDraft] = useState<string | null>(null);
  const text = draft ?? String(value);
  const number = Number(text);
  const valid = Number.isInteger(number) && number >= min && number <= max;
  const current = valid ? number : value;

  function stepButton(delta: -1 | 1) {
    const Icon = delta < 0 ? Minus : Plus;
    const next = current + delta;
    function step() {
      setDraft(null);
      onChange(previous => {
        const base = draft !== null && valid ? number : previous;
        return Math.max(min, Math.min(max, base + delta));
      });
    }
    return (
      <button type="button" aria-label={label + (delta < 0 ? "减少一秒" : "增加一秒")}
        disabled={next < min || next > max} onMouseDown={e => e.preventDefault()}
        onClick={step}
        className="grid size-[26px] place-items-center rounded-sm hover:bg-foreground/10 focus-visible:outline-2 focus-visible:outline-ring disabled:opacity-30">
        <Icon aria-hidden className="size-3.5" />
      </button>
    );
  }

  return (
    <div className="flex flex-wrap content-start items-center justify-between gap-x-3 gap-y-1 py-3 text-[13px] font-medium @min-[510px]:px-5 @min-[510px]:py-0 @min-[510px]:first:pl-0 @min-[510px]:last:pr-0">
      <label htmlFor={id} className="text-foreground/80">{label}</label>
      <div className="flex items-center rounded-lg border border-border bg-secondary p-0.5 -outline-offset-2 has-[input:focus-visible]:outline-2 has-[input:focus-visible]:outline-ring has-[:invalid]:outline-destructive">
        {stepButton(-1)}
        <label className="inline-flex w-[60px] cursor-text items-center justify-center gap-1 tabular-nums">
          <input id={id} type="number" min={min} max={max} required inputMode="numeric" value={text}
            aria-label={label + "（秒）"} aria-invalid={!valid} aria-describedby={valid ? undefined : id + "-range"}
            className="h-[26px] min-w-0 bg-transparent text-right outline-none [appearance:textfield] [&::-webkit-inner-spin-button]:appearance-none [&::-webkit-outer-spin-button]:appearance-none"
            style={{ width: `calc(${Math.max(1, Math.min(4, text.length))}ch + 2px)` }}
            onChange={e => setDraft(e.currentTarget.value)}
            onKeyDown={e => {
              if (e.key === "Escape") e.currentTarget.value = String(value);
              if (e.key === "Enter" || e.key === "Escape") e.currentTarget.blur();
            }}
            onBlur={e => {
              const next = e.currentTarget.valueAsNumber;
              setDraft(null);
              if (e.currentTarget.validity.valid && next !== value) onChange(() => next);
            }} />
          <span className="text-xs font-normal text-muted-foreground">秒</span>
        </label>
        {stepButton(1)}
      </div>
      {!valid && <span id={id + "-range"} className="basis-full text-right text-xs text-destructive">请输入 {min}–{max} 秒的整数</span>}
    </div>
  );
}

export function VoiceLimits({ config, onChange }: {
  config: VoiceConfig;
  onChange: (change: (current: VoiceConfig) => Partial<VoiceConfig>) => void;
}) {
  const [open, setOpen] = useState(false);
  const panelId = useId();
  const panel = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = panel.current;
    if (!open || !el) return;
    // Keep the controls visible as the last row expands in short windows.
    const observer = new ResizeObserver(() => el.scrollIntoView({ block: "nearest" }));
    observer.observe(el);
    return () => observer.disconnect();
  }, [open]);

  return (
    <div className="@container overflow-hidden rounded-b-xl">
      <button type="button" aria-expanded={open} aria-controls={panelId} onClick={() => setOpen(!open)}
        className="group flex min-h-12 w-full items-center gap-3 px-4 text-sm font-medium aria-[expanded=false]:hover:bg-foreground/5 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring">
        高级设置
        <span className="ml-auto flex items-center gap-2 text-xs font-normal text-muted-foreground tabular-nums group-aria-expanded:invisible">
          录音上限 {config.max_duration_secs} 秒
          <span aria-hidden>·</span>
          识别超时 {config.timeout_secs} 秒
        </span>
        <ChevronDown aria-hidden className="mx-1 size-4 text-muted-foreground motion-safe:transition group-hover:text-foreground group-aria-expanded:rotate-180" />
      </button>
      <div ref={panel} id={panelId} inert={!open} className="grid grid-rows-[1fr] scroll-mb-3 motion-safe:transition-[grid-template-rows] motion-safe:duration-200 inert:grid-rows-[0fr]">
        <div className="min-h-0 overflow-hidden">
          <div className="grid divide-y divide-border/60 px-4 pb-1 @min-[510px]:grid-cols-2 @min-[510px]:divide-x @min-[510px]:divide-y-0 @min-[510px]:pt-2 @min-[510px]:pb-4">
            {limits.map(({ field, label, max }) => (
              <Seconds key={field} label={label} max={max} value={config[field]}
                onChange={change => onChange(current => ({ [field]: change(current[field]) }))} />
            ))}
          </div>
        </div>
      </div>
    </div>
  );
}
