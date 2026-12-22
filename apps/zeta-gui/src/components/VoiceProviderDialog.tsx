import { useEffect, useRef, useState } from "react";
import { ExternalLink, Loader2, ShieldCheck, X } from "lucide-react";
import { api, isTauriRuntime } from "../api";
import keyPages from "../voice-key-pages.json";
import type { RuntimeConfigPatch, VoiceConfig, VoiceKeySource, VoiceProvider } from "../types";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { Switch } from "./ui/switch";
import { VoiceProviderIcon } from "./VoiceProviderIcon";

export const providerNames = {
  bailian: "阿里云百炼", doubao: "豆包语音", openrouter: "OpenRouter", custom: "自定义",
} as const;

export const openRouterDestination = "音频发往 OpenRouter 及模型提供商";

export type Editor = { provider: VoiceProvider; action: "edit" | "select" | "enable" };

export function customDestination(base: string) {
  try {
    const url = new URL(base);
    if (url.username || url.password || url.search || url.hash) return null;
    const local = /^(localhost|127\.\d+\.\d+\.\d+|\[::1\])$/.test(url.hostname);
    if (url.protocol !== "https:" && !(local && url.protocol === "http:")) return null;
    url.pathname = url.pathname.replace(/\/+$/, "").replace(/\/audio\/transcriptions$/, "") + "/audio/transcriptions";
    return { local, host: url.host, endpoint: url.href };
  } catch {
    return null;
  }
}

interface Props {
  editor: Editor;
  config: VoiceConfig;
  source?: VoiceKeySource;
  onClose: () => void;
  onSave: (patch: RuntimeConfigPatch) => Promise<void>;
}

const selectStyle = "h-9 w-full rounded-lg border border-border bg-card px-2.5 text-[13px] outline-offset-2 focus-visible:outline-ring";
const sourceLabels = {
  saved: "已保存", environment: "来自环境变量", shared: "复用 AI 模型密钥", missing: "未配置",
};

export function VoiceProviderDialog({ editor, config, source = "missing", onClose, onSave }: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [draft, setDraft] = useState(config);
  const [secret, setSecret] = useState("");
  const [clear, setClear] = useState(false);
  const [pending, setPending] = useState<"probe" | "save" | null>(null);
  const [result, setResult] = useState<{ ok: boolean; text: string } | null>(null);
  const { provider, action } = editor;
  const ali = draft.bailian;
  const update = (patch: Partial<VoiceConfig>) => setDraft(prev => ({ ...prev, ...patch }));
  const setAli = (patch: Partial<VoiceConfig["bailian"]>) => update({ bailian: { ...ali, ...patch } });
  const custom = provider === "custom";
  const destination = customDestination(draft.custom_base_url);
  const newEndpoint = custom && destination?.endpoint !== customDestination(config.custom_base_url)?.endpoint;
  const page = provider === "bailian" ? ali.region : provider === "custom" ? null : provider;
  const env = provider === "openrouter" ? draft.api_key_env :
    provider === "bailian" ? "DASHSCOPE_API_KEY" : custom ? "选填" : "DOUBAO_ASR_API_KEY";
  const key = clear || secret.trim() ? { provider, key: clear ? "" : secret.trim() } : undefined;
  const envChanged = provider === "openrouter" && source !== "saved" && env !== config.api_key_env;

  useEffect(() => {
    const el = dialog.current!;
    el.showModal();
    return () => el.close();
  }, []);

  async function submit(mode: "probe" | "save") {
    if (custom && !destination) {
      setResult({ ok: false, text: "请填写 HTTPS 服务地址，HTTP 仅限本机。地址不能包含凭据、查询参数或片段。" });
      return;
    }
    if (!custom && (mode === "probe" || action !== "edit") && source === "missing" && !envChanged && !key) {
      setResult({ ok: false, text: "请填写 API Key。" });
      dialog.current?.querySelector<HTMLInputElement>("#voice-key")?.focus();
      return;
    }
    setResult(null);
    setPending(mode);
    try {
      if (mode === "probe") {
        const probe = await api.probeVoice({ ...draft, active_profile: provider }, key);
        setResult({ ok: probe.ok, text: probe.ok ? probe.detail + " · " + probe.latency_ms + " ms" : probe.detail });
      } else {
        const voice = { ...draft, active_profile: action === "edit" ? config.active_profile : provider,
          enabled: action === "enable" || config.enabled };
        await onSave({ voice, voice_key: key });
        onClose();
      }
    } catch (e) {
      setResult({ ok: false, text: String(e) });
    } finally {
      setPending(null);
    }
  }

  return (
    <dialog ref={dialog} aria-labelledby="voice-service-title" onCancel={e => {
      e.preventDefault();
      if (!pending) onClose();
    }} className="m-auto w-[400px] max-w-[94vw] rounded-xl border border-border bg-popover p-5 text-foreground shadow-xl backdrop:bg-black/30">
      <form autoComplete="off" onChange={() => setResult(null)} onSubmit={e => {
        e.preventDefault();
        void submit("save");
      }}>
        <fieldset disabled={pending !== null} className="min-w-0 space-y-3.5 text-[13px]">
          <header className="flex items-center justify-between">
            <h2 id="voice-service-title" className="flex items-center gap-2.5 text-base font-semibold">
              <VoiceProviderIcon provider={provider} />{providerNames[provider]}
            </h2>
            <Button type="button" variant="ghost" size="icon" aria-label="关闭" onClick={onClose}><X className="size-4" /></Button>
          </header>
          {provider === "bailian" && <>
            <label className="grid gap-1.5">模型
              <select className={selectStyle} value={ali.model} onChange={e => setAli({ model: e.target.value as typeof ali.model })}>
                <option value="qwen-audio-3.1-asr-flash-streaming">Qwen ASR 3.1 Flash Streaming</option>
                <option value="qwen-audio-3.1-asr-flash-message">Qwen ASR 3.1 Flash Message</option>
              </select>
            </label>
            <label className="grid gap-1.5">地域
              <select className={selectStyle} value={ali.region} onChange={e => setAli({ region: e.target.value as typeof ali.region })}>
                <option value="cn-beijing">华北 2（北京）</option>
                <option value="ap-southeast-1">新加坡</option>
              </select>
            </label>
            <label className="grid gap-1.5">业务空间 ID
              <Input required spellCheck={false} value={ali.workspace} onChange={e => {
                const value = e.target.value.trim();
                const match = value.match(/^https:\/\/([a-zA-Z0-9-]+)\.(cn-beijing|ap-southeast-1)\.maas\.aliyuncs\.com(?:\/.*)?$/);
                setAli(match ? { workspace: match[1], region: match[2] as typeof ali.region } : { workspace: value });
              }} placeholder="可粘贴百炼 Base URL" />
            </label>
          </>}
          {provider === "doubao" && <>
            <label className="grid gap-1.5">模型<Input readOnly value="Seed-ASR Realtime 2.0" /></label>
            <label className="grid gap-1.5">延迟档位
              <select className={selectStyle} value={draft.doubao_delay} onChange={e => update({ doubao_delay: e.target.value as VoiceConfig["doubao_delay"] })}>
                <option value="medium">Medium</option><option value="high">High</option>
              </select>
            </label>
          </>}
          {provider === "openrouter" && <>
            <label className="grid gap-1.5">模型 ID
              <Input required spellCheck={false} value={draft.openrouter_model} onChange={e => update({ openrouter_model: e.target.value.trim() })} />
            </label>
            <label className="grid gap-1.5">密钥环境变量
              <Input required spellCheck={false} value={draft.api_key_env} onChange={e => update({ api_key_env: e.target.value.trim() })} />
            </label>
            <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
              <ShieldCheck aria-hidden className="size-3.5" />{openRouterDestination}
            </p>
          </>}
          {custom && <>
            <div className="grid gap-1.5">
              <div className="flex items-baseline justify-between gap-2">
                <label className="shrink-0" htmlFor="voice-url">服务地址</label>
                <span id="voice-destination" role="status" className={destination
                  ? "break-all text-xs text-muted-foreground" : "text-xs text-destructive"}>
                  {destination ? (destination.local ? "本机服务" : destination.host) : "地址无效"}
                </span>
              </div>
              <Input id="voice-url" type="url" required spellCheck={false} placeholder="https://api.example.com/v1"
                aria-describedby="voice-destination" aria-invalid={!destination}
                value={draft.custom_base_url} onChange={e => {
                  setSecret("");
                  setClear(false);
                  update({ custom_base_url: e.target.value.trim() });
                }} />
            </div>
            <label className="grid gap-1.5">模型 ID
              <Input required spellCheck={false} value={draft.custom_model} onChange={e => update({ custom_model: e.target.value.trim() })} />
            </label>
          </>}
          <div className="grid gap-1.5">
            <div className="flex items-center justify-between gap-2">
              <label htmlFor="voice-key">API Key</label>
              {source === "saved" && !newEndpoint && <button type="button" className="text-xs text-muted-foreground hover:underline"
                onClick={() => {setClear(!clear); setSecret(""); setResult(null);}}>
                {clear ? "撤销清除" : "清除密钥"}
              </button>}
            </div>
            <Input id="voice-key" type="password" disabled={clear} spellCheck={false} autoComplete="new-password"
              placeholder={source === "missing" || envChanged || newEndpoint ? env : sourceLabels[source] + " · 留空保留"}
              value={secret} onChange={e => setSecret(e.target.value)} />
            {page && <a href={keyPages[page]} target="_blank" rel="noopener noreferrer"
              className="inline-flex w-fit items-center gap-1 rounded-sm py-0.5 text-xs text-sky-700 underline-offset-4 hover:underline focus-visible:outline-ring [[data-theme=dark]_&]:text-sky-400"
              onClick={e => {
                if (!isTauriRuntime()) return;
                e.preventDefault();
                void api.openVoiceKeyPage(page).catch(error => setResult({ ok: false, text: String(error) }));
              }}>获取 API Key<ExternalLink aria-hidden className="size-3" /></a>}
            {newEndpoint && source === "saved" && <p className="text-xs text-destructive">保存新地址会删除原地址的密钥，无法恢复。</p>}
            {clear && <p className="text-xs text-destructive">保存后将删除本机密钥，无法恢复。{!custom && provider === config.active_profile && config.enabled && "若无其他可用密钥，将关闭语音输入。"}</p>}
            {secret.trim() && <p className="text-xs text-muted-foreground">密钥将写入本机配置文件。</p>}
          </div>
          {(provider === "bailian" || provider === "doubao") && (
            <div className="flex items-center justify-between gap-3">
              <div className="grid gap-1">
                <label htmlFor="voice-smoothing">语义顺滑</label>
                <p id="voice-smoothing-hint" className="text-xs text-muted-foreground">由识别服务过滤语气词，减少无意重复。</p>
              </div>
              <Switch id="voice-smoothing" aria-describedby="voice-smoothing-hint"
                checked={provider === "bailian" ? ali.smoothing : draft.doubao_smoothing}
                onCheckedChange={smoothing => provider === "bailian" ? setAli({ smoothing }) : update({ doubao_smoothing: smoothing })} />
            </div>
          )}
          {result && <p role="status" className={result.ok ? "text-xs text-muted-foreground" : "text-xs text-destructive"}>{result.text}</p>}
          <footer className="flex items-center gap-2 pt-1">
            <Button className="mr-auto" variant="outline" size="sm" type="button" onClick={e => {
              if (e.currentTarget.form?.reportValidity()) void submit("probe");
            }}>
              {pending === "probe" && <Loader2 className="size-3.5 animate-spin" />}测试连接
            </Button>
            <Button variant="ghost" size="sm" type="button" onClick={onClose}>取消</Button>
            <Button size="sm" type="submit">{action === "edit" ? "保存" : action === "select" ? "保存并使用" : "保存并启用"}</Button>
          </footer>
        </fieldset>
      </form>
    </dialog>
  );
}
