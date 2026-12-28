import { useEffect, useRef, useState, type ReactNode } from "react";
import {
  AlignCenterVertical, AlignEndVertical, AlignStartVertical, ArrowDown, ArrowUp, Copy,
  Eye, EyeOff, GripVertical, Layers, Plus, RectangleHorizontal, RotateCcw, SlidersHorizontal, Trash2,
} from "lucide-react";
import { normalizeImage, portableName, type Bundle, type Placement, type Portrait, type Scene } from "./model";
import { IconButton, NumberField, SliderField } from "./EditorControls";
import { clamp, defaultPlacement, place, sceneNames, scenes, toggleScene, visibleIn, type Layer } from "./placement";
import type { editLayers } from "./layers";

function PortraitFields({ portrait, scene, src, onUpdate, onSwap }: {
  portrait: Portrait; scene: Scene; src: string; onUpdate: (next: Portrait) => void; onSwap: () => void;
}) {
  const p = portrait.placements[scene] ?? defaultPlacement;
  const [edge, side] = p.anchor.split("-");
  const patch = (next: Partial<Placement>) => onUpdate(place(portrait, scene, { ...p, ...next }));
  const enabled = portrait.scenes.includes(scene);
  return (
    <div className="te-props te-portrait-props">
      <div className="te-row te-between">
        <button type="button" className="te-btn" onClick={onSwap}>
          <img src={src} alt="" />更换图片
        </button>
        <button
          type="button" className="te-reset" disabled={!enabled} title="重置当前场景的摆放"
          onClick={() => patch(defaultPlacement)}
        ><RotateCcw size={12} />重置摆放</button>
      </div>
      <section role="group" aria-label="显示场景" className="te-membership">
        <div className="te-row te-between">显示场景<span>{portrait.scenes.length} / 5</span></div>
        <div className="te-checks">
          {scenes.map((s, i) => (
            <button
              type="button" key={s} aria-pressed={portrait.scenes.includes(s)} aria-label={sceneNames[s]}
              title={sceneNames[s]} onClick={() => onUpdate(toggleScene(portrait, scene, s))}
            >{["横排", "九宫格", "流式", "语境", "语音"][i]}</button>
          ))}
        </div>
      </section>
      <p className="te-note">
        {enabled ? `正在调整${sceneNames[scene]}，其他场景的位置不变。` :
          portrait.scenes.length ? `勾选${sceneNames[scene]}后，可调整该场景的位置。` : "未勾选场景，立绘不会显示。"}
      </p>
      <fieldset disabled={!enabled} aria-label={sceneNames[scene] + "立绘摆放"}>
        <div className="te-row te-between">
          <div className="te-choice">
            {(["top", "bottom"] as const).map((v, i) =>
              <button
                type="button" key={v} aria-label={i ? "下边缘" : "上边缘"} aria-pressed={edge === v}
                onClick={() => patch({ anchor: `${v}-${side}` as Placement["anchor"], dy: 0 })}
              >{i ? "下方" : "上方"}</button>)}
          </div>
          <div className="te-choice">
            {(["left", "center", "right"] as const).map((v, i) =>
              <IconButton
                key={v} label={["左边缘", "居中", "右边缘"][i]} aria-pressed={side === v}
                icon={[AlignStartVertical, AlignCenterVertical, AlignEndVertical][i]}
                onClick={() => patch({ anchor: `${edge}-${v}` as Placement["anchor"], dx: 0 })}
              />)}
          </div>
        </div>
        <div className="te-offsets">
          <NumberField label="横向偏移" axis="X" min={-350} max={350} value={p.dx} onChange={dx => patch({ dx })} />
          <NumberField label="纵向偏移" axis="Y" min={-350} max={350} value={p.dy} onChange={dy => patch({ dy })} />
        </div>
        <div className="te-property">
          <SliderField label="宽度" min={24} max={192} value={p.width} onChange={width => patch({ width })} />
        </div>
        <div className="te-property">
          <SliderField label="不透明度" min={0} max={100} unit="%" value={Math.round(p.opacity * 100)}
            onChange={opacity => patch({ opacity: opacity / 100 })} />
        </div>
      </fieldset>
    </div>
  );
}

interface Props {
  files: Bundle["files"];
  scene: Scene;
  selected: Layer;
  controls: ReturnType<typeof editLayers>;
  onSelect: (id: Layer) => void;
  children: ReactNode;
  disabled: boolean;
  loading: boolean;
  setLoading: (loading: boolean) => void;
}

export function LayerPanel({ files, scene, selected, controls, onSelect, children, disabled, loading, setLoading }: Props) {
  const { current, layers, index, full, update, reorder, remove, copy, insert } = controls;
  const list = useRef<HTMLDivElement>(null);
  const imageInput = useRef<HTMLInputElement>(null);
  const replace = useRef(false);
  const [error, setError] = useState("");

  function chooseImage(swap: boolean) {
    replace.current = swap;
    setError("");
    imageInput.current?.click();
  }

  async function loadImage(file: File) {
    setError("");
    setLoading(true);
    try {
      if (!/\.(png|jpe?g|webp)$/i.test(file.name)) throw new Error("请选择静态 PNG、JPG 或 WebP 图片");
      const src = await normalizeImage(file);
      const stem = file.name.replace(/\.[^.]+$/, "").replace(/[^\w-]+/g, "").slice(0, 40);
      if (imageInput.current) insert(src, portableName(stem) ? stem : "portrait", replace.current);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }

  const [sort, setSort] = useState<{ pointer: number; from: number; to: number }>();
  useEffect(() => {
    const el = list.current!;
    const row = el.children[index] as HTMLElement;
    if (row.offsetTop < el.scrollTop) el.scrollTop = row.offsetTop;
    if (row.offsetTop + row.offsetHeight > el.scrollTop + el.clientHeight) {
      el.scrollTop = row.offsetTop + row.offsetHeight - el.clientHeight;
    }
  }, [index, selected]);

  const label = (p: Portrait) => {
    const name = p.asset.slice("assets/".length);
    const n = layers.filter(l => "asset" in l && l.asset === p.asset && l.id < p.id).length;
    return n > 0 ? `${name} ${n + 1}` : name;
  };

  return (
    <aside className="te-inspector" inert={disabled}>
      <input type="file" ref={imageInput} hidden aria-label="选择本地图片" accept="image/png,image/jpeg,image/webp"
        onChange={event => {
          const file = event.currentTarget.files?.[0];
          event.currentTarget.value = "";
          if (file) void loadImage(file);
        }}
      />
      <div className="te-layer-header te-row">
        <Layers size={15} /><b>图层</b>
        <button
          type="button" className="te-btn" disabled={full} title={full ? "每个主题最多添加 8 张立绘" : "选择静态 PNG、JPG 或 WebP 图片，最大 2048 × 2048"}
          onClick={() => chooseImage(false)}
        ><Plus size={14} />添加立绘</button>
      </div>
      {error && <span className="te-image-error" role="alert">{error}</span>}
      {loading && <span role="status" className="te-note">正在读取图片…</span>}
      <div
        ref={list} className="te-layers" onKeyDown={event => { if (event.key === "Escape") setSort(undefined); }}
        onPointerMove={event => {
          if (sort?.pointer !== event.pointerId) return;
          const el = event.currentTarget;
          const y = event.clientY - el.getBoundingClientRect().top;
          if (y < 12) el.scrollTop -= 10;
          if (y > el.clientHeight - 12) el.scrollTop += 10;
          const to = clamp(Math.floor((y + el.scrollTop) / el.children[0].clientHeight), 0, layers.length - 1);
          setSort({ ...sort, to });
        }}
        onPointerUp={event => {
          if (sort?.pointer !== event.pointerId) return;
          reorder(sort.from, sort.to);
          setSort(undefined);
        }}
        onLostPointerCapture={() => setSort(undefined)} onPointerCancel={() => setSort(undefined)}
      >
        {layers.map((layer, i) => {
          const p = layer.id === "bar" ? null : layer;
          return (
            <div
              key={layer.id} className="te-layer" data-layer={layer.id} data-picked={selected === layer.id}
              data-dim={p && !visibleIn(p, scene)}
              data-drop={sort?.to === i && sort.from !== i ? (sort.from > i ? "before" : "after") : undefined}
            >
              <span
                className="te-grip" title="拖动调整层级" tabIndex={-1}
                onPointerDown={event => {
                  if (event.button !== 0) return;
                  event.currentTarget.focus({ preventScroll: true });
                  event.currentTarget.setPointerCapture(event.pointerId);
                  setSort({ pointer: event.pointerId, from: i, to: i });
                }}
              ><GripVertical size={15} /></span>
              <button type="button" className="te-layer-name" onClick={() => onSelect(layer.id)}>
                {p ? <img alt="" src={files[p.asset]} /> : <RectangleHorizontal size={18} />}
                <span>{p ? label(p) : sceneNames[scene] + " · 样式"}</span>
              </button>
              {p ?
                <IconButton
                  label={p.visible ? "隐藏立绘" : "显示立绘"} icon={p.visible ? Eye : EyeOff} size={14}
                  onClick={() => update({ ...p, visible: !p.visible })}
                /> :
                <IconButton label="本场景设置" icon={SlidersHorizontal} size={14} onClick={() => onSelect("bar")} />}
            </div>
          );
        })}
      </div>
      <div className="te-item-header te-row">
        <b>{current ? label(current) : sceneNames[scene]}</b>
        <IconButton label="上移一层" icon={ArrowUp} disabled={index === 0} onClick={() => reorder(index, index - 1)} />
        <IconButton label="下移一层" icon={ArrowDown} disabled={index === layers.length - 1} onClick={() => reorder(index, index + 1)} />
        {current && <>
          <IconButton label="复制立绘" icon={Copy} disabled={full} onClick={copy} />
          <IconButton label="移除立绘" icon={Trash2} className="te-remove" onClick={remove} />
        </>}
      </div>
      {current ?
        <PortraitFields
          key={current.id + scene} portrait={current} scene={scene} src={files[current.asset]}
          onUpdate={update} onSwap={() => chooseImage(true)}
        /> : children}
    </aside>
  );
}
