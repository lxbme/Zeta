import { useEffect, useRef, useState } from "react";
import { ArrowLeft, Eye, PencilLine, Redo2, Save, Undo2 } from "lucide-react";
import type { ThemeConfig } from "../types";
import { IconButton } from "./EditorControls";
import { LayerPanel } from "./LayerPanel";
import { StylePanel } from "./StylePanel";
import { ThemeCanvas } from "./ThemeCanvas";
import { editLayers } from "./layers";
import { resolveStyle, type Bundle, type Portrait, type Scene, type ThemeDocument } from "./model";
import { offset, place, visibleIn, type Layer } from "./placement";
import "./editor.css";

interface Props {
  value: Bundle;
  onChange: (next: Bundle) => void;
  onBack: () => void;
  onSave: () => void;
  onApply: () => void;
  dirty: boolean;
  busy: boolean;
  presets: Record<string, ThemeConfig>;
}

interface Snapshot { value: Bundle; scene: Scene; selected: Layer }

export function ThemeEditor({ value, onChange, onBack, onSave, onApply, dirty, busy, presets }: Props) {
  const root = useRef<HTMLDivElement>(null);
  const [scene, setScene] = useState<Scene>("bar");
  const [selected, setSelected] = useState<Layer>("bar");
  const [preview, setPreview] = useState(false);
  const [timing, setTiming] = useState<{ delay: number }>();
  const [hidden, setHidden] = useState(false);
  const [moving, setMoving] = useState<Portrait>();
  const [loadingImage, setLoadingImage] = useState(false);
  const history = useRef<{ undo: Snapshot[]; redo: Snapshot[] }>({ undo: [], redo: [] });
  const editing = useRef<{ field: HTMLInputElement; changed: boolean }>(undefined);
  const { doc, files } = value;
  const { undo, redo } = history.current;

  function commit(next: Bundle, select = selected) {
    if (next.files === files && JSON.stringify(next.doc) === JSON.stringify(doc)) return;
    // A continuous text, color or slider edit is a single undo step. Pointer
    // drags stay local until release, so Esc can cancel without touching history.
    if (!editing.current?.changed) {
      undo.push({ value, selected, scene });
      if (undo.length > 60) undo.shift();
    }
    if (editing.current) editing.current.changed = true;
    redo.length = 0;
    setSelected(select);
    setTiming(undefined);
    onChange(next);
  }

  function restore(forward: boolean) {
    const previous = (forward ? redo : undo).pop();
    if (!previous) return;
    (forward ? undo : redo).push({ value, selected, scene });
    editing.current = undefined;
    setSelected(previous.selected);
    setScene(previous.scene);
    setTiming(undefined);
    onChange(previous.value);
  }

  function time(target: "stream" | "semantic") {
    const style = resolveStyle(doc, target);
    setScene(target);
    setTiming({ delay: target === "semantic" ? style.semantic_hint_timeout_ms : style.hint_timeout_ms });
  }

  useEffect(() => {
    setHidden(false);
    if (!timing?.delay) return;
    const hide = window.setTimeout(() => setHidden(true), timing.delay);
    const end = window.setTimeout(() => setTiming(undefined), timing.delay + 900);
    return () => { clearTimeout(hide); clearTimeout(end); };
  }, [timing]);

  const changeDoc = (doc: ThemeDocument) => commit({ doc, files });
  const view = moving ? {
    files, doc: { ...doc, portraits: doc.portraits.map(p => p.id === moving.id ? moving : p) },
  } : value;
  const controls = editLayers(view, scene, selected, commit);
  const { current, index, update, reorder, remove } = controls;
  const validName = !!doc.name.trim();

  useEffect(() => {
    function shortcut(event: KeyboardEvent) {
      const target = event.target;
      if (busy || loadingImage || moving || !(target instanceof HTMLElement) || event.isComposing || event.defaultPrevented ||
          (target !== document.body && !root.current?.contains(target)) || document.querySelector("dialog[open]")) return;
      const key = event.key.toLowerCase();
      const command = event.ctrlKey || event.metaKey;
      if (key === "escape") {
        setPreview(false);
        setTiming(undefined);
      } else if (command && key === "s") {
        event.preventDefault();
        if (dirty && validName) onSave();
      } else if (preview || target.closest("input, select, [role=combobox], [contenteditable]")) return;
      else if (command && (key === "z" || key === "y")) {
        event.preventDefault();
        restore(event.shiftKey || key === "y");
      } else if (event.altKey && (key === "arrowup" || key === "arrowdown")) {
        event.preventDefault();
        reorder(index, index + (key === "arrowup" ? -1 : 1));
      } else if (current && key === "delete") {
        event.preventDefault();
        remove();
      } else if (current && visibleIn(current, scene) && key.startsWith("arrow")) {
        event.preventDefault();
        const p = current.placements[scene]!;
        const step = event.shiftKey ? 10 : 1;
        update(place(current, scene, {
          ...p, dx: offset(p.dx + (key === "arrowleft" ? -step : key === "arrowright" ? step : 0)),
          dy: offset(p.dy + (key === "arrowup" ? -step : key === "arrowdown" ? step : 0)),
        }));
      }
    }
    window.addEventListener("keydown", shortcut);
    return () => window.removeEventListener("keydown", shortcut);
  });

  const timer = !timing ? "" : hidden ? "提示已自动收起" :
    timing.delay ? `正在预览 · ${timing.delay} ms` : "持续显示，按 Esc 结束";

  return (
    <div
      ref={root} className="te-editor" data-testid="theme-editor" inert={busy || loadingImage}
      onPointerDownCapture={() => { editing.current = undefined; }}
      onChangeCapture={event => {
        // A track click can change the range before focus moves to it.
        const field = event.target;
        if (field instanceof HTMLInputElement && field.type !== "file" && editing.current?.field !== field) {
          editing.current = { field, changed: false };
        }
      }}
      onBlurCapture={event => { if (editing.current?.field === event.target) editing.current = undefined; }}
    >
      <header className="te-header te-row">
        <IconButton icon={ArrowLeft} label="返回主题库" size={17} onClick={onBack} />
        <label className="te-name">
          <input
            type="text" aria-label="主题名称" value={doc.name} disabled={preview}
            aria-invalid={!validName} placeholder="请输入主题名称"
            onKeyDown={event => { if (event.key === "Enter") event.currentTarget.blur(); }}
            onChange={event => changeDoc({ ...doc, name: event.currentTarget.value })}
          />
          {dirty && <span>未保存</span>}
        </label>
        <IconButton icon={Undo2} label="撤销" title="撤销 Ctrl+Z" disabled={!undo.length || preview} onClick={() => restore(false)} />
        <IconButton icon={Redo2} label="重做" title="重做 Ctrl+Shift+Z" disabled={!redo.length || preview} onClick={() => restore(true)} />
        <span className="te-divider" />
        <button type="button" className="te-btn" aria-pressed={preview} onClick={() => { setTiming(undefined); setPreview(!preview); }}>
          {preview ? <PencilLine size={14} /> : <Eye size={15} />}{preview ? "编辑" : "预览"}
        </button>
        <button type="button" className="te-btn" disabled={!dirty || !validName} onClick={onSave}>
          <Save size={14} />保存
        </button>
        <button type="button" className="te-btn te-primary" disabled={!validName} title="保存并应用主题" onClick={onApply}>应用</button>
      </header>
      <div className="te-layout">
        <ThemeCanvas
          value={view} scene={scene} selected={selected} onSelect={setSelected}
          onScene={s => { setScene(s); setTiming(undefined); }}
          preview={preview} timer={timer} hidden={hidden}
          onMove={setMoving} onCommit={update}
        />
        <LayerPanel
          files={files} scene={scene} selected={selected} controls={controls} onSelect={setSelected} disabled={preview}
          loading={loadingImage} setLoading={setLoadingImage}
        >
          <StylePanel doc={doc} scene={scene} presets={presets} onChange={changeDoc} onTime={time} />
        </LayerPanel>
      </div>
    </div>
  );
}
