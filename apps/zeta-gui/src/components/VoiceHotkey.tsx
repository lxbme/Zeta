import { useRef, useState } from "react";
import { hotkeyLabel, recordedHotkey, singleModifier } from "../lib/voiceHotkey";
import { ChevronDown } from "lucide-react";
import { SettingsRow } from "./ui/settings-list";

const presets = ["Ctrl+Alt+Space", "Ctrl+Space", "Ctrl+Alt+V", "LeftCtrl", "RightCtrl",
  "LeftAlt", "RightAlt", "LeftShift", "RightShift", "F8", "F9", "F10"];

export function VoiceHotkey({ value, onChange }: { value: string; onChange: (key: string) => void }) {
  const [listening, setListening] = useState(false);
  const [error, setError] = useState("");
  const pending = useRef<string | null>(null);

  const finish = (key?: string) => {
    pending.current = null;
    setListening(false);
    setError("");
    if (key) onChange(key);
  };

  const hint = /^(Left|Right)(Ctrl|Alt|Shift)$/.test(value)
    ? "单独按住修饰键 220 毫秒开始录音。单击切换模式在松开时触发。"
    : "可录入功能键或组合键。按住说话时，松开任一组合键即结束。";

  return (
    <SettingsRow title={
      <span className="flex items-center gap-2">
        快捷键
        {listening && (
          <span role="status" className="text-xs font-normal text-muted-foreground">
            {error || "按下新快捷键，按 Esc 取消。"}
          </span>
        )}
      </span>
    }>
      <div className="flex items-center gap-1">
        <button
          type="button"
          className="rounded-md border border-border bg-muted/60 px-1.5 py-0.5 text-xs font-medium hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
          aria-label={`录入快捷键，当前为${hotkeyLabel(value)}`}
          title={`点击录入快捷键。${hint}`}
          aria-pressed={listening}
          onClick={(e) => {
            e.currentTarget.focus();
            if (listening) finish();
            else setListening(true);
          }}
          onBlur={() => finish()}
          onKeyDown={(e) => {
            if (!listening) return;
            if (e.code === "Tab") return finish();
            e.preventDefault();
            e.stopPropagation();
            if (e.repeat) return;
            if (e.code === "Escape") return finish();
            setError("");
            if (singleModifier(e.code)) {
              pending.current = pending.current === null ? e.code : "";
              return;
            }
            pending.current = "";
            const key = recordedHotkey(e);
            if (key) finish(key);
            else setError("此按键无法单独录入。试试 Ctrl + 空格，或按 Esc 取消。");
          }}
          onKeyUp={(e) => {
            if (!listening) return;
            e.preventDefault();
            const key = singleModifier(e.code);
            if (key && pending.current === e.code && key !== "Super") finish(key);
            else if (!e.ctrlKey && !e.altKey && !e.shiftKey && !e.metaKey) pending.current = null;
          }}
        >
          {listening ? "等待按键…" : hotkeyLabel(value)}
        </button>
        <label className="relative grid size-6 place-items-center rounded-md text-muted-foreground hover:bg-muted focus-within:outline-2 focus-within:outline-ring">
          <ChevronDown className="size-3.5" aria-hidden />
          <select
            aria-label="选择预设录音快捷键"
            title="选择预设快捷键"
            className="absolute inset-0 h-full w-full cursor-pointer opacity-0"
            value={value}
            onChange={(e) => finish(e.target.value)}
          >
            {Array.from(new Set([...presets, value])).map((key) => (
              <option key={key} value={key}>{hotkeyLabel(key)}</option>
            ))}
          </select>
        </label>
      </div>
    </SettingsRow>
  );
}
