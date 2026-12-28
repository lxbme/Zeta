import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import { ArrowRight, Check, ChevronLeft, ChevronRight, Sparkles } from "lucide-react";
import type { ThemeConfig } from "../types";
import { previewBar, type Preview, type Scene, type ThemeDocument } from "./model";
import { clamp, sceneNames, type Size } from "./placement";

export function useSize() {
  const ref = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState<Size>({ width: 0, height: 0 });
  useLayoutEffect(() => {
    const el = ref.current!;
    const measure = () => setSize({ width: el.offsetWidth, height: el.offsetHeight });
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  return { ref, size };
}

interface Sample {
  theme: ThemeConfig;
  scene: Scene;
  layout: ThemeDocument["layout"];
  long: boolean;
}

// The web build has no native renderer. Keep a single measurable panel for the
// same five scenes, including the two missing from the old settings preview.
function BrowserSample({ theme, layout, scene, long }: Sample) {
  const grid = scene === "grid";
  const legacyInset = clamp(theme.padding_y, 3.5, 6);
  const padX = layout === "legacy" ? legacyInset : theme.padding_x;
  const padY = layout === "legacy" ? legacyInset : theme.padding_y;
  const gap = layout === "legacy" ? (grid || scene === "bar" ? 3 : clamp(theme.item_gap, 5, 12)) : theme.item_gap;
  const style: CSSProperties = {
    display: grid ? "inline-grid" : "inline-flex",
    gridTemplateColumns: grid ? "repeat(3, 1fr)" : undefined,
    position: "relative", alignItems: "center", gap,
    fontFamily: theme.font_family, fontSize: theme.font_size + "pt",
    color: theme.text_color, background: theme.background, padding: `${padY}px ${padX}px`,
    border: `${theme.border_width}px solid ${theme.border_color}`,
    boxShadow: theme.shadow ? "0 6px 18px #0003" : "none", borderRadius: theme.border_radius,
  };
  const highlight: CSSProperties = {
    color: theme.accent_text_color, background: theme.accent_color,
    borderRadius: Math.max(0, theme.border_radius - padY),
  };
  const keycap = (name: string) => theme.show_shortcut_hints && (
    <kbd style={{
      background: theme.keycap_bg, border: `1px solid ${theme.keycap_border}`,
      fontSize: theme.badge_font_size + "pt", borderRadius: 5, padding: "0 5px",
    }}>{name}</kbd>
  );
  const words = ["月光", "月亮", "月色", "月台", "月球", "月夜", "月影", "月饼", "月末"];
  const pager = { color: theme.muted_color, fontSize: theme.badge_font_size + "pt" };
  return (
    <div className="te-sample" style={style}>
      {(scene === "bar" || grid) && <>
        {words.slice(0, grid ? 9 : long ? 7 : 3).map((word, index) => (
          <span key={word} style={index === 0 ? highlight : undefined}>
            <small style={{ ...pager, color: index ? theme.muted_color : "inherit" }}>{index + 1}</small>
            {word}
          </span>
        ))}
        {grid
          ? <div className="te-dots" style={pager}><b style={{ color: theme.accent_color }}>●</b> ● ●</div>
          : <div className="te-row" style={pager}><ChevronLeft size={13} />1/3<ChevronRight size={13} /></div>}
      </>}
      {scene === "stream" && <>
        <span style={{
          ...highlight, color: theme.accent_color, background: theme.accent_color.slice(0, 7) + "28",
        }}>月光</span>{keycap("Tab")}月亮{keycap("Alt ⌫")}
      </>}
      {scene === "semantic" && <>
        <Sparkles size={17} color={theme.semantic_accent_color} />
        <s style={{ color: theme.muted_color }}>无赶方案</s>
        <ArrowRight size={15} color={theme.semantic_accent_color} />
        <span style={{ color: theme.semantic_accent_color }}>无感方案</span>{keycap("Alt ↵")}
      </>}
      {scene === "voice" && long && <>
        <Check size={16} color={theme.accent_color} />插入{keycap("Alt ↵")}
      </>}
      {scene === "voice" && !long && <>
        <span className="te-wave">
          {[7, 12, 17, 9, 5, 10, 16, 23, 15, 7, 11, 18, 11, 6, 9].map((height, i) =>
            <i key={i} style={{ height, background: theme.accent_color }} />)}
        </span>
        00:12<span style={pager}>本机</span>
      </>}
    </div>
  );
}

export function useSampleBar(sample: Sample) {
  const { theme, layout, scene, long } = sample;
  const [scale, setScale] = useState(window.devicePixelRatio);
  const [frame, setFrame] = useState<Preview | null>(null);
  const [error, setError] = useState("");
  const { ref, size } = useSize();

  useEffect(() => {
    const resize = () => setScale(window.devicePixelRatio);
    window.addEventListener("resize", resize);
    return () => window.removeEventListener("resize", resize);
  }, []);

  useEffect(() => {
    let active = true;
    const request = requestAnimationFrame(() => {
      previewBar(theme, layout, scene, long, scale).then(reply => {
        if (active) {
          setFrame(reply);
          setError("");
        }
      }).catch(reason => {
        if (active) {
          setFrame(null);
          setError(String(reason));
        }
      });
    });
    return () => {
      active = false;
      cancelAnimationFrame(request);
    };
  }, [theme, layout, scene, long, scale]);

  const panel = frame ? { width: frame.panel[2], height: frame.panel[3] } : size;
  // Only the real panel accepts hits. Native shadows and page dots can extend
  // outside its bounds without intercepting gestures intended for an image.
  const bar = (
    <div
      ref={ref} className="te-bar" data-testid="theme-bar"
      data-source={frame ? "native" : "browser"} style={frame ? panel : undefined}
      aria-label={sceneNames[scene]}
    >
      {frame ? (
        <img
          draggable={false} alt={sceneNames[scene]} src={frame.src}
          style={{
            position: "absolute", left: -frame.panel[0], top: -frame.panel[1],
            width: frame.width, height: frame.height, maxWidth: "none",
          }}
        />
      ) : <BrowserSample {...sample} />}
    </div>
  );
  const outer = frame
    ? { x: -frame.panel[0], y: -frame.panel[1], width: frame.width, height: frame.height }
    : { x: 0, y: 0, ...panel, height: panel.height + (scene === "grid" ? 16 : 0) };
  return { panel, bar, outer, error };
}

function ComparisonSample(props: Sample) {
  const { bar, outer, error } = useSampleBar(props);
  const { ref, size } = useSize();
  const zoom = Math.min(1, size.width / (outer.width || 1), size.height / (outer.height || 1));
  return (
    <div className="te-comparison" ref={ref}>
      {error ? <span role="alert">原生预览失败，请检查主题样式</span> :
        <div style={{ transform: `scale(${zoom})`, flex: "none" }}>{bar}</div>}
    </div>
  );
}

export function LayoutDialog({ theme, scene, onClose, onUpgrade }: {
  theme: ThemeConfig; scene: Scene; onClose: () => void; onUpgrade: () => void;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => { ref.current?.showModal(); }, []);
  return (
    <dialog ref={ref} className="settings-dialog te-dialog" onClose={onClose} aria-label="升级排版">
      <h2>升级排版</h2>
      <p>升级后，所有场景都会按实际内边距和间距排版。可以随时撤销本次升级。</p>
      <b>当前排版</b>
      <ComparisonSample theme={theme} scene={scene} layout="legacy" long={false} />
      <b>新版排版</b>
      <ComparisonSample theme={theme} scene={scene} layout="v1" long={false} />
      <div className="te-row">
        <button type="button" className="te-btn" onClick={onClose}>取消</button>
        <button type="button" className="te-btn te-primary" onClick={onUpgrade}>确认升级</button>
      </div>
    </dialog>
  );
}
