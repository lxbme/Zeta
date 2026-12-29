import { useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  BookOpen, ChartNoAxesColumn, CircleHelp, Cpu, HeartPulse, Mic, Monitor, Moon,
  Palette, PanelLeftClose, PanelLeftOpen, Search, SlidersHorizontal, Sun, X,
} from "lucide-react";
import { PanelSurface } from "./ui/PanelSurface";
import lockupInk from "../../../../brand/logos/lockup-ink.svg";
import lockupWhite from "../../../../brand/logos/lockup-white.svg";
import type { DaemonStatus, DoctorReport } from "../types";

const sections = [
  {
    name: "输入设置",
    items: [
      { key: "setup", label: "常规与输入", icon: SlidersHorizontal, terms: "输入方式 输入模式 预设 语境纠错 常用快捷键" },
      { key: "voice", label: "语音输入", icon: Mic, terms: "录音快捷键 阿里云百炼 Qwen 豆包语音 OpenRouter 本地识别" },
      { key: "models", label: "AI 模型", icon: Cpu, terms: "推理引擎 模型节点 Endpoint API Key L2 实时选词 L3 语境纠错" },
      { key: "memory", label: "词库与记忆", icon: BookOpen, terms: "个人词库 纠错记忆 纠错偏好 自定义热词" },
    ],
  },
  {
    name: "外观",
    items: [
      { key: "theme", label: "胶囊外观", icon: Palette, terms: "悬浮胶囊 主题库 立绘 候选条 场景 配色 字号 圆角 导入 导出" },
      { key: "panel-theme", label: "面板主题", icon: Monitor, terms: "控制面板 设置控制中心 明暗模式 表面着色风格" },
    ],
  },
  {
    name: "监控与诊断",
    items: [
      { key: "telemetry", label: "使用统计", icon: ChartNoAxesColumn, terms: "性能 本地零明文统计 按键路由 响应延迟 语义采纳率 配额" },
      { key: "diagnostics", label: "系统体检", icon: HeartPulse, terms: "检查 拼音引擎 语言模型 窗口感知状态" },
    ],
  },
] as const;

const pages = sections.flatMap(section => [...section.items]);
export type NavKey = (typeof pages)[number]["key"];

export function pageTitle(key: NavKey) {
  return pages.find(item => item.key === key)!.label;
}

interface Props {
  current: NavKey;
  dark: boolean;
  themeDirty: boolean;
  wordsDirty: boolean;
  status: DaemonStatus | null;
  connecting: boolean;
  doctor: DoctorReport | null;
  checking: boolean;
  onNavigate: (key: NavKey) => void;
  onWelcome: () => void;
  onAppearance: () => void;
}

export function PanelSidebar({
  current, dark, themeDirty, wordsDirty, status, connecting, doctor, checking,
  onNavigate, onWelcome, onAppearance,
}: Props) {
  const [collapsed, setCollapsed] = useState(() => window.matchMedia("(max-width: 959px)").matches);
  const [query, setQuery] = useState("");
  const search = useRef<HTMLInputElement>(null);
  const focusAfterExpand = useRef(false);
  const filter = query.trim().toLowerCase();
  const groups = sections.map(({ name, items }) => ({
    name,
    items: items.filter(item => [name, item.label, item.terms].some(text => text.toLowerCase().includes(filter))),
  })).filter(group => group.items.length);

  function openSearch() {
    if (search.current) {
      search.current.focus();
      search.current.select();
    } else {
      focusAfterExpand.current = true;
      setCollapsed(false);
    }
  }

  useLayoutEffect(() => {
    if (!collapsed && focusAfterExpand.current) {
      search.current?.focus();
      focusAfterExpand.current = false;
    }
  }, [collapsed]);

  useEffect(() => {
    const narrow = window.matchMedia("(max-width: 959px)");
    const resize = () => {
      if (document.activeElement !== search.current && !search.current?.value) setCollapsed(narrow.matches);
    };
    const shortcut = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.key !== "/" ||
          event.metaKey || event.ctrlKey || event.altKey || document.querySelector('dialog[open], [aria-modal="true"]')) return;
      if (event.target instanceof HTMLElement &&
          (event.target.matches("input, textarea, select") || event.target.isContentEditable)) return;
      event.preventDefault();
      openSearch();
    };
    narrow.addEventListener("change", resize);
    window.addEventListener("keydown", shortcut);
    return () => {
      narrow.removeEventListener("change", resize);
      window.removeEventListener("keydown", shortcut);
    };
  }, []);

  const connection = status ? "服务在线" : connecting ? "连接中…" : "服务离线";
  const health = checking ? "检测中…" : doctor
    ? `${doctor.checks.filter(c => c.status === "ok").length}/${doctor.checks.length} 项正常`
    : "暂无体检结果";
  const details = status ? `${status.pinyin_engine} · ${status.active_sessions} 个会话 · ${health}` : connection;

  return (
    <aside className="panel-sidebar" data-collapsed={collapsed}>
      <div className="sidebar-head">
        {!collapsed && <img src={dark ? lockupWhite : lockupInk} width={78} height={21} alt="Zeta" draggable={false} />}
        <button type="button" className="panel-icon" title={collapsed ? "展开侧栏" : "收起侧栏"}
          aria-expanded={!collapsed} onClick={() => { setQuery(""); setCollapsed(!collapsed); }}>
          <PanelSurface />
          {collapsed ? <PanelLeftOpen /> : <PanelLeftClose />}
        </button>
      </div>
      {collapsed ? (
        <button type="button" className="panel-icon sidebar-search" title="搜索设置" aria-keyshortcuts="/" onClick={openSearch}>
          <PanelSurface /><Search />
        </button>
      ) : (
        <div className="sidebar-search">
          <PanelSurface /><Search size={16} />
          <input ref={search} value={query} placeholder="搜索设置" aria-label="搜索设置" aria-keyshortcuts="/"
            onChange={e => setQuery(e.target.value)}
            onKeyDown={e => {
              if (e.nativeEvent.isComposing) return;
              if (e.key === "Escape") setQuery("");
              if (e.key === "Enter" && groups[0]) onNavigate(groups[0].items[0].key);
            }} />
          {query ? <button type="button" aria-label="清除搜索" onClick={() => { setQuery(""); openSearch(); }}>
            <X size={15} />
          </button> : <kbd className="panel-key"><PanelSurface outlined />/</kbd>}
        </div>
      )}
      <nav aria-label="控制面板">
        {groups.map(({ name, items }) => (
          <div key={name} role="group" aria-label={name}>
            {!collapsed && <h2>{name}</h2>}
            {items.map(({ key, label, icon: Icon }) => {
              const dirty = (key === "theme" && themeDirty) || (key === "memory" && wordsDirty);
              const issue = key === "diagnostics" && doctor && !doctor.ok;
              const note = dirty ? "有未保存的更改" : key === "diagnostics" ? health : "";
              return (
                <button type="button" key={key} aria-label={label} aria-current={current === key ? "page" : undefined}
                  title={note ? `${label} · ${note}` : label} aria-description={note || undefined}
                  onClick={() => onNavigate(key)}>
                  <PanelSurface />
                  <Icon size={18} className={name === "外观" ? "appearance-icon" : undefined} />
                  {!collapsed && label}
                  {(dirty || issue) && <span className={issue ? "status-dot warning" : "status-dot"} />}
                </button>
              );
            })}
          </div>
        ))}
        {!groups.length && <p role="status">未找到匹配的设置</p>}
      </nav>
      <div className="sidebar-footer">
        <button type="button" className="service-status" aria-label={connection} title={details}
          aria-description={details} onClick={() => onNavigate("diagnostics")}>
          <PanelSurface />
          <span className="status-dot" data-status={status ? "online" : connecting ? "connecting" : "offline"} />
          {!collapsed && connection}
        </button>
        <button type="button" className="panel-icon" title="首次引导向导" onClick={onWelcome}>
          <PanelSurface /><CircleHelp />
        </button>
        <button type="button" className="panel-icon" title={dark ? "切换浅色主题" : "切换深色主题"} onClick={onAppearance}>
          <PanelSurface />{dark ? <Sun /> : <Moon />}
        </button>
      </div>
    </aside>
  );
}
