import {
  useCallback,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type Ref,
} from "react";
import { Check, Copy, FileUp, MoreHorizontal, Pencil, Plus, Share, Trash2 } from "lucide-react";
import { isTauriRuntime, THEME_PRESETS as presets } from "../api";
import { Button } from "../components/ui/button";
import type { ThemeConfig } from "../types";
import { themeStore, newBundle, type Catalog, type Entry } from "./library";
import { type Bundle, type Preview, imageSize, presetNames, resolveStyle } from "./model";
import { bounds, visibleIn } from "./placement";
import { useSampleBar, useSize } from "./SampleBar";
import { ThemeEditor } from "./ThemeEditor";
import "./library.css";

interface Item {
  name: string;
  entry?: Entry;
  source?: Bundle;
}
interface Draft {
  entry: Entry | null;
  value: Bundle;
  saved: Bundle | null;
}
interface Prompt {
  title: string;
  text: string;
  confirm: string;
  action: () => void;
  discard?: () => void;
}
export interface ThemeNavigation {
  leave: (next: () => void) => void;
}

// The runtime activates immutable revisions. Reuse a previously applied
// preset only while the local copy still matches it in every field.
async function presetEntry(entries: Entry[], value: Bundle) {
  const { name, base } = value.doc;
  for (const entry of entries) {
    if (
      entry.name !== name &&
      !(entry.name.startsWith(name + " ") && /^\d+$/.test(entry.name.slice(name.length + 1)))
    ) {
      continue;
    }
    const { doc } = await themeStore.read(entry);
    if (
      doc.layout === value.doc.layout &&
      !doc.portraits.length &&
      !Object.keys(doc.styles).length &&
      (Object.keys(base) as (keyof ThemeConfig)[]).every((key) => doc.base[key] === base[key])
    ) {
      return entry;
    }
  }
  return themeStore.save(null, value);
}

function Confirm({ prompt, cancel }: { prompt: Prompt; cancel: () => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    ref.current?.showModal();
  }, []);
  return (
    <dialog className="settings-dialog tl-confirm" ref={ref} aria-label={prompt.title} onCancel={cancel}>
      <h2>{prompt.title}</h2>
      <p>{prompt.text}</p>
      <div className="tl-actions">
        {prompt.discard && (
          <Button variant="ghost" onClick={prompt.discard}>
            放弃更改
          </Button>
        )}
        <Button variant="outline" onClick={cancel}>
          取消
        </Button>
        <Button variant={prompt.discard ? "default" : "destructive"} onClick={prompt.action}>
          {prompt.confirm}
        </Button>
      </div>
    </dialog>
  );
}

// The editor and gallery share the specimen and the same real panel origin.
function Specimen({ bundle }: { bundle: Bundle }) {
  const theme = useMemo(() => resolveStyle(bundle.doc, "bar"), [bundle.doc]);
  const { ref, size } = useSize();
  const { bar, panel, outer, error } = useSampleBar({
    theme,
    layout: bundle.doc.layout,
    scene: "bar",
    long: false,
  });
  const layers = bundle.doc.portraits
    .filter((p) => visibleIn(p, "bar"))
    .map((p) => {
      const src = bundle.files[p.asset];
      const image = imageSize(src);
      const pos = p.placements.bar!;
      return { ...bounds(panel, image.height / image.width, pos), src, id: p.id, z: p.z, opacity: pos.opacity };
    });
  const all = [outer, ...layers];
  const x = Math.min(...all.map((v) => v.x)),
    y = Math.min(...all.map((v) => v.y));
  const width = Math.max(...all.map((v) => v.x + v.width)) - x;
  const height = Math.max(...all.map((v) => v.y + v.height)) - y;
  const zoom = Math.min(1, size.width / (width || 1), size.height / (height || 1));
  return (
    <div className="tl-fit" ref={ref}>
      {error ? (
        "无法预览"
      ) : (
        <div
          style={{
            width,
            height,
            position: "relative",
            flex: "none",
            isolation: "isolate",
            transform: `scale(${zoom})`,
          }}
        >
          <div style={{ position: "absolute", left: -x, top: -y, zIndex: 0 }}>{bar}</div>
          {layers.map((l) => (
            <img
              key={l.id}
              src={l.src}
              alt=""
              style={{
                position: "absolute",
                width: l.width,
                height: l.height,
                maxWidth: "none",
                zIndex: l.z,
                opacity: l.opacity,
                left: l.x - x,
                top: l.y - y,
              }}
            />
          ))}
        </div>
      )}
    </div>
  );
}

function Thumbnail({ item }: { item: Item }) {
  const [result, setResult] = useState<Preview | Bundle | null>(null);
  const [error, setError] = useState(false);
  const { entry } = item;
  useEffect(() => {
    if (!entry) return;
    let alive = true;
    const task = isTauriRuntime() ? themeStore.thumbnail(entry) : themeStore.read(entry);
    task.then(
      (v) => {
        if (alive) setResult(v);
      },
      () => {
        if (alive) setError(true);
      },
    );
    return () => {
      alive = false;
    };
  }, [entry]);
  if (item.source) return <Specimen bundle={item.source} />;
  if (!result) return error ? "无法预览" : null;
  return "doc" in result ? (
    <Specimen bundle={result} />
  ) : (
    <img className="tl-thumb" src={result.src} alt="" style={{ width: result.width }} />
  );
}

function More({
  item,
  duplicate,
  onExport,
  remove,
}: {
  item: Item;
  duplicate: () => void;
  onExport: (baseOnly: boolean) => void;
  remove?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const close = (e: PointerEvent) => {
      if (!ref.current?.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", close);
    return () => document.removeEventListener("pointerdown", close);
  }, [open]);
  return (
    <div
      className="tl-more"
      ref={ref}
      onKeyDown={(e) => {
        if (e.key === "Escape") setOpen(false);
      }}
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget)) setOpen(false);
      }}
    >
      <Button
        size="icon"
        variant="ghost"
        aria-label={"更多 " + item.name}
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        <MoreHorizontal size={16} />
      </Button>
      {open && (
        <div className="tl-menu" onClick={() => setOpen(false)}>
          <button onClick={duplicate}>
            <Copy />
            复制主题
          </button>
          <button onClick={() => onExport(false)}>
            <Share />
            导出主题
          </button>
          <button onClick={() => onExport(true)} title="不包含立绘和各场景设置">
            <Share />
            仅导出基础样式 (.toml)
          </button>
          {remove && (
            <button onClick={remove}>
              <Trash2 />
              删除主题
            </button>
          )}
        </div>
      )}
    </div>
  );
}

export function ThemeLibrary({
  navigation,
  onApplied,
  onDirty,
  notify,
}: {
  navigation: Ref<ThemeNavigation>;
  onApplied: (t: ThemeConfig) => void;
  onDirty: (dirty: boolean) => void;
  notify: (message: string, tone?: "ok" | "error") => void;
}) {
  const [catalog, setCatalog] = useState<Catalog | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [prompt, setPrompt] = useState<Prompt | null>(null);
  const [busy, setBusy] = useState(false);
  const [loadError, setLoadError] = useState("");
  const input = useRef<HTMLInputElement>(null);
  const dirty =
    !!draft &&
    (!draft.saved ||
      JSON.stringify(draft.value.doc) !== JSON.stringify(draft.saved.doc) ||
      Object.keys(draft.value.files).some((key) => draft.value.files[key] !== draft.saved?.files[key]));
  const refresh = useCallback(async () => {
    const data = await themeStore.list();
    setCatalog(data);
    setLoadError("");
  }, []);
  useEffect(() => {
    refresh().catch((e) => setLoadError(String(e)));
  }, [refresh]);
  useEffect(() => {
    onDirty(dirty);
  }, [dirty, onDirty]);
  useEffect(() => () => onDirty(false), [onDirty]);

  async function run(task: () => Promise<void>) {
    if (busy) return;
    setBusy(true);
    try {
      await task();
    } catch (e) {
      notify(String(e), "error");
    } finally {
      setBusy(false);
    }
  }
  function start(value: Bundle, entry: Entry | null = null) {
    setDraft({ entry, value, saved: entry ? value : null });
  }
  const read = (item: Item) => (item.entry ? themeStore.read(item.entry) : Promise.resolve(item.source!));
  const edit = (item: Item, copy = false) =>
    run(async () => {
      const source = await read(item);
      if (copy) start({ ...source, doc: { ...source.doc, name: source.doc.name + " 副本" } });
      else start(source, item.entry);
    });
  async function apply(entry: Entry, bundle: Bundle) {
    await themeStore.apply(entry);
    onApplied(bundle.doc.base);
    notify("已应用「" + entry.name + "」");
  }
  const save = (activate = false, after?: () => void) =>
    run(async () => {
      if (!draft) return;
      const entry = !dirty && draft.entry ? draft.entry : await themeStore.save(draft.entry, draft.value);
      const saved = { ...draft.value, doc: { ...draft.value.doc, name: entry.name } };
      setDraft({ entry, value: saved, saved });
      try {
        if (activate) await apply(entry, saved);
        else notify("已保存「" + entry.name + "」");
      } finally {
        await refresh();
      }
      after?.();
    });
  function leave(next: () => void) {
    if (busy) return;
    if (!dirty) {
      next();
      return;
    }
    setPrompt({
      title: "保存主题更改？",
      text: "离开后，未保存的调整将丢失。",
      confirm: "保存并离开",
      action: () => {
        setPrompt(null);
        void save(false, next);
      },
      discard: () => {
        setPrompt(null);
        next();
      },
    });
  }
  useImperativeHandle(navigation, () => ({ leave }));
  const leaveRef = useRef(leave);
  leaveRef.current = leave;
  useEffect(() => {
    if (!dirty && !busy) return;
    if (isTauriRuntime()) {
      const handle = import("@tauri-apps/api/window").then(({ getCurrentWindow }) => {
        const win = getCurrentWindow();
        return win.onCloseRequested((e) => {
          e.preventDefault();
          leaveRef.current(() => void win.destroy());
        });
      });
      return () => {
        void handle.then((dispose) => dispose());
      };
    }
    const warn = (ev: BeforeUnloadEvent) => ev.preventDefault();
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [dirty, busy]);

  if (!catalog)
    return (
      <div className="tl-loading">
        {loadError ? (
          <>
            <p role="alert">{loadError}</p>
            <Button onClick={() => void run(refresh)}>重新加载</Button>
          </>
        ) : (
          "正在载入主题…"
        )}
      </div>
    );
  if (draft)
    return (
      <>
        <ThemeEditor
          value={draft.value}
          presets={presets}
          dirty={dirty}
          busy={busy}
          onBack={() => leave(() => setDraft(null))}
          onSave={() => void save()}
          onApply={() => void save(true)}
          onChange={(value) => setDraft({ ...draft, value })}
        />
        {prompt && <Confirm prompt={prompt} cancel={() => setPrompt(null)} />}
      </>
    );

  const { active, current, entries } = catalog;
  const currentName = active?.name ?? (presetNames[current.preset] || "当前配置");
  const selected: Item = active
    ? { name: active.name, entry: active }
    : { name: currentName, source: newBundle(currentName, current, true) };
  // Keep the hero preview/export on the applied revision. Only the latest
  // library revision is editable, even when it has pending changes.
  const latest = active && entries.find((entry) => entry.id === active.id);
  const editable = latest ? { name: latest.name, entry: latest } : selected;
  const exportTheme = (item: Item, baseOnly = false) =>
    run(async () => {
      if (await themeStore.exportFile(await read(item), baseOnly))
        notify(baseOnly ? "已导出基础样式，不含立绘和各场景设置" : "主题已导出");
    });
  const remove = (entry: Entry) =>
    setPrompt({
      title: "删除主题？",
      text: "「" + entry.name + "」和它的本地版本将被删除。",
      confirm: "删除",
      action: () => {
        setPrompt(null);
        void run(async () => {
          await themeStore.remove(entry);
          await refresh();
        });
      },
    });
  const card = (item: Item) => {
    const { name, entry } = item;
    const applied = entry && active?.id === entry.id;
    const pending = applied && active.rev !== entry.rev;
    return (
      <article className="tl-card" key={entry?.id ?? name}>
        <button
          className="tl-cover theme-backdrop"
          aria-label={"编辑 " + name}
          onClick={() => void edit(item, !entry)}
        >
          <Thumbnail item={item} />
        </button>
        <div className="tl-line">
          <div className="tl-name">
            <b title={name}>{name}</b>
            {applied && <small>{pending ? "有未应用更改" : "使用中"}</small>}
          </div>
          {applied && !pending ? (
            <Check size={16} />
          ) : (
            <Button
              size="xs"
              variant="ghost"
              aria-label={"应用 " + name}
              onClick={() =>
                void run(async () => {
                  const value = await read(item);
                  const target = entry ?? (await presetEntry(entries, value));
                  try {
                    await apply(target, value);
                  } finally {
                    await refresh();
                  }
                })
              }
            >
              应用
            </Button>
          )}
          <More
            item={item}
            duplicate={() => void edit(item, true)}
            onExport={(baseOnly) => void exportTheme(item, baseOnly)}
            remove={entry && !applied ? () => remove(entry) : undefined}
          />
        </div>
      </article>
    );
  };
  return (
    <>
      <fieldset className="tl" disabled={busy}>
        <header>
          <h2>主题库</h2>
          <div className="tl-actions">
            <input
              hidden
              type="file"
              ref={input}
              accept=".zeta-theme,.toml"
              aria-label="选择主题文件"
              onChange={(e) => {
                const file = e.target.files?.[0];
                e.target.value = "";
                if (file) void run(async () => start(await themeStore.importFile(file)));
              }}
            />
            <Button size="sm" variant="outline" onClick={() => input.current?.click()}>
              <FileUp size={14} />
              导入
            </Button>
            <Button size="sm" onClick={() => start(newBundle("未命名主题", presets["macos-light"]))}>
              <Plus size={14} />
              新建主题
            </Button>
          </div>
        </header>
        {catalog.warning && <p role="alert">{catalog.warning}</p>}
        <div className="tl-current">
          <div className="tl-hero theme-backdrop">
            <Thumbnail item={selected} />
          </div>
          <div className="tl-details">
            <small>
              <Check size={13} />
              当前主题
            </small>
            <h3 title={currentName}>{currentName}</h3>
            <div className="tl-actions">
              <Button size="xs" variant="outline" onClick={() => void edit(editable, !!active && !latest)}>
                <Pencil size={13} />
                编辑
              </Button>
              <Button size="xs" variant="ghost" onClick={() => void exportTheme(selected)}>
                <Share size={13} />
                导出
              </Button>
            </div>
          </div>
        </div>
        {entries.length > 0 && (
          <>
            <h3>我的主题</h3>
            <div className="tl-grid">{entries.map((entry) => card({ entry, name: entry.name }))}</div>
          </>
        )}
        <h3>配色预设</h3>
        <div className="tl-grid">
          {Object.entries(presetNames).map(([id, name]) =>
            card({ name, source: newBundle(name, presets[id]) }),
          )}
        </div>
      </fieldset>
      {prompt && <Confirm prompt={prompt} cancel={() => setPrompt(null)} />}
    </>
  );
}
