import { useState } from "react";
import { Check, ChevronRight, Info, ShieldCheck } from "lucide-react";
import type { RuntimeConfigPatch, VoiceConfig, VoiceCredentials, VoiceProvider } from "../types";
import { VoiceHotkey } from "./VoiceHotkey";
import { VoiceProviderIcon } from "./VoiceProviderIcon";
import { VoiceProviderDialog, customDestination, providerNames, type Editor } from "./VoiceProviderDialog";
import { Button } from "./ui/button";
import { SettingsGroup, SettingsRow, SettingsSection } from "./ui/settings-list";
import { Switch } from "./ui/switch";
import { Tabs, TabsList, TabsTrigger } from "./ui/tabs";

interface Props {
  config: VoiceConfig;
  credentials: VoiceCredentials;
  onSave: (patch: RuntimeConfigPatch) => Promise<void>;
}

const providers = [
  { id: "bailian", destination: "音频发往阿里云百炼" },
  { id: "doubao", destination: "音频发往豆包语音" },
  { id: "openrouter", destination: "音频发往 OpenRouter 及模型提供商" },
  { id: "custom", destination: "" },
] as const;

function description(id: VoiceProvider, config: VoiceConfig) {
  switch (id) {
    case "bailian": return config.bailian.model.endsWith("message") ? "Qwen ASR 3.1 Flash · Message" : "Qwen ASR 3.1 Flash · 流式";
    case "doubao": return "Seed-ASR 2.0 · 流式";
    case "openrouter": return config.openrouter_model === "qwen/qwen-audio-3.1-asr-flash" ? "Qwen ASR 3.1 Flash · 整段" : config.openrouter_model;
    case "custom": {
      const model = config.custom_model === "Qwen/Qwen3-ASR-1.7B" ? "Qwen3 ASR 1.7B" : config.custom_model;
      const target = customDestination(config.custom_base_url);
      return model + " · " + (target?.local ? "本机" : target?.host ?? "地址无效");
    }
  }
}

function CommitHelp() {
  const [trigger, show] = useState<"hover" | "focus" | "click" | null>(null);
  const visible = trigger !== null;
  return (
    <span className="relative inline-flex" onPointerEnter={e => { if (e.pointerType === "mouse" && !visible) show("hover"); }}
      onPointerLeave={() => { if (trigger === "hover") show(null); }}>
      <button type="button" aria-label="上屏方式说明" aria-describedby={visible ? "voice-commit-hint" : undefined}
        aria-expanded={visible} className="grid size-7 place-items-center rounded-md text-muted-foreground hover:bg-muted focus-visible:outline-ring"
        onFocus={e => { if (e.target.matches(":focus-visible")) show("focus"); }} onBlur={() => show(null)}
        onClick={e => { e.currentTarget.focus(); show(trigger === "click" ? null : "click"); }}
        onKeyDown={e => { if (e.key === "Escape") show(null); }}>
        <Info className="size-3.5" />
      </button>
      {visible && <span id="voice-commit-hint" role="tooltip" className="absolute bottom-full -left-10 z-10 w-52 rounded-lg border border-border bg-popover px-3 py-2 text-xs font-normal leading-relaxed text-foreground shadow-md">
        只插入最终结果。关闭后，按 Alt + Enter 确认。
      </span>}
    </span>
  );
}

export function VoiceView({ config, credentials, onSave }: Props) {
  const [editor, edit] = useState<Editor | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  if (!config.bailian || !credentials) return <p className="p-6 text-sm">请更新并重启 Zeta 守护进程。</p>;
  const active = config.active_profile;
  const target = customDestination(config.custom_base_url);
  const destination = active === "custom"
    ? (target?.local ? "仅在本机处理" : "音频发往 " + target?.host)
    : providers.find(p => p.id === active)?.destination;
  const ready = (id: VoiceProvider) => id === "custom" || (credentials[id] && credentials[id] !== "missing" &&
    (id !== "bailian" || !!config.bailian.workspace));
  async function update(patch: Partial<VoiceConfig>) {
    setSaving(true);
    setError("");
    try {
      await onSave({ voice: { ...config, ...patch } });
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div className="mx-auto max-w-[720px] px-7 py-6">
      <fieldset disabled={saving} className="min-w-0 space-y-6">
        <SettingsSection title="识别服务" action={
          <span className="inline-flex items-center gap-1.5 break-all text-xs text-muted-foreground" role="status">
            <ShieldCheck className="size-3.5 shrink-0" />{!config.enabled ? "语音输入已关闭" : ready(active) ? destination : "当前服务未配置"}
          </span>
        }>
          <SettingsGroup>
            {providers.map(({ id }) => (
              <div key={id} className="flex flex-wrap items-center gap-3 px-4 py-3">
                <VoiceProviderIcon provider={id} />
                <div className="min-w-0 flex-1 basis-36 space-y-0.5">
                  <div className="flex flex-wrap items-center gap-x-2">
                    <strong className="text-sm font-semibold">{providerNames[id]}</strong>
                    {!ready(id) && <span className="text-xs text-muted-foreground">未配置</span>}
                  </div>
                  <div className="text-xs break-all text-muted-foreground">{description(id, config)}</div>
                </div>
                <div className="ml-auto flex items-center gap-1.5">
                  {id === active ?
                    <span className="inline-flex w-[74px] items-center justify-center gap-1 text-xs font-medium">
                      <Check className="size-3.5 text-emerald-600 dark:text-emerald-400" />{config.enabled && ready(id) ? "使用中" : "当前"}
                    </span> :
                    <Button size="sm" variant="outline" aria-label={`设为当前服务 ${providerNames[id]}`} onClick={() =>
                      ready(id) ? void update({ active_profile: id }) : edit({ provider: id, action: "select" })}>设为当前</Button>}
                  <Button variant="ghost" size="sm" className="gap-1 px-2 text-foreground" aria-label={`配置 ${providerNames[id]}`}
                    onClick={() => edit({ provider: id, action: "edit" })}>配置<ChevronRight className="size-3.5 text-muted-foreground" /></Button>
                </div>
              </div>
            ))}
          </SettingsGroup>
        </SettingsSection>

        <SettingsSection title="语音输入" action={
          <Switch aria-label="启用语音输入" checked={config.enabled} onCheckedChange={enabled => {
            if (enabled && !ready(active)) edit({ provider: active, action: "enable" });
            else void update({ enabled });
          }} />
        }>
          <SettingsGroup>
            <VoiceHotkey value={config.hotkey} onChange={hotkey => void update({ hotkey })} />
            <SettingsRow title="录音方式">
              <Tabs value={config.mode} onValueChange={mode => void update({ mode: mode as VoiceConfig["mode"] })}>
                <TabsList aria-label="录音方式">
                  <TabsTrigger value="hold">按住说话</TabsTrigger>
                  <TabsTrigger value="toggle">单击切换</TabsTrigger>
                </TabsList>
              </Tabs>
            </SettingsRow>
            <SettingsRow title={<span className="flex items-center">自动上屏{config.auto_commit ?
              <CommitHelp /> : <span className="ml-2 text-xs font-normal text-muted-foreground">Alt + Enter 确认</span>}</span>}>
              <Switch aria-label="自动上屏" checked={config.auto_commit} onCheckedChange={auto_commit => void update({ auto_commit })} />
            </SettingsRow>
          </SettingsGroup>
        </SettingsSection>

        <details>
          <summary className="w-fit cursor-pointer px-4 text-sm text-muted-foreground">高级设置</summary>
          <SettingsGroup className="mt-3">
            {(["max_duration_secs", "timeout_secs"] as const).map(field => {
              const label = field === "max_duration_secs" ? "单次录音上限" : "识别超时";
              return <SettingsRow key={field} title={label}>
                <label className="flex items-center gap-2 text-xs text-muted-foreground">
                  <input aria-label={label} type="number" min={5} max={field === "max_duration_secs" ? 300 : 180}
                    key={config[field]} defaultValue={config[field]} className="w-20 tabular-nums" required
                    onKeyDown={e => { if (e.key === "Enter") e.currentTarget.blur(); }}
                    onBlur={e => {
                      const el = e.currentTarget;
                      if (!el.checkValidity()) { el.value = String(config[field]); return; }
                      if (el.valueAsNumber !== config[field]) void update({ [field]: el.valueAsNumber });
                    }} /> 秒
                </label>
              </SettingsRow>;
            })}
          </SettingsGroup>
        </details>
        {error && <p role="alert" className="px-4 text-sm text-destructive">{error}</p>}
      </fieldset>
      {editor && <VoiceProviderDialog editor={editor} config={config} source={credentials[editor.provider]}
        onClose={() => edit(null)} onSave={onSave} />}
    </div>
  );
}
