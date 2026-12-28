import { useMemo, useRef, useState, type PointerEvent } from "react";
import * as Select from "@radix-ui/react-select";
import { Check, ChevronDown, Eye, EyeOff, Maximize, Moon, MousePointer2, Move, Sun, TriangleAlert } from "lucide-react";
import { IconButton } from "./EditorControls";
import { useSampleBar, useSize } from "./SampleBar";
import { imageSize, resolveStyle, type Bundle, type Portrait, type Scene } from "./model";
import {
  bounds, clamp, move, overlaps, place, resize, sceneNames, scenes, visibleIn,
  type Corner, type Layer, type Point, type Rect, type Size,
} from "./placement";

interface Camera extends Point { zoom: number }
interface Gesture {
  pointer: number;
  start: Point;
  camera: Camera;
  target?: { portrait: Portrait; rect: Rect; corner?: Corner };
}

function fit(view: Size, panel: Size, items: Rect[]): Camera {
  const x = Math.min(...items.map(r => r.x)), y = Math.min(...items.map(r => r.y));
  const right = Math.max(...items.map(r => r.x + r.width));
  const bottom = Math.max(...items.map(r => r.y + r.height));
  const m = 16;
  const w = Math.max(1, view.width - m * 2), h = Math.max(1, view.height - m * 2);
  const zoom = Math.min(1, w / (right - x || 1), h / (bottom - y || 1));
  return {
    zoom,
    x: clamp((view.width - panel.width * zoom) / 2, m - x * zoom, m + w - right * zoom),
    y: clamp(view.height * 0.55 - panel.height * zoom / 2, m - y * zoom, m + h - bottom * zoom),
  };
}

interface Props {
  value: Bundle;
  scene: Scene;
  selected: Layer;
  onScene: (scene: Scene) => void;
  onSelect: (id: Layer) => void;
  preview: boolean;
  timer: string;
  hidden: boolean;
  onMove: (layer?: Portrait) => void;
  onCommit: (layer: Portrait) => void;
}

export function ThemeCanvas({
  value: { doc, files }, scene, onScene, selected, onSelect, preview, timer, hidden, onMove, onCommit,
}: Props) {
  const [light, setLight] = useState(() => document.documentElement.dataset.theme !== "dark");
  const [examples, setExamples] = useState<Partial<Record<Scene, boolean>>>({});
  const [manual, setManual] = useState<Camera>();
  const [drag, setDrag] = useState<Gesture>();
  const [guides, setGuides] = useState<{ x?: number; y?: number }>({});
  const last = useRef<Portrait>(undefined);
  const { ref, size } = useSize();
  const theme = useMemo(() => resolveStyle(doc, scene), [doc.base, doc.styles, scene]);
  const long = !!examples[scene];
  const { panel, bar, outer, error } = useSampleBar({ theme, scene, long, layout: doc.layout });
  const items = doc.portraits.filter(p => visibleIn(p, scene)).map(portrait => {
    const src = files[portrait.asset];
    const natural = imageSize(src);
    const placement = portrait.placements[scene]!;
    const rect = bounds(panel, natural.height / natural.width, placement);
    return { portrait, src, rect, placement };
  });
  const active = items.find(item => item.portrait.id === selected);
  const selection = selected === "bar" ? { x: 0, y: 0, ...panel } : active?.rect;
  const overlap = items.some(item => item.portrait.z > 0 && item.placement.opacity > 0 && overlaps(panel, item.rect));
  const auto = fit(size, panel, [outer, ...items.map(i => i.rect)]);
  // Freeze the coordinate system until release. Otherwise the art moving
  // outside the fitted area would change the scale used to read the pointer.
  const camera = drag?.target ? drag.camera : manual ?? auto;
  const { x, y, zoom } = camera;

  function start(event: PointerEvent<HTMLDivElement>) {
    if (event.button !== 0 || drag) return;
    const el = event.target as HTMLElement;
    const corner = el.dataset.handle as Corner | undefined;
    const id = el.dataset.portrait;
    const item = corner || el.closest(".te-pull") ? active : items.find(i => String(i.portrait.id) === id);
    event.preventDefault();
    event.currentTarget.focus({ preventScroll: true });
    if (!preview && !item && el.closest(".te-bar")) {
      onSelect("bar");
      return;
    }
    event.currentTarget.setPointerCapture(event.pointerId);
    last.current = undefined;
    const target = item && !preview ? { portrait: item.portrait, rect: item.rect, corner } : undefined;
    if (target) onSelect(target.portrait.id);
    setDrag({ pointer: event.pointerId, start: { x: event.clientX, y: event.clientY }, camera, target });
  }

  function track(event: PointerEvent<HTMLDivElement>) {
    if (!drag || drag.pointer !== event.pointerId) return;
    const dx = event.clientX - drag.start.x, dy = event.clientY - drag.start.y;
    if (!drag.target) {
      if (dx || dy) setManual({ ...drag.camera, x: drag.camera.x + dx, y: drag.camera.y + dy });
      return;
    }
    const { portrait, rect, corner } = drag.target;
    const delta = { x: dx / zoom, y: dy / zoom };
    const origin = portrait.placements[scene]!;
    const next = corner
      ? { placement: resize(panel, rect, origin, delta, corner), guideX: undefined, guideY: undefined }
      : move(panel, rect, origin, delta, event.altKey ? 0 : 6 / zoom);
    setGuides({ x: next.guideX, y: next.guideY });
    last.current = place(portrait, scene, next.placement);
    onMove(last.current);
  }

  function finish(cancel: boolean) {
    if (!drag) return;
    if (cancel && !drag.target) setManual(drag.camera);
    if (!cancel && last.current) onCommit(last.current);
    last.current = undefined;
    onMove();
    setDrag(undefined);
    setGuides({});
    if (ref.current?.hasPointerCapture(drag.pointer)) ref.current.releasePointerCapture(drag.pointer);
  }

  const samples = scene === "bar" ? ["短条", "长条"] : scene === "voice" ? ["录音", "确认"] : [];
  const message = error ? "原生预览失败，当前为近似样式" : timer ||
    (preview ? "预览中" : overlap ? "前景立绘可能遮挡文字" :
      selected === "bar" ? "选择立绘可调整位置" :
        active ? "拖动定位，拖动四角缩放" : "所选立绘在此场景不可见");
  const Notice = error || overlap && !preview ? TriangleAlert :
    preview ? Eye : selected === "bar" ? MousePointer2 : active ? Move : EyeOff;
  const position = selection && {
    left: x + selection.x * zoom, top: y + selection.y * zoom,
    width: selection.width * zoom, height: selection.height * zoom,
  };

  return (
    <div className="te-canvas theme-backdrop" data-capsule-stage="true" data-light={light} data-preview={preview}>
      <div className="te-scene te-row">
        {/* Keep the chooser in the webview. A native GTK selector can retain
            the pointer grab for the first drag after choosing a scene. */}
        <Select.Root value={scene} onValueChange={value => {
          onScene(value as Scene);
          setManual(undefined);
        }}>
          <Select.Trigger className="te-glass te-choose-scene" aria-label="预览场景">
            <Select.Value /><ChevronDown size={13} />
          </Select.Trigger>
          <Select.Portal>
            <Select.Content position="popper" sideOffset={5} align="start" className="te-scene-menu">
              <Select.Viewport>
                {scenes.map(s => (
                  <Select.Item key={s} value={s}>
                    <Select.ItemText>{sceneNames[s]}</Select.ItemText>
                    <Select.ItemIndicator><Check size={13} /></Select.ItemIndicator>
                  </Select.Item>
                ))}
              </Select.Viewport>
            </Select.Content>
          </Select.Portal>
        </Select.Root>
        {samples.length > 0 && (
          <div className="te-glass">
            {samples.map((sample, i) => (
              <button key={i} type="button" aria-pressed={long === !!i} onClick={() => {
                setExamples({ ...examples, [scene]: !!i });
                setManual(undefined);
              }}>{sample}</button>
            ))}
          </div>
        )}
        <IconButton icon={light ? Moon : Sun} label="切换预览背景" className="te-glass" onClick={() => setLight(!light)} />
      </div>
      <div
        ref={ref} tabIndex={0} data-testid="theme-work" className="te-work" aria-label="组件编辑区，方向键微调"
        data-dragging={!!drag}
        onPointerDown={start} onPointerMove={track}
        onPointerUp={event => { if (drag?.pointer === event.pointerId) finish(false); }}
        onLostPointerCapture={event => { if (drag?.pointer === event.pointerId) finish(true); }}
        onPointerCancel={() => finish(true)}
        onKeyDown={event => {
          if (!drag) return;
          event.stopPropagation();
          if (event.key === "Escape") finish(true);
        }}
      >
        <div
          className="te-world" style={{ left: x, top: y, transform: `scale(${zoom})`, visibility: hidden ? "hidden" : "visible" }}
        >
          {bar}
          {items.map(({ portrait, src, rect, placement }) => (
            <img
              key={portrait.id} data-portrait={portrait.id} alt="" draggable={false} src={src}
              style={{
                left: rect.x, top: rect.y, width: rect.width, height: rect.height,
                opacity: placement.opacity, zIndex: portrait.z,
              }}
            />
          ))}
        </div>
        {!preview && !hidden && position && (
          <div className="te-selection" data-bar={selected === "bar"} style={{
            ...position, borderRadius: selected === "bar" ? theme.border_radius * zoom : 0,
          }}>
            {active && <>
              {(["nw", "ne", "sw", "se"] as const).map(corner =>
                <i key={corner} data-handle={corner} title="拖动等比缩放" />)}
              {active.portrait.z < 0 && overlaps(panel, active.rect) &&
                <span className="te-pull" title="拖动后景立绘"><Move size={13} /></span>}
              {drag?.target && <span className="te-readout" data-below={position.top < 32}>
                {drag.target.corner ? `${Math.round(active.rect.width)} × ${Math.round(active.rect.height)} px` :
                  `X ${active.placement.dx}　Y ${active.placement.dy}`}
              </span>}
            </>}
          </div>
        )}
        {guides.x !== undefined && <i className="te-guide-x" style={{ left: x + guides.x * zoom }} />}
        {guides.y !== undefined && <i className="te-guide-y" style={{ top: y + guides.y * zoom }} />}
      </div>
      <div className="te-status te-row">
        <div className="te-tip" title={error || message} role="status"><Notice size={14} /><span>{message}</span></div>
        <div className="te-row te-zoom">
          <button
            type="button" title="原始大小，可拖动画布平移" aria-label="原始大小"
            onClick={() => setManual({ zoom: 1, x: (size.width - panel.width) / 2, y: (size.height - panel.height) / 2 })}
          >{Math.round(zoom * 100)}%</button>
          <IconButton label="适应画布" icon={Maximize} size={13} onClick={() => setManual(undefined)} />
        </div>
      </div>
    </div>
  );
}
