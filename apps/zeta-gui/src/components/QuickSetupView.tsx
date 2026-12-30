import { useState } from "react";
import {
  ArrowRightToLine, Check, ChevronRight, ChevronsUpDown, CornerDownLeft,
  Delete, Keyboard, Mic, Option, ShieldCheck, type LucideIcon,
} from "lucide-react";
import type { ConfigSummary, DaemonStatus, ModelsOverviewDto, RuntimeConfigPatch } from "../types";
import { InputPreview } from "./InputPreview";
import { PanelSurface } from "./ui/PanelSurface";
import { Tabs, TabsList, TabsTrigger } from "./ui/tabs";

interface Props {
  dark: boolean;
  status: DaemonStatus | null;
  config: ConfigSummary | null;
  models: ModelsOverviewDto | null;
  onUpdate: (patch: RuntimeConfigPatch, message: string) => Promise<void>;
  onManageModels: () => void;
}

const presets = {
  smart: { label: "智能无感", mode: "stream_replace" },
  classic: { label: "传统习惯", mode: "preedit_popup" },
  offline: { label: "纯离线", mode: "stream_replace" },
} as const;

const keys: Partial<Record<string, LucideIcon>> = { Tab: ArrowRightToLine, Alt: Option, Backspace: Delete, Enter: CornerDownLeft };

function Shortcut({ title, names, combo }: { title: string; names: boolean; combo: string[] }) {
  return (
    <div className="setup-row shortcut-row">
      <span>{title}</span>
      <span className="shortcut-keys">
        {combo.map(key => {
          if (key === "–") return <span key={key}>–</span>;
          const Icon = keys[key];
          return (
            <kbd key={key} className="panel-key" title={key}>
              <PanelSurface outlined />
              {Icon && !names ? <><Icon size={key === "Alt" ? 16 : 18} /><span className="sr-only">{key}</span></> : key}
            </kbd>
          );
        })}
      </span>
    </div>
  );
}

function Shortcuts({ classic, suggest }: { classic: boolean; suggest: boolean }) {
  const [names, setNames] = useState(false);
  return (
    <section className="setup-shortcuts">
      <div className="setup-heading">
        <h2>常用快捷键</h2>
        <button className="panel-link" type="button" onClick={() => setNames(!names)}>
          <PanelSurface /><Keyboard size={15} />{names ? "显示符号" : "显示键名"}
        </button>
      </div>
      <div className="setup-group">
        <PanelSurface outlined />
        {classic ? (
          <>
            <Shortcut names={names} title="选择首个候选词" combo={["空格"]} />
            <Shortcut names={names} title="按序号选择候选词" combo={["1", "–", "9"]} />
          </>
        ) : (
          <>
            <Shortcut names={names} title="下一个候选词" combo={["Tab"]} />
            <Shortcut names={names} title="撤销并切换中英文" combo={["Alt", "Backspace"]} />
          </>
        )}
        {suggest && <Shortcut names={names} title="采纳纠错建议" combo={["Alt", "Enter"]} />}
      </div>
    </section>
  );
}

function ModelSelect({ models, value, disabled, onChange }: {
  models: ModelsOverviewDto;
  value: string;
  disabled: boolean;
  onChange: (name: string) => void;
}) {
  const profiles = models.profiles ?? [];
  const selected = profiles.find(p => p.name === value);
  const model = selected?.model.split("/").pop() || value;
  const provider = selected?.kind === "ollama" ? "Ollama"
    : selected?.kind === "local_llamacpp" ? "llama.cpp"
    : selected?.base_url.includes("openrouter.ai/") ? "OpenRouter" : selected?.name;
  return (
    <label className="panel-control model-select" title={selected ? `${selected.name} · ${selected.model}` : value}>
      <PanelSurface outlined />
      <span>{model || "请选择模型"}</span>
      {provider && provider !== model && <small>{provider}</small>}
      <ChevronsUpDown size={14} />
      <select aria-label="纠错模型" value={value} disabled={disabled} onChange={e => onChange(e.target.value)}>
        {!value && <option disabled value="">请选择模型</option>}
        {models.available_profiles.filter(name => name !== "disabled").map(name => {
          const profile = profiles.find(p => p.name === name);
          return <option key={name} value={name}>{profile ? `${profile.model} · ${name}` : name}</option>;
        })}
      </select>
    </label>
  );
}

export function QuickSetupView({ dark, status, config, models, onUpdate, onManageModels }: Props) {
  const [saving, setSaving] = useState(false);
  const disabled = !status;
  const inputMode = status?.input_mode ?? config?.input_mode;
  const classic = inputMode === "preedit_popup";
  const selectedProfile = models?.semantic_profile ?? config?.semantic_profile ?? "";
  const profiles = models?.available_profiles?.filter(name => name !== "disabled") ?? [];
  const hasModel = profiles.includes(selectedProfile);
  const correction = hasModel && status?.semantic_enabled ? status.semantic_apply_mode : "off";
  const example = classic ? "classic" : status && correction === "off" ? "offline" : "smart";
  const custom = correction === "auto_apply" || (classic && correction === "off");
  const active = !status || custom || (status.semantic_enabled && !hasModel) ? "" : example;
  const noModel = !!status && !hasModel;
  // A keyboard preset leaves the independently configured real-time reranker alone.
  const reranker = models?.profiles?.find(p => p.name === status?.llm_profile);
  const remote = reranker && !reranker.is_local;
  const presetLabel = (name: keyof typeof presets) =>
    remote && name === "offline" ? "流式无纠错" : presets[name].label;

  async function update(patch: RuntimeConfigPatch, message: string) {
    if (disabled || saving) return;
    setSaving(true);
    try {
      await onUpdate(patch, message);
    } finally {
      setSaving(false);
    }
  }

  function applyPreset(name: keyof typeof presets) {
    const { mode } = presets[name];
    void update(name === "offline"
      ? { input_mode: mode, semantic_enabled: false }
      : { input_mode: mode, semantic_enabled: true, semantic_apply_mode: "suggest" },
      `已应用「${presetLabel(name)}」预设`);
  }

  return (
    <div className="quick-setup" aria-busy={saving}>
      <section>
        <div className="setup-heading">
          <h2>输入预设</h2>
          <Tabs value={active} activationMode="manual" onValueChange={name => applyPreset(name as keyof typeof presets)}>
            <TabsList className="setup-segment preset-options" aria-label="输入预设">
              <PanelSurface />
              {(Object.keys(presets) as (keyof typeof presets)[]).map(key => (
                <TabsTrigger key={key} value={key} disabled={disabled || (key !== "offline" && !hasModel)}>
                  <PanelSurface outlined />
                  {active === key && <Check size={14} strokeWidth={2.5} />}{presetLabel(key)}
                </TabsTrigger>
              ))}
            </TabsList>
          </Tabs>
        </div>
        <InputPreview example={example} dark={dark} />
      </section>

      <section className="setup-options">
        <h2>打字与纠错</h2>
        <div className="setup-group">
          <PanelSurface outlined />
          <div className="setup-row">
            <div>
              <h3>输入模式</h3>
              <p>{classic ? "在光标旁显示候选词，按数字或空格选词" : "直接输入字母，按空格将拼音转成中文"}</p>
            </div>
            <Tabs value={inputMode ?? ""} activationMode="manual" onValueChange={value => {
              const popup = value === "preedit_popup";
              void update({ input_mode: popup ? "preedit_popup" : "stream_replace" },
                popup ? "已切换为传统弹窗" : "已切换为流式替换");
            }}>
              <TabsList className="setup-segment mode-options" aria-label="输入模式">
                <PanelSurface />
                <TabsTrigger value="stream_replace" disabled={disabled}><PanelSurface outlined />流式替换</TabsTrigger>
                <TabsTrigger value="preedit_popup" disabled={disabled}><PanelSurface outlined />传统弹窗</TabsTrigger>
              </TabsList>
            </Tabs>
          </div>
          <div className="setup-row">
            <div>
              <h3>停顿语境纠错</h3>
              <p>{!status ? "连接服务后可查看纠错设置" : noModel ? "请先选择纠错模型" : correction === "off" ? "已关闭，停顿时不发送纠错请求"
                : correction === "auto_apply" ? "停顿时自动应用纠错建议" : "停顿时显示建议，由你决定是否采纳"}</p>
            </div>
            <Tabs value={status ? correction : ""} activationMode="manual" onValueChange={value => {
              void update(value === "off" ? { semantic_enabled: false } : {
                semantic_enabled: true, semantic_apply_mode: value === "suggest" ? "suggest" : "auto_apply",
              }, "语境纠错策略已更新");
            }}>
              <TabsList className="setup-segment correction-options" aria-label="停顿语境纠错">
                <PanelSurface />
                <TabsTrigger value="suggest" disabled={disabled || !hasModel}><PanelSurface outlined />轻提示</TabsTrigger>
                <TabsTrigger value="auto_apply" disabled={disabled || !hasModel}><PanelSurface outlined />自动回改</TabsTrigger>
                <TabsTrigger value="off" disabled={disabled}><PanelSurface outlined />关闭</TabsTrigger>
              </TabsList>
            </Tabs>
          </div>
          {(correction !== "off" || noModel) && (
            <div className="setup-row model-row">
              <div className="model-heading">
                <h3>纠错模型</h3>
                <button type="button" className="panel-link" onClick={onManageModels}>
                  <PanelSurface />管理模型<ChevronRight size={13} />
                </button>
              </div>
              {models && profiles.length > 0 && (
                <ModelSelect models={models} value={hasModel ? selectedProfile : ""} disabled={disabled || saving}
                  onChange={name => void update({ semantic_profile: name }, "已切换纠错模型")} />
              )}
            </div>
          )}
        </div>
      </section>
      <Shortcuts classic={classic} suggest={correction === "suggest"} />
      <p className="setup-note"><ShieldCheck size={14} />密码框和终端自动直通，无需切换输入法</p>
      {active === "offline" && (remote ? (
        <p className="setup-note"><ShieldCheck size={14} />实时选词仍使用远程模型，可在「AI 模型」中关闭。</p>
      ) : (
        <p className="setup-note"><Mic size={14} />纯离线仅适用于键盘输入。语音识别服务可在「语音输入」中设置。</p>
      ))}
    </div>
  );
}
