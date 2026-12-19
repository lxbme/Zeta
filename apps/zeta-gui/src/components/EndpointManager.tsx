import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { Cloud, Eye, EyeOff, Loader2, Pencil, Plus, Server, Trash2, Wifi } from "lucide-react";
import type {
  LlmProfileDto,
  LlmProfileUpsert,
  LlmProviderKind,
  ProfileProbeResult,
} from "../types";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { SettingsGroup, SettingsSection } from "./ui/settings-list";

interface Props {
  profiles: LlmProfileDto[];
  activeProfile: string;
  semanticProfile: string;
  semanticEnabled: boolean;
  onUpsertProfile: (profile: LlmProfileUpsert) => Promise<void>;
  onDeleteProfile: (name: string) => Promise<void>;
  onProbeProfile: (name: string) => Promise<ProfileProbeResult | null>;
}

interface ProviderPreset {
  id: string;
  label: string;
  name: string;
  kind: LlmProviderKind;
  base_url: string;
  model: string;
  api_key_env: string;
  timeout_ms: number;
  is_local: boolean;
}

const PROVIDER_PRESETS: ProviderPreset[] = [
  {
    id: "openrouter",
    label: "OpenRouter",
    name: "openrouter_cloud",
    kind: "openai_compat",
    base_url: "https://openrouter.ai/api/v1",
    model: "qwen/qwen3-235b-a22b-2507",
    api_key_env: "OPENROUTER_API_KEY",
    timeout_ms: 3500,
    is_local: false,
  },
  {
    id: "deepseek",
    label: "DeepSeek",
    name: "deepseek_cloud",
    kind: "openai_compat",
    base_url: "https://api.deepseek.com/v1",
    model: "deepseek-chat",
    api_key_env: "DEEPSEEK_API_KEY",
    timeout_ms: 3500,
    is_local: false,
  },
  {
    id: "dashscope",
    label: "阿里云百炼",
    name: "dashscope_qwen",
    kind: "openai_compat",
    base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    model: "qwen-plus",
    api_key_env: "DASHSCOPE_API_KEY",
    timeout_ms: 3500,
    is_local: false,
  },
  {
    id: "siliconflow",
    label: "SiliconFlow",
    name: "siliconflow_cloud",
    kind: "openai_compat",
    base_url: "https://api.siliconflow.cn/v1",
    model: "Qwen/Qwen3-32B",
    api_key_env: "SILICONFLOW_API_KEY",
    timeout_ms: 3500,
    is_local: false,
  },
  {
    id: "openai",
    label: "OpenAI",
    name: "openai_cloud",
    kind: "openai_compat",
    base_url: "https://api.openai.com/v1",
    model: "gpt-4o-mini",
    api_key_env: "OPENAI_API_KEY",
    timeout_ms: 3500,
    is_local: false,
  },
  {
    id: "ollama",
    label: "本地 Ollama",
    name: "local_ollama",
    kind: "ollama",
    base_url: "http://127.0.0.1:11434",
    model: "qwen3:1.7b",
    api_key_env: "",
    timeout_ms: 800,
    is_local: true,
  },
];

function newProfile(preset: ProviderPreset, profiles: LlmProfileDto[]) {
  let name = preset.name;
  let suffix = 2;
  while (profiles.some((p) => p.name === name)) name = `${preset.name}_${suffix++}`;
  return { ...preset, name };
}

function credential(p: LlmProfileDto) {
  if (p.has_api_key) return { label: "密钥已保存", ready: true };
  if (p.api_key_env) {
    return {
      label: p.api_key_env_present ? "环境变量已配置" : "环境变量未设置",
      ready: p.api_key_env_present,
    };
  }
  if (p.is_local || p.kind !== "openai_compat") return { label: "免密", ready: true };
  return { label: "未配置密钥", ready: false };
}

function Dialog({
  title,
  onClose,
  onSubmit,
  children,
  destructive = false,
}: {
  title: string;
  onClose: () => void;
  onSubmit: (data: FormData) => Promise<void>;
  children: ReactNode;
  destructive?: boolean;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);

  async function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    if (pending) return;
    setPending(true);
    setError("");
    try {
      await onSubmit(new FormData(e.currentTarget));
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setPending(false);
    }
  }

  return (
    <dialog
      ref={ref}
      aria-labelledby="endpoint-title"
      onCancel={(e) => {
        e.preventDefault();
        if (!pending) onClose();
      }}
      className="m-auto max-h-[90dvh] w-[480px] max-w-[94vw] overflow-auto rounded-2xl border border-border bg-card p-5 text-foreground shadow-2xl backdrop:bg-black/35"
    >
      <h2 id="endpoint-title" className="mb-4 text-base font-semibold">
        {title}
      </h2>
      <form onSubmit={submit}>
        <fieldset disabled={pending}>{children}</fieldset>
        {error && (
          <p role="alert" className="mt-3 text-xs break-words text-destructive">
            {error}
          </p>
        )}
        <div className="mt-5 flex justify-end gap-2">
          <Button type="button" variant="ghost" size="sm" disabled={pending} onClick={onClose}>
            取消
          </Button>
          <Button
            type="submit"
            size="sm"
            variant={destructive ? "destructive" : "default"}
            disabled={pending}
          >
            {pending && <Loader2 className="size-3.5 animate-spin" />}
            {destructive ? "永久删除" : "保存节点"}
          </Button>
        </div>
      </form>
    </dialog>
  );
}

const selectClass =
  "h-8.5 w-full rounded-lg border border-border bg-background px-2 text-[12.5px] focus-visible:outline-ring";

function EndpointEditor({
  profile,
  profiles,
  onSave,
  onClose,
}: {
  profile?: LlmProfileDto;
  profiles: LlmProfileDto[];
  onSave: Props["onUpsertProfile"];
  onClose: () => void;
}) {
  const [preset, setPreset] = useState(PROVIDER_PRESETS[0]);
  const [showKey, setShowKey] = useState(false);
  const [clearKey, setClearKey] = useState(false);
  const initial = profile ?? newProfile(preset, profiles);

  async function save(data: FormData) {
    const value = (name: string) => String(data.get(name) ?? "").trim();
    const name = value("name");
    if (!profile && profiles.some((p) => p.name === name)) throw new Error("节点名称已存在");
    if (!value("model")) throw new Error("请输入模型 ID");
    await onSave({
      name,
      kind: value("kind") as LlmProviderKind,
      base_url: value("url"),
      model: value("model"),
      api_key: clearKey ? "" : value("key") || undefined,
      api_key_env: value("env") || undefined,
      timeout_ms: Number(value("timeout")),
      is_local: data.has("local"),
    });
  }

  return (
    <Dialog title={profile ? "编辑节点" : "新增节点"} onClose={onClose} onSubmit={save}>
      {!profile && (
        <div className="mb-4 flex flex-wrap gap-1.5">
          {PROVIDER_PRESETS.map((p) => (
            <Button
              key={p.id}
              type="button"
              size="xs"
              variant="outline"
              onClick={() => {
                setShowKey(false);
                setPreset(p);
              }}
            >
              {p.label}
            </Button>
          ))}
        </div>
      )}
      <div key={preset.id} className="grid grid-cols-1 gap-3.5 text-xs sm:grid-cols-2">
        <label className="grid gap-1.5">
          节点名称
          <Input
            name="name"
            defaultValue={initial.name}
            readOnly={!!profile}
            className="read-only:text-muted-foreground"
            required
            pattern="[a-zA-Z0-9_.\-]+"
            title="仅支持英文字母、数字、下划线、连字符和点"
          />
        </label>
        <label className="grid gap-1.5">
          接口协议
          <select name="kind" className={selectClass} defaultValue={initial.kind}>
            <option value="openai_compat">OpenAI 兼容</option>
            <option value="ollama">Ollama</option>
            <option value="local_llamacpp">llama.cpp</option>
          </select>
        </label>
        <label className="col-span-full grid gap-1.5">
          Endpoint URL
          <Input
            name="url"
            type="url"
            defaultValue={initial.base_url}
            pattern="https?://.+"
            required
          />
        </label>
        <label className="col-span-full grid gap-1.5">
          模型 ID
          <Input name="model" defaultValue={initial.model} required />
        </label>
        <div className="col-span-full grid gap-1.5">
          <div className="flex justify-between">
            <label htmlFor="endpoint-key">API Key</label>
            {profile?.has_api_key && (
              <button
                type="button"
                className="text-muted-foreground hover:underline"
                onClick={() => setClearKey(!clearKey)}
              >
                {clearKey ? "撤销清除" : "清除密钥"}
              </button>
            )}
          </div>
          <div className="relative">
            <Input
              id="endpoint-key"
              name="key"
              type={showKey ? "text" : "password"}
              autoComplete="new-password"
              disabled={clearKey}
              className="pr-10"
              placeholder={
                profile?.has_api_key
                  ? `留空保留 ${profile.api_key_masked ?? "已存密钥"}`
                  : undefined
              }
            />
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="absolute top-0 right-0"
              aria-label={showKey ? "隐藏密钥" : "显示密钥"}
              onClick={() => setShowKey(!showKey)}
            >
              {showKey ? <EyeOff className="size-4" /> : <Eye className="size-4" />}
            </Button>
          </div>
          {clearKey && <p className="text-destructive">保存后将永久删除此节点的已存密钥。</p>}
        </div>
        <label className="grid gap-1.5">
          密钥环境变量
          <Input name="env" defaultValue={initial.api_key_env} />
        </label>
        <label className="grid gap-1.5">
          超时 (ms)
          <Input
            name="timeout"
            type="number"
            min={100}
            max={30000}
            defaultValue={initial.timeout_ms}
            required
          />
        </label>
        <label className="col-span-full flex items-center gap-2">
          <input type="checkbox" name="local" defaultChecked={initial.is_local} />
          本地或内网节点
        </label>
      </div>
    </Dialog>
  );
}

function EndpointRow({
  profile,
  inUse,
  onEdit,
  onDelete,
  onProbe,
}: {
  profile: LlmProfileDto;
  inUse: boolean;
  onEdit: () => void;
  onDelete: () => void;
  onProbe: Props["onProbeProfile"];
}) {
  const [probing, setProbing] = useState(false);
  const [result, setResult] = useState<ProfileProbeResult | null>(null);
  const Icon = profile.is_local ? Server : Cloud;
  const { label, ready } = credential(profile);

  async function probe() {
    setResult(null);
    setProbing(true);
    try {
      setResult(await onProbe(profile.name));
    } finally {
      setProbing(false);
    }
  }

  return (
    <div className="flex flex-wrap items-center gap-3 px-4 py-3.5">
      <div className="grid size-9 place-items-center rounded-lg border border-border bg-background">
        <Icon className="size-[18px]" aria-hidden="true" />
      </div>
      <div className="min-w-0 flex-1 basis-52 space-y-1 wrap-anywhere">
        <div className="flex flex-wrap items-baseline gap-x-2 gap-y-1">
          <strong className="text-sm font-semibold">{profile.name}</strong>
          <span className="text-xs text-muted-foreground">{profile.model}</span>
          <span className="inline-flex items-center gap-1.5 text-[11.5px] text-muted-foreground">
            <span
              className={`size-1.5 rounded-full ${ready ? "bg-emerald-500" : "bg-amber-500"}`}
            />
            {label}
          </span>
        </div>
        <div className="font-mono text-xs text-muted-foreground">{profile.base_url}</div>
        {result && (
          <p
            role="status"
            className={result.ok ? "text-xs text-muted-foreground" : "text-xs text-destructive"}
          >
            {result.ok ? `连接成功 · ${result.latency_ms} ms` : result.detail}
          </p>
        )}
      </div>
      <div className="ml-auto flex items-center gap-1">
        <Button size="xs" variant="ghost" disabled={probing} onClick={probe}>
          {probing ? <Loader2 className="size-3.5 animate-spin" /> : <Wifi className="size-3.5" />}
          测试
        </Button>
        <Button size="xs" variant="outline" onClick={onEdit}>
          <Pencil className="size-3.5" />
          编辑
        </Button>
        <Button
          variant="ghost"
          size="icon"
          disabled={inUse}
          onClick={onDelete}
          aria-label={`删除节点 ${profile.name}`}
          title={inUse ? "节点正在使用" : "删除节点"}
        >
          <Trash2 className="size-3.5" />
        </Button>
      </div>
    </div>
  );
}

export function EndpointManager({
  profiles,
  activeProfile,
  semanticProfile,
  semanticEnabled,
  onUpsertProfile,
  onDeleteProfile,
  onProbeProfile,
}: Props) {
  const [dialog, setDialog] = useState<
    { type: "edit"; profile?: LlmProfileDto } | { type: "delete"; name: string } | null
  >(null);
  const close = () => setDialog(null);

  return (
    <SettingsSection
      title="模型节点"
      action={
        <Button size="sm" onClick={() => setDialog({ type: "edit" })}>
          <Plus className="size-3.5" />
          新增节点
        </Button>
      }
    >
      <SettingsGroup>
        {!profiles.length && (
          <p className="p-5 text-center text-xs text-muted-foreground">暂无节点</p>
        )}
        {profiles.map((p) => (
          <EndpointRow
            key={p.name + ":" + p.base_url + ":" + p.model}
            profile={p}
            inUse={activeProfile === p.name || (semanticEnabled && semanticProfile === p.name)}
            onEdit={() => setDialog({ type: "edit", profile: p })}
            onDelete={() => setDialog({ type: "delete", name: p.name })}
            onProbe={onProbeProfile}
          />
        ))}
      </SettingsGroup>
      {dialog?.type === "edit" && (
        <EndpointEditor
          profile={dialog.profile}
          profiles={profiles}
          onSave={onUpsertProfile}
          onClose={close}
        />
      )}
      {dialog?.type === "delete" && (
        <Dialog
          title="删除节点"
          destructive
          onClose={close}
          onSubmit={() => onDeleteProfile(dialog.name)}
        >
          <p className="wrap-anywhere">
            将永久删除「{dialog.name}」的配置和已存密钥。
            {semanticProfile === dialog.name && "L3 的节点选择将清空。"}
            此操作无法撤销。
          </p>
        </Dialog>
      )}
    </SettingsSection>
  );
}
