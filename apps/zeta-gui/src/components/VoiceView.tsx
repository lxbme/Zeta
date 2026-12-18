import { useRef, useState } from "react";
import { ChevronRight, ShieldCheck } from "lucide-react";
import type { RuntimeConfigPatch, VoiceConfig } from "../types";
import { VoiceHotkey } from "./VoiceHotkey";
import { Button } from "./ui/button";
import { SettingsRow } from "./ui/settings-list";
import { Switch } from "./ui/switch";
import { Tabs, TabsList, TabsTrigger } from "./ui/tabs";

interface Props {
  config: VoiceConfig;
  onSave: (patch: RuntimeConfigPatch) => Promise<void>;
}

function Seconds({ label, value, max, onChange }: {
  label: string;
  value: number;
  max: number;
  onChange: (seconds: number) => void;
}) {
  return (
    <SettingsRow title={label}>
      <label className="flex items-center gap-2 text-xs text-muted-foreground">
        <input
          aria-label={label}
          type="number"
          min={5}
          max={max}
          required
          className="w-20 tabular-nums"
          value={value || ""}
          onChange={(e) => onChange(Number(e.target.value))}
        />
        秒
      </label>
    </SettingsRow>
  );
}

export function VoiceView({ config, onSave }: Props) {
  const [voice, setVoice] = useState(config);
  const [saving, setSaving] = useState(false);
  const [advanced, setAdvanced] = useState(false);
  const form = useRef<HTMLFormElement>(null);
  const update = (patch: Partial<VoiceConfig>) => setVoice((prev) => ({ ...prev, ...patch }));
  const local = voice.active_profile === "local";
  const dirty = JSON.stringify(voice) !== JSON.stringify(config);

  return (
    <form
      ref={form}
      id="voice-settings"
      className="mx-auto max-w-[720px] px-7 py-6"
      onReset={(e) => {
        e.preventDefault();
        setVoice(config);
      }}
      onSubmit={async (event) => {
        event.preventDefault();
        if (!dirty || saving) return;
        setSaving(true);
        try {
          await onSave({ voice });
        } finally {
          setSaving(false);
        }
      }}
    >
      <fieldset disabled={saving} className="min-w-0 space-y-6">
        <section>
          <h2>录音与上屏</h2>
          <SettingsRow title="启用语音输入">
            <Switch aria-label="启用语音输入" checked={voice.enabled} onCheckedChange={(enabled) => update({ enabled })} />
          </SettingsRow>
          <VoiceHotkey value={voice.hotkey} onChange={(hotkey) => update({ hotkey })} />
          <SettingsRow title="录音方式">
            <Tabs value={voice.mode} onValueChange={(mode) => update({ mode: mode as VoiceConfig["mode"] })}>
              <TabsList aria-label="录音方式">
                <TabsTrigger value="hold">按住说话</TabsTrigger>
                <TabsTrigger value="toggle">单击切换</TabsTrigger>
              </TabsList>
            </Tabs>
          </SettingsRow>
          <SettingsRow title="自动插入文字" description={!voice.auto_commit && "识别完成后按 Alt + Enter 插入文字。"}>
            <Switch aria-label="自动插入文字" checked={voice.auto_commit} onCheckedChange={(auto_commit) => update({ auto_commit })} />
          </SettingsRow>
        </section>

        <section>
          <h2>语音识别</h2>
          <SettingsRow title="识别服务">
            <Tabs value={voice.active_profile} onValueChange={(provider) => {
              if (form.current?.reportValidity()) update({ active_profile: provider as VoiceConfig["active_profile"] });
            }}>
              <TabsList aria-label="识别服务">
                <TabsTrigger value="openrouter">OpenRouter</TabsTrigger>
                <TabsTrigger value="local">本机</TabsTrigger>
              </TabsList>
            </Tabs>
          </SettingsRow>
          <SettingsRow title="识别模型">
            <input
              aria-label="识别模型"
              className="w-72"
              required
              spellCheck={false}
              value={local ? voice.local_model : voice.openrouter_model}
              onChange={(e) => update(local ? { local_model: e.target.value } : { openrouter_model: e.target.value })}
            />
          </SettingsRow>
          {local && (
            <SettingsRow title="服务地址">
              <input
                aria-label="服务地址"
                className="w-72"
                type="url"
                required
                spellCheck={false}
                value={voice.local_base_url}
                onChange={(e) => update({ local_base_url: e.target.value })}
              />
            </SettingsRow>
          )}
          <p className="mt-1 flex items-start gap-1.5 text-xs leading-relaxed text-muted-foreground" role="status">
            <ShieldCheck className="mt-0.5 size-3.5 shrink-0" />
            {local
              ? "音频仅发往本机，服务不可用时不会上传云端。"
              : "音频发往 OpenRouter 和模型提供商。Zeta 不把录音写入磁盘。"}
          </p>
        </section>

        <div className="border-t border-border/75 pt-3">
          <div className="flex items-center justify-between">
            <Button
              type="button"
              size="sm"
              variant="ghost"
              className="-ml-2"
              aria-expanded={advanced}
              aria-controls="voice-advanced"
              onClick={() => {
                if (!advanced || form.current?.reportValidity()) setAdvanced(!advanced);
              }}
            >
              <ChevronRight className={`size-3.5 ${advanced ? "rotate-90" : ""}`} />
              高级设置
            </Button>
            <Button type="submit" size="sm" disabled={!dirty || saving}>{saving ? "正在保存…" : "保存设置"}</Button>
          </div>
          <div id="voice-advanced" hidden={!advanced} className="mt-2 rounded-lg bg-muted/60 px-4">
            <Seconds label="单次录音上限" max={300} value={voice.max_duration_secs}
              onChange={(max_duration_secs) => update({ max_duration_secs })} />
            <Seconds label="识别超时" max={180} value={voice.timeout_secs}
              onChange={(timeout_secs) => update({ timeout_secs })} />
            {!local && (
              <SettingsRow title="密钥环境变量" description="只填写变量名。默认变量未设置时，复用 AI 模型中 openrouter 配置的密钥。">
                <input
                  aria-label="密钥环境变量"
                  className="w-56"
                  required
                  spellCheck={false}
                  pattern="[a-zA-Z0-9_]+"
                  value={voice.api_key_env}
                  onChange={(e) => update({ api_key_env: e.target.value })}
                />
              </SettingsRow>
            )}
            <p className="py-3 text-xs leading-relaxed text-muted-foreground">
              按 Esc 取消录音或识别。识别失败后，录音在内存中保留两分钟，按 Alt + Enter 重试。
              识别时若切换输入框或继续打字，按 Alt + Enter 确认插入。
            </p>
          </div>
        </div>
      </fieldset>
    </form>
  );
}
