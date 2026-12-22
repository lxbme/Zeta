import { useRef, useState, type ButtonHTMLAttributes } from "react";
import { AudioLines, Check, ChevronRight, Info, ShieldCheck } from "lucide-react";
import type { RuntimeConfigPatch, VoiceConfig, VoiceCredentials, VoiceProvider } from "../types";
import { VoiceHotkey } from "./VoiceHotkey";
import { VoiceInputDevice } from "./VoiceInputDevice";
import { VoiceLimits } from "./VoiceLimits";
import { VoiceProviderIcon } from "./VoiceProviderIcon";
import { VoiceProviderDialog, customDestination, openRouterDestination, providerNames, type Editor } from "./VoiceProviderDialog";
import { Button } from "./ui/button";
import { SettingsGroup, SettingsRow, SettingsSection } from "./ui/settings-list";
import { Switch } from "./ui/switch";
import { Tabs, TabsList, TabsTrigger } from "./ui/tabs";

interface Props {
  config: VoiceConfig;
  credentials: VoiceCredentials;
  onSave: (patch: RuntimeConfigPatch) => Promise<void>;
}

const providers = ["bailian", "doubao", "openrouter", "custom"] as const;

function modelName(id: VoiceProvider, config: VoiceConfig) {
  switch (id) {
    case "bailian": return config.bailian.model.endsWith("message") ? "Qwen ASR 3.1 Flash Message" : "Qwen ASR 3.1 Flash";
    case "doubao": return "Seed-ASR 2.0";
    case "openrouter": return config.openrouter_model === "qwen/qwen-audio-3.1-asr-flash" ? "Qwen ASR 3.1 Flash" : config.openrouter_model;
    case "custom": return config.custom_model === "Qwen/Qwen3-ASR-1.7B" ? "Qwen3 ASR 1.7B" : config.custom_model;
  }
}

function useHint() {
  const [trigger, show] = useState<"hover" | "focus" | "click" | null>(null);
  const handlers: ButtonHTMLAttributes<HTMLButtonElement> = {
    onPointerEnter: e => { if (e.pointerType === "mouse" && !trigger) show("hover"); },
    onPointerLeave: () => { if (trigger === "hover") show(null); },
    onFocus: e => { if (e.currentTarget.matches(":focus-visible")) show("focus"); },
    onBlur: () => show(null),
    onClick: e => { e.currentTarget.focus(); show(trigger === "click" ? null : "click"); },
    onKeyDown: e => { if (e.key === "Escape") show(null); },
    "aria-expanded": trigger !== null,
  };
  return { visible: trigger !== null, handlers };
}

function RealtimeIndicator({ provider }: { provider: VoiceProvider }) {
  const { visible, handlers } = useHint();
  return (
    <button type="button" {...handlers} aria-label={`${providerNames[provider]}，实时识别`}
      className="-my-[3px] inline-flex h-[26px] items-center gap-1 rounded-md px-[5px] pt-px text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:-outline-offset-1 focus-visible:outline-ring">
      <AudioLines className="size-4" strokeWidth={2.2} aria-hidden />
      {visible && <span className="whitespace-nowrap text-xs">实时识别</span>}
    </button>
  );
}

function CommitHelp() {
  const { visible, handlers } = useHint();
  return (
    <span className="relative inline-flex">
      <button type="button" {...handlers} aria-label="上屏方式说明" aria-describedby={visible ? "voice-commit-hint" : undefined}
        className="grid size-7 place-items-center rounded-md text-muted-foreground hover:bg-muted focus-visible:outline-ring">
        <Info className="size-3.5" />
      </button>
      {visible && <span id="voice-commit-hint" role="tooltip" className="absolute bottom-full -left-10 z-10 w-52 rounded-lg border border-border bg-popover px-3 py-2 text-xs font-normal leading-relaxed text-foreground shadow-md">
        只插入最终结果。关闭后，按 Alt + Enter 确认。
      </span>}
    </span>
  );
}

export function VoiceView({ config: saved, credentials, onSave }: Props) {
  const [editor, edit] = useState<Editor | null>(null);
  const [pending, setPending] = useState<VoiceConfig | null>(null);
  const latest = useRef<VoiceConfig | null>(null);
  const [error, setError] = useState("");
  const config = pending ?? saved;
  if (!config.bailian || !credentials) return <p className="p-6 text-sm">请更新并重启 Zeta 守护进程。</p>;
  const active = saved.active_profile;
  const target = customDestination(config.custom_base_url);
  const destination = active === "custom"
    ? (target?.local ? "音频发往本机服务" : target && "音频发往 " + target.host)
    : active === "openrouter" ? openRouterDestination : "音频发往" + providerNames[active];
  const ready = (id: VoiceProvider) => id === "custom" ? !!target : (credentials[id] && credentials[id] !== "missing" &&
    (id !== "bailian" || !!config.bailian.workspace));

  // IPC replaces the entire profile. A click can arrive before the last response has rendered.
  async function update(patch: Partial<VoiceConfig> | ((current: VoiceConfig) => Partial<VoiceConfig>)) {
    const saving = latest.current !== null;
    const current = latest.current ?? config;
    latest.current = { ...current, ...(typeof patch === "function" ? patch(current) : patch) };
    setPending(latest.current);
    if (saving) return;
    setError("");
    try {
      let voice: VoiceConfig;
      do {
        voice = latest.current;
        await onSave({ voice });
      } while (latest.current !== voice);
    } catch (e) {
      setError(String(e));
    } finally {
      latest.current = null;
      setPending(null);
    }
  }

  return (
    <div className="mx-auto max-w-[720px] px-7 py-6">
      <div className="space-y-6">
        <SettingsSection title="识别服务" action={
          <span className="inline-flex items-center gap-1.5 break-all text-xs text-muted-foreground" role="status">
            <ShieldCheck className="size-3.5 shrink-0" />{!saved.enabled ? "语音输入已关闭" : ready(active) ? destination : "当前服务未配置"}
          </span>
        }>
          <SettingsGroup>
            {providers.map(id => (
              <div key={id} className="flex flex-wrap items-center gap-3 px-4 py-3">
                <VoiceProviderIcon provider={id} />
                <div className="min-w-0 flex-1 basis-36 space-y-0.5">
                  <div className="flex flex-wrap items-center gap-x-2">
                    <div className="inline-flex items-center gap-0.5">
                      <strong className="text-sm font-semibold">{providerNames[id]}</strong>
                      {(id === "bailian" || id === "doubao") && <RealtimeIndicator provider={id} />}
                    </div>
                    {id === "custom" && target && !target.local &&
                      <span className="break-all text-xs text-muted-foreground">{target.host}</span>}
                    {!ready(id) && <span className="text-xs text-muted-foreground">未配置</span>}
                  </div>
                  <div className="text-xs break-all text-muted-foreground">{modelName(id, config)}</div>
                </div>
                {/* Keep the write lock, but don't flash every provider on each inline save. */}
                <div className="ml-auto flex items-center gap-1.5 [&_button:disabled]:opacity-100">
                  {id === active ?
                    <span className="inline-flex w-[74px] items-center justify-center gap-1 text-xs font-medium">
                      <Check className="size-3.5 text-emerald-600 dark:text-emerald-400" />{saved.enabled && ready(id) ? "使用中" : "当前"}
                    </span> :
                    <Button size="sm" variant="outline" disabled={!!pending} aria-label={`设为当前服务 ${providerNames[id]}`} onClick={() =>
                      ready(id) ? void update({ active_profile: id }) : edit({ provider: id, action: "select" })}>设为当前</Button>}
                  <Button variant="ghost" size="sm" disabled={!!pending} className="gap-1 px-2 text-foreground" aria-label={`配置 ${providerNames[id]}`}
                    onClick={() => edit({ provider: id, action: "edit" })}>配置<ChevronRight className="size-3.5 text-muted-foreground" /></Button>
                </div>
              </div>
            ))}
          </SettingsGroup>
        </SettingsSection>

        <SettingsSection title="语音输入" action={
          <Switch aria-label="启用语音输入" className="disabled:opacity-100" disabled={!!pending} checked={config.enabled} onCheckedChange={enabled => {
            if (enabled && !ready(active)) edit({ provider: active, action: "enable" });
            else void update({ enabled });
          }} />
        }>
          <SettingsGroup>
            <VoiceHotkey value={config.hotkey} onChange={hotkey => void update({ hotkey })} />
            <VoiceInputDevice value={config.input_device} onChange={input_device => void update({ input_device })} />
            <SettingsRow title="录音方式">
              <Tabs value={config.mode} onValueChange={mode => void update({ mode: mode as VoiceConfig["mode"] })}>
                <TabsList aria-label="录音方式">
                  <TabsTrigger value="hold">按住说话</TabsTrigger>
                  <TabsTrigger value="toggle">单击切换</TabsTrigger>
                </TabsList>
              </Tabs>
            </SettingsRow>
            <SettingsRow title={<span className="flex min-h-7 items-center">自动上屏{config.auto_commit ?
              <CommitHelp /> : <span className="ml-2 text-xs font-normal text-muted-foreground">Alt + Enter 确认</span>}</span>}>
              <Switch aria-label="自动上屏" checked={config.auto_commit} onCheckedChange={auto_commit => void update({ auto_commit })} />
            </SettingsRow>
            <VoiceLimits config={config} onChange={update} />
          </SettingsGroup>
        </SettingsSection>

        {error && <p role="alert" className="px-4 text-sm text-destructive">{error}</p>}
      </div>
      {editor && <VoiceProviderDialog editor={editor} config={config} source={credentials[editor.provider]}
        onClose={() => edit(null)} onSave={onSave} />}
    </div>
  );
}
