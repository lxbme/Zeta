import { useEffect, useState } from "react";
import * as Select from "@radix-ui/react-select";
import { Check, ChevronDown, CircleAlert, Mic } from "lucide-react";
import { api } from "../api";
import type { InputDevice, InputDevices } from "../types";
import { SettingsRow } from "./ui/settings-list";

function InputOption({ value, label, detail, disabled }: {
  value: string; label: string; detail?: string; disabled?: boolean;
}) {
  return (
    <Select.Item value={value} disabled={disabled} textValue={label}
      className="relative flex min-h-9 cursor-pointer flex-col justify-center rounded-md py-1.5 pr-2 pl-8 text-[13px] outline-none data-[disabled]:cursor-default data-[disabled]:text-muted-foreground data-[highlighted]:bg-accent">
      <Select.ItemIndicator className="absolute left-2"><Check className="size-4" /></Select.ItemIndicator>
      <Select.ItemText>{label}</Select.ItemText>
      {detail && <span className="text-xs text-muted-foreground">{detail}</span>}
    </Select.Item>
  );
}

export function VoiceInputDevice({ value, onChange }: {
  value?: InputDevice | null; onChange: (input: InputDevice | null) => void;
}) {
  const [inputs, setInputs] = useState<InputDevices | null>();
  const [failed, setFailed] = useState(false);
  const [open, setOpen] = useState(false);

  useEffect(() => {
    if (inputs === null) return;
    let cancelled = false;
    let pending = false;
    async function refresh() {
      if (pending || document.hidden) return;
      pending = true;
      try {
        const list = await api.listVoiceInputs();
        if (!cancelled) {
          setInputs(list);
          setFailed(false);
        }
      } catch {
        if (!cancelled) {
          setInputs(undefined);
          setFailed(true);
        }
      } finally {
        pending = false;
      }
    }
    void refresh();
    const timer = window.setInterval(refresh, 3000);
    document.addEventListener("visibilitychange", refresh);
    window.addEventListener("focus", refresh);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", refresh);
      window.removeEventListener("focus", refresh);
    };
  }, [open, inputs === null]);

  if (inputs === null) return null;
  const devices = inputs?.devices ?? [];
  const current = devices.find(d => d.id === value?.id);
  const system = devices.find(d => d.id === inputs?.default_id);
  const missing = !!inputs && !!value && !current;
  const warning = failed ? "无法获取输入设备，请重试" : missing ? "未连接"
    : inputs && !devices.length ? "未找到可用的麦克风" : "";
  const label = current?.label ?? value?.label ?? "跟随系统默认";
  const description = [label, !value && system?.label, warning].filter(Boolean).join("，");

  return (
    <SettingsRow title="输入设备">
      <Select.Root open={open} onOpenChange={setOpen} value={value ? "device:" + value.id : "default"}
        onValueChange={key => {
          if (key === "default") return onChange(null);
          const selected = devices.find(d => "device:" + d.id === key);
          if (selected) onChange(selected);
        }}>
        <Select.Trigger aria-label={"输入设备，" + description} title={description}
          className="flex h-[34px] max-w-[min(360px,55vw)] items-center gap-2 rounded-md border border-border bg-card px-2.5 text-[13px] shadow-xs hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring">
          <Mic aria-hidden className="size-4 shrink-0 text-muted-foreground" />
          <span className={value ? "truncate" : "shrink-0"}>{label}</span>
          {!value && system && <span className="truncate text-xs text-muted-foreground">{system.label}</span>}
          {warning && <span role="status" className="flex shrink-0 items-center gap-1 text-xs text-destructive">
            <CircleAlert aria-hidden className="size-3.5" />{warning}
          </span>}
          <Select.Icon><ChevronDown className="size-3.5 text-muted-foreground" /></Select.Icon>
        </Select.Trigger>
        <Select.Portal>
          <Select.Content position="popper" align="end" sideOffset={5} collisionPadding={12}
            className="z-50 max-h-[min(320px,var(--radix-select-content-available-height))] w-[max(300px,var(--radix-select-trigger-width))] overflow-hidden rounded-lg border border-border bg-popover text-popover-foreground shadow-lg">
            <Select.Viewport className="break-all p-1">
              <InputOption value="default" label="跟随系统默认" detail={system?.label} />
              {(devices.length > 0 || missing) && <Select.Separator className="mx-1 my-1 h-px bg-border" />}
              {missing && <InputOption value={"device:" + value.id} label={value.label} detail="未连接" disabled />}
              {devices.map(d => <InputOption key={d.id} value={"device:" + d.id} label={d.label}
                detail={devices.some(other => other.id !== d.id && other.label === d.label) ? d.id : undefined} />)}
              {warning && !missing && <p className="px-2 py-2 text-xs text-muted-foreground">{warning}</p>}
            </Select.Viewport>
          </Select.Content>
        </Select.Portal>
      </Select.Root>
    </SettingsRow>
  );
}
