import { useMemo, useState, type ReactNode } from "react";
import { Play, RotateCcw } from "lucide-react";
import type { ThemeConfig } from "../types";
import { presetNames, resolveStyle, type Scene, type ThemeDocument } from "./model";
import { ColorField, IconButton, SliderField } from "./EditorControls";
import { LayoutDialog } from "./SampleBar";
import { sceneNames, scenes } from "./placement";

const dimensions = [
  ["font_size", "候选字号", 10, 18, 0.5, "pt"],
  ["border_radius", "胶囊圆角", 0, 20, 1, "px"],
  ["padding_x", "水平内边距", 4, 22, 1, "px"],
  ["padding_y", "垂直内边距", 3, 14, 0.5, "px"],
  ["item_gap", "候选间距", 4, 20, 1, "px"],
] as const;

const colors = [
  ["background", "胶囊背景色"],
  ["border_color", "描边边框色"],
  ["text_color", "主文本色"],
  ["muted_color", "次级提示色"],
  ["accent_color", "高亮主题色"],
  ["accent_text_color", "高亮反白色"],
  ["semantic_accent_color", "语境建议色"],
  ["keycap_bg", "键帽填充色"],
] as const;

const timeouts = [
  ["hint_timeout_ms", "流式提示停留", 1000, 8000, 200, "stream"],
  ["semantic_hint_timeout_ms", "语境建议停留", 2000, 12000, 500, "semantic"],
] as const;

function appliesTo(field: keyof ThemeConfig, scene: Scene) {
  if (field === "hint_timeout_ms") return scene === "stream";
  if (field === "accent_color") return scene !== "semantic";
  if (field === "accent_text_color") return scene === "bar" || scene === "grid";
  if (field === "semantic_hint_timeout_ms" || field === "semantic_accent_color") return scene === "semantic";
  if (field === "keycap_bg" || field === "keycap_border") return scene !== "bar" && scene !== "grid";
  if (field === "privacy_accent_color") return false;
  return true;
}

interface Props {
  doc: ThemeDocument;
  scene: Scene;
  presets: Record<string, ThemeConfig>;
  onChange: (doc: ThemeDocument) => void;
  onTime: (scene: "stream" | "semantic") => void;
}

export function StylePanel({ doc, scene, presets, onChange, onTime }: Props) {
  const [base, setBase] = useState(false);
  const [tab, setTab] = useState("排版");
  const [upgrade, setUpgrade] = useState(false);
  const [font, setFont] = useState<string>();
  const theme = useMemo(() => resolveStyle(doc, scene), [doc.styles, doc.base, scene]);
  const value = base ? doc.base : theme;
  const overrides = doc.styles[scene] ?? {};
  const legacy = doc.layout === "legacy";
  const canEdit = (key: keyof ThemeConfig) => base || appliesTo(key, scene);
  const spacing = (key: string) => ["padding_x", "padding_y", "item_gap"].includes(key);

  const replaceScene = (style: Partial<ThemeConfig>) => {
    const styles = { ...doc.styles };
    if (Object.keys(style).length) styles[scene] = style;
    else delete styles[scene];
    onChange({ ...doc, styles });
  };
  const patch = (next: Partial<ThemeConfig>) => {
    if (base) onChange({ ...doc, base: { ...doc.base, ...next } });
    else replaceScene({ ...overrides, ...next });
  };
  const change = <K extends keyof ThemeConfig>(key: K, next: ThemeConfig[K]) => {
    if (value[key] !== next) patch({ [key]: next });
  };
  const reset = (key: keyof ThemeConfig) => {
    const next = { ...overrides };
    delete next[key];
    replaceScene(next);
  };
  const row = (key: keyof ThemeConfig, label: string, contents: ReactNode) => {
    const affected = scenes.filter(s => appliesTo(key, s) && doc.styles[s]?.[key] === undefined);
    return (
      <div className="te-property" key={key}>
        {contents}
        {base ?
          <span
            title={`继承此项的场景 · ${affected.map(s => sceneNames[s]).join("、") || "无"}`}
            className="te-count"
          >{affected.length}</span> :
          overrides[key] !== undefined ?
            <IconButton label={`还原${label}`} icon={RotateCcw} size={12} onClick={() => reset(key)} /> :
            <span className="te-count" />}
      </div>
    );
  };
  const toggle = (key: "shadow" | "show_shortcut_hints", label: string) =>
    row(key, label, <>
      <span>{label}</span>
      <button
        type="button" className="te-switch" role="switch" aria-checked={value[key]} aria-label={label}
        onClick={() => change(key, !value[key])}
      ><i /></button>
    </>);

  // Changing a visual preset must never change picker behavior, timeouts, or
  // trigger a legacy layout migration. Inherited values remain sparse.
  const visualFields = (Object.keys(value) as (keyof ThemeConfig)[]).filter(key =>
    canEdit(key) && !["tab_picker_layout", "show_shortcut_hints", "hint_timeout_ms", "semantic_hint_timeout_ms"].includes(key)
      && !(legacy && spacing(key)));
  const preset = visualFields.every(key => presets[value.preset]?.[key] === value[key]) ? value.preset : "";
  const setPreset = (name: string) => {
    const target = presets[name];
    if (target) patch(Object.fromEntries(visualFields.map(key => [key, target[key]])));
  };

  return (
    <>
      <div className="te-scope te-choice">
        <button type="button" aria-pressed={!base} onClick={() => setBase(false)}>当前场景</button>
        <button type="button" aria-pressed={base} onClick={() => setBase(true)}>基础样式</button>
      </div>
      <div className="te-tabs">
        {["排版", "配色", "提示"].map(name => (
          <button type="button" key={name} aria-pressed={tab === name} onClick={() => setTab(name)}>{name}</button>
        ))}
        {!base && <IconButton
          label="重置本场景" icon={RotateCcw} size={14} disabled={!Object.keys(overrides).length}
          onClick={() => replaceScene({})}
        />}
      </div>
      <div className="te-props" key={scene + base + tab}>
        {base && <p className="te-note">右侧数字为继承该项的场景数。</p>}
        {tab === "排版" && <>
          {row("font_family", "字体栈", <>
            <span>字体栈</span>
            <input
              type="text" className="te-font" aria-label="字体栈" value={font ?? value.font_family}
              title="按顺序使用系统已安装的字体" onBlur={() => setFont(undefined)}
              onChange={event => {
                const next = event.currentTarget.value;
                setFont(next);
                if (next.trim()) change("font_family", next);
              }}
            />
          </>)}
          {legacy && (
            <div className="te-upgrade">
              <span>调整间距前需升级排版</span>
              <button className="te-btn" type="button" onClick={() => setUpgrade(true)}>升级排版</button>
            </div>
          )}
          {dimensions.map(([key, label, min, max, step, unit]) => row(key, label,
            <SliderField
              label={label} min={min} max={max} step={step} unit={unit} disabled={legacy && spacing(key)}
              value={value[key]} onChange={next => change(key, next)}
            />))}
          {toggle("shadow", "胶囊阴影")}
        </>}
        {tab === "配色" && <>
          {row("preset", "配色预设", <>
            <span>配色预设</span>
            <select aria-label="配色预设" value={preset} onChange={event => setPreset(event.currentTarget.value)}>
              <option value="" disabled>自定义</option>
              {Object.keys(presets).map(id => <option key={id} value={id}>{presetNames[id] ?? id}</option>)}
            </select>
          </>)}
          {colors.filter(([key]) => canEdit(key)).map(([key, label]) =>
            row(key, label, <ColorField label={label} value={value[key]} onChange={next => change(key, next)} />))}
        </>}
        {tab === "提示" && <>
          <div className="te-property">
            <span>Tab 布局 · 全局</span>
            <div className="te-choice" role="group" aria-label="Tab 选词布局">
              {(["bar", "grid"] as const).map(name => (
                <button
                  type="button" key={name} aria-pressed={doc.base.tab_picker_layout === name}
                  onClick={() => onChange({ ...doc, base: { ...doc.base, tab_picker_layout: name } })}
                >{name === "grid" ? "九宫格" : "横排"}</button>
              ))}
            </div>
          </div>
          {toggle("show_shortcut_hints", "快捷键提示")}
          {timeouts.filter(([key]) => canEdit(key)).map(([key, label, min, max, step]) =>
            row(key, label, <SliderField
              label={label} min={min} max={max} step={step} unit="ms"
              value={value[key]} onChange={next => change(key, next)}
            />))}
          <div className="te-row te-timers">
            {timeouts.map(([key, , , , , target]) => (
              <button key={key} type="button" className="te-btn" onClick={() => onTime(target)}>
                <Play size={12} />{sceneNames[target]}
              </button>
            ))}
          </div>
          <p className="te-note">Tab 布局决定选词时打开的候选条。点击上方播放按钮可预览提示时长，0 表示持续显示。</p>
        </>}
      </div>
      {upgrade && <LayoutDialog
        scene={scene} theme={theme} onClose={() => setUpgrade(false)}
        onUpgrade={() => { setUpgrade(false); onChange({ ...doc, layout: "v1" }); }}
      />}
    </>
  );
}
