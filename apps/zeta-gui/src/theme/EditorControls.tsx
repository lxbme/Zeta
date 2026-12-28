import { useState, type ButtonHTMLAttributes } from "react";
import type { LucideIcon } from "lucide-react";
import { clamp } from "./placement";

export function IconButton({
  label, icon: Icon, size = 15, className = "", ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & { label: string; icon: LucideIcon; size?: number }) {
  return (
    <button type="button" className={`te-icon ${className}`} title={label} aria-label={label} {...props}>
      <Icon size={size} />
    </button>
  );
}

interface NumberProps {
  label: string;
  value: number;
  onChange: (value: number) => void;
  min: number;
  max: number;
  step?: number;
  unit?: string;
  axis?: "X" | "Y";
  disabled?: boolean;
}

export function NumberField({
  label, value, onChange, min, max, step = 1, unit = "px", axis, disabled,
}: NumberProps) {
  // Keep partial entries such as “-” or “1.” editable. Never normalize imported
  // out-of-range values just because this field was rendered or focused.
  const [draft, setDraft] = useState<string>();
  const legacy = value < min || value > max;
  return (
    <label className="te-number" title={legacy ? "旧值，调整后将使用当前范围" : undefined}>
      {axis && <span>{axis}</span>}
      <input
        aria-label={label} type="number" value={draft ?? value} min={min} max={max}
        step={step} disabled={disabled} onBlur={() => setDraft(undefined)}
        onKeyDown={event => { if (event.key === "Enter") event.currentTarget.blur(); }}
        onChange={event => {
          const input = event.currentTarget;
          setDraft(input.value);
          if (Number.isFinite(input.valueAsNumber)) {
            onChange(clamp(Math.round(input.valueAsNumber / step) * step, min, max));
          }
        }}
      />
      <span>{legacy ? "旧值" : unit}</span>
    </label>
  );
}

export function SliderField(props: NumberProps) {
  const { min, max, step = 1, disabled, label, value, onChange } = props;
  const fill = 100 * clamp((value - min) / (max - min), 0, 1);
  return (
    <>
      <span>{label}</span>
      <input
        type="range" aria-label={label + "滑块"} min={min} max={max} step={step}
        value={value} disabled={disabled} onChange={event => onChange(event.currentTarget.valueAsNumber)}
        style={{ background: `linear-gradient(to right, currentColor ${fill}%, var(--te-line) ${fill}%)` }}
      />
      <NumberField {...props} />
    </>
  );
}

const validHex = /^#[\da-f]{6}([\da-f]{2})?$/i;

export function ColorField({ label, value, onChange }: {
  label: string; value: string; onChange: (value: string) => void;
}) {
  const [draft, setDraft] = useState<string>();
  return (
    <>
      <span>{label}</span>
      <div className="te-color">
        <label className="te-swatch" style={{ backgroundColor: value }}>
          <input
            type="color" aria-label={label} value={value.slice(0, 7)}
            onChange={event => onChange(event.currentTarget.value + value.slice(7))}
          />
        </label>
        <input
          type="text" aria-label={label + " RGBA"} value={draft ?? value} maxLength={9}
          spellCheck={false} title="填写 #RRGGBB 或 #RRGGBBAA"
          aria-invalid={draft !== undefined && !validHex.test(draft)}
          onBlur={() => setDraft(undefined)}
          onKeyDown={event => { if (event.key === "Enter") event.currentTarget.blur(); }}
          onChange={event => {
            const hex = event.currentTarget.value.trim();
            setDraft(hex);
            if (validHex.test(hex)) onChange(hex);
          }}
        />
      </div>
    </>
  );
}
