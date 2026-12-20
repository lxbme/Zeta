import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import { RefreshCw, Save, Search, Trash2 } from "lucide-react";
import type { MemoryEntryDto } from "../types";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { api, type PersonalCommand, type PersonalKey, type PersonalReply } from "../api";
import { Switch } from "./ui/switch";
import { SettingsGroup, SettingsRow } from "./ui/settings-list";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "./ui/table";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "./ui/tabs";

interface Props {
  entries: MemoryEntryDto[];
  legacyUnavailable: boolean;
  wordsPath: string;
  wordsContent: string;
  wordsDirty: boolean;
  savingWords: boolean;
  onWordsChange: (content: string) => void;
  onSaveWords: () => void;
  onForget: (raw: string) => void;
  onClearAll: () => void;
}

const LANG_LABEL: Record<MemoryEntryDto["preferred_lang"], string> = {
  chinese: "中文",
  english: "英文",
  mixed: "中英混合",
};

const FIRST_PAGE = [null];

function PersonalDictionary() {
  const [page, setPage] = useState<PersonalReply | null>(null);
  const [history, setHistory] = useState<Array<string | null>>(FIRST_PAGE);
  const [busy, setBusy] = useState(true);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [clear, setClear] = useState(false);
  const [text, setText] = useState("");
  const [reading, setReading] = useState("");
  const [lang, setLang] = useState<PersonalKey["lang"]>("chinese");
  const latest = useRef(0);

  const refresh = useCallback(async (
    pages: Array<string | null> = FIRST_PAGE,
    command?: PersonalCommand,
  ) => {
    const id = ++latest.current;
    setBusy(true);
    setClear(false);
    setNotice("");
    setError("");
    try {
      if (command) {
        const reply = await api.personal(command);
        if (latest.current !== id) return;
        switch (reply.result) {
          case "invalid":
            setError("请检查词面和读音，中文每个字对应一个完整音节。");
            return;
          case "stale":
            setError("词库已变更，请核对后重试。");
            break;
          case "rejected":
            setError("操作未生效，请检查本地词库是否可写。");
            break;
          case "unavailable":
            setPage(null);
            return;
          case "already_retained":
            setNotice("此词和读音已收录，使用次数未改变。");
            break;
          case "saved":
            setNotice(command.action === "clear" ? "个人词库已清空" :
              command.action === "forget" ? "已忘记此读音" : "已收录到个人词库");
            break;
          case "unsaved":
            setError("修改已在本次运行中生效，但未保存。请重试保存。");
            break;
          case "pending":
            setNotice("修改已生效，等待保存。");
            break;
        }
        if (command.action === "collect" && !["stale", "rejected"].includes(reply.result)) {
          setText("");
          setReading("");
        }
      }
      let data = await api.personal({ action: "list", cursor: pages.at(-1) });
      if (latest.current !== id) return;
      if (data.result === "stale") {
        pages = FIRST_PAGE;
        data = await api.personal({ action: "list" });
        if (latest.current !== id) return;
        setNotice("词库已有更新，已返回第一页。");
      }
      setPage(data.result === "ok" ? data : null);
      setHistory(pages);
    } catch {
      if (latest.current !== id) return;
      setPage(null);
      if (command) setError("操作结果未知，请刷新词库核对。");
    } finally {
      if (latest.current === id) setBusy(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
    return () => { latest.current += 1; };
  }, [refresh]);

  const status = page?.status;
  const disabled = busy || !status || status.read_only;
  const pending = status && (status.pending_writes > 0 || status.visible !== status.saved);
  const change = (command: PersonalCommand) => void refresh(FIRST_PAGE, command);

  function collect(event: FormEvent) {
    event.preventDefault();
    if (disabled) return;
    const syllables = reading.trim().split(/\s+|'/u);
    if (!text.trim() || !reading.trim() || syllables.includes("")) {
      setError("请填写词面，并用空格分隔完整读音。");
      return;
    }
    change({ action: "collect", key: { lang, text: text.trim(), reading: syllables } });
  }

  return (
    <div className="space-y-4" aria-busy={busy}>
      <SettingsGroup>
        <SettingsRow
          title="自动学习"
          description={status?.paused
            ? "已暂停至服务重启。已学词仍可使用，也可以手动收录。"
            : "根据已确认的输入学习词条和搭配，仅保存在本机。"}
        >
          <Switch
            aria-label="自动学习"
            checked={Boolean(status && !status.paused)}
            disabled={busy || !status}
            onCheckedChange={(enabled) => change({ action: "pause", paused: !enabled })}
          />
        </SettingsRow>
        <div className="flex flex-wrap items-center gap-2 px-4 py-2.5 text-xs text-muted-foreground">
          <span role="status">
            {!status ? (busy ? "正在读取个人词库…" : "个人词库不可用，请检查本地服务及版本。")
              : status.save_error ? <Badge variant="destructive">保存失败</Badge>
              : pending ? <Badge variant="warning">已生效，等待保存</Badge>
              : <Badge variant="success">已保存到本机</Badge>}
          </span>
          {status?.read_only && <Badge variant="warning">只读</Badge>}
          {status && (pending || status.save_error) && (
            <Button size="xs" variant="secondary" disabled={busy}
              onClick={() => change({ action: "status", retry_save: true })}>重试保存</Button>
          )}
          <Button size="xs" variant="ghost" className="ml-auto" disabled={busy} onClick={() => void refresh()}>
            <RefreshCw className="size-3.5" /> 刷新
          </Button>
        </div>
      </SettingsGroup>

      {error && <p role="alert" className="px-3 text-xs text-red-500">{error}</p>}
      {notice && <p role="status" className="px-3 text-xs text-muted-foreground">{notice}</p>}

      {status && page && (
        <>
          <SettingsGroup>
            <form onSubmit={collect} autoComplete="off" className="space-y-2 px-4 py-3">
              <h3 className="text-sm font-medium">手动收录</h3>
              <div className="flex flex-wrap items-end gap-2 text-xs text-muted-foreground">
                <label className="grid min-w-28 flex-1 gap-1">词面
                  <Input spellCheck={false} disabled={disabled} value={text} placeholder="林钰墨"
                    onChange={(event) => setText(event.target.value)} />
                </label>
                <label className="grid min-w-40 flex-[1.5] gap-1">读音（音节间用空格）
                  <Input disabled={disabled} spellCheck={false} autoCapitalize="none"
                    value={reading} placeholder="lin yu mo" onChange={(event) => setReading(event.target.value)} />
                </label>
                <label className="grid gap-1">语言
                  <select className="h-8.5 rounded-lg border border-border bg-card px-2 text-foreground"
                    disabled={disabled} value={lang} onChange={(event) => setLang(event.target.value as PersonalKey["lang"])}>
                    <option value="chinese">中文</option>
                    <option value="english">英文</option>
                  </select>
                </label>
                <Button type="submit" disabled={disabled}>收录</Button>
              </div>
              <p className="text-xs text-muted-foreground">也可在候选窗选中单个词后按 Ctrl+Shift+S，核对读音再按回车。</p>
            </form>
          </SettingsGroup>
          <SettingsGroup className="overflow-hidden">
            <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5">
              <h3 className="text-sm font-medium">词条</h3>
              {clear ? (
                <div className="flex flex-wrap items-center gap-2 text-xs">
                  <span>清空全部个人词条与搭配？旧版记录和热词文件将保留。</span>
                  <Button size="xs" variant="destructive" disabled={disabled} onClick={() => change({ action: "clear" })}>确认清空</Button>
                  <Button size="xs" variant="ghost" onClick={() => setClear(false)}>取消</Button>
                </div>
              ) : (
                <Button size="xs" variant="ghost" disabled={disabled} onClick={() => setClear(true)}>
                  <Trash2 className="size-3.5" /> 清空个人词库
                </Button>
              )}
            </div>
            <Table>
              <TableHeader><TableRow>
                <TableHead>词面</TableHead><TableHead>读音</TableHead><TableHead>语言</TableHead>
                <TableHead className="text-right">使用次数</TableHead>
                <TableHead className="text-right">操作</TableHead>
              </TableRow></TableHeader>
              <TableBody>
                {page.entries.length === 0 && (
                  <TableRow><TableCell colSpan={5} className="py-8 text-center text-muted-foreground">暂无个人词条</TableCell></TableRow>
                )}
                {page.entries.map(({ key, retained, legacy, explicit, ordinary }) => (
                  <TableRow key={JSON.stringify(key)}>
                    <TableCell className="max-w-40 break-all font-medium">
                      {key.text} {retained ? <Badge variant="secondary">已收录</Badge> : legacy && <Badge variant="outline">已迁移</Badge>}
                    </TableCell>
                    <TableCell className="max-w-48 font-mono">{key.reading.join(" ")}</TableCell>
                    <TableCell>{LANG_LABEL[key.lang]}</TableCell>
                    <TableCell className="text-right tabular-nums">{explicit + ordinary}</TableCell>
                    <TableCell className="text-right">
                      <Button size="xs" variant="ghost" disabled={disabled}
                        aria-label={`忘记 ${LANG_LABEL[key.lang]} ${key.text} ${key.reading.join(" ")}`}
                        className="hover:text-red-500" onClick={() => change({ action: "forget", key })}>忘记此读音</Button>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
            <div className="flex items-center justify-end gap-3 px-4 py-2 text-xs text-muted-foreground">
              <Button size="xs" variant="ghost" disabled={busy || history.length < 2}
                onClick={() => void refresh(history.slice(0, -1))}>上一页</Button>
              第 {history.length} 页
              <Button size="xs" variant="ghost" disabled={busy || !page.next}
                onClick={() => void refresh([...history, page.next])}>下一页</Button>
            </div>
          </SettingsGroup>
        </>
      )}
    </div>
  );
}

export function MemoryView({
  entries,
  legacyUnavailable,
  wordsPath,
  wordsContent,
  wordsDirty,
  savingWords,
  onWordsChange,
  onSaveWords,
  onForget,
  onClearAll,
}: Props) {
  const [query, setQuery] = useState("");
  const [confirmClear, setConfirmClear] = useState(false);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return entries;
    return entries.filter(
      (e) =>
        e.raw_input.toLowerCase().includes(q) ||
        e.preferred_text.toLowerCase().includes(q) ||
        e.app_category.toLowerCase().includes(q)
    );
  }, [entries, query]);

  const wordLines = useMemo(
    () =>
      wordsContent
        .split("\n")
        .map((l) => l.trim())
        .filter((l) => l.length > 0 && !l.startsWith("#")).length,
    [wordsContent]
  );

  return (
    <div className="mx-auto max-w-[720px] px-7 py-6">
      <Tabs defaultValue="personal" className="space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <TabsList>
            <TabsTrigger value="personal">个人词库</TabsTrigger>
            <TabsTrigger value="memory">旧版纠错记忆</TabsTrigger>
            <TabsTrigger value="lexicon">自定义热词 ({wordLines})</TabsTrigger>
          </TabsList>

        </div>

        <TabsContent value="personal"><PersonalDictionary /></TabsContent>
        <TabsContent value="memory">
          <p className="mb-3 px-3 text-xs text-muted-foreground">
            仅显示最近 80 条旧版记录。忘记会移除所有场景下的同一原输入，已迁移的个人词条不受影响。
          </p>
          <SettingsGroup className="overflow-hidden divide-y-0">
            <div className="flex flex-wrap items-center justify-between gap-3 border-b border-white/[0.07] px-3.5 py-2.5">
              <div className="relative w-full sm:w-64">
                <Search className="pointer-events-none absolute left-2.5 top-2.25 h-3.5 w-3.5 text-[#6e6e78]" />
                <Input
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  placeholder="搜索原拼音、偏好词或场景..."
                  className="pl-8"
                />
              </div>

              {confirmClear ? (
                <div className="flex items-center gap-2">
                  <span className="text-[12px] text-red-400">确认清空全部旧版记录？</span>
                  <Button
                    size="xs"
                    variant="destructive"
                    onClick={() => {
                      setConfirmClear(false);
                      onClearAll();
                    }}
                  >
                    确认
                  </Button>
                  <Button size="xs" variant="ghost" onClick={() => setConfirmClear(false)}>
                    取消
                  </Button>
                </div>
              ) : (
                <Button
                  size="xs"
                  variant="ghost"
                  disabled={entries.length === 0}
                  onClick={() => setConfirmClear(true)}
                  className="text-[#9a9aa4] hover:text-red-400"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                  清空旧版记忆
                </Button>
              )}
            </div>

            <Table>
              <TableHeader>
                <TableRow className="hover:bg-transparent">
                  <TableHead className="pl-4">原输入</TableHead>
                  <TableHead>偏好词</TableHead>
                  <TableHead>语言</TableHead>
                  <TableHead>场景</TableHead>
                  <TableHead className="text-right">次数</TableHead>
                  <TableHead className="w-20 pr-4 text-right">操作</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {filtered.length === 0 ? (
                  <TableRow className="hover:bg-transparent">
                    <TableCell colSpan={6} className="py-12 text-center text-[12px] text-[#7f7f89]">
                      {legacyUnavailable ? "旧版纠错库无法读取，请检查本地服务。" : entries.length === 0 ? "暂无旧版记录" : "无匹配记录"}
                    </TableCell>
                  </TableRow>
                ) : (
                  filtered.map((entry) => (
                    <TableRow key={`${entry.app_category}:${entry.raw_input}:${entry.preferred_text}`}>
                      <TableCell className="pl-4 font-mono text-[#d4d4d8]">
                        {entry.raw_input}
                      </TableCell>
                      <TableCell className="font-medium text-white">
                        {entry.preferred_text}
                      </TableCell>
                      <TableCell>
                        <Badge variant="secondary">
                          {LANG_LABEL[entry.preferred_lang] ?? entry.preferred_lang}
                        </Badge>
                      </TableCell>
                      <TableCell className="font-mono text-[11.5px] text-[#7f7f89]">
                        {entry.app_category}
                      </TableCell>
                      <TableCell className="text-right font-mono tabular-nums text-[#a1a1aa]">
                        ×{entry.count}
                      </TableCell>
                      <TableCell className="pr-4 text-right">
                        <Button
                          size="xs"
                          variant="ghost"
                          onClick={() => onForget(entry.raw_input)}
                          className="text-[#8f8f99] hover:text-red-400"
                        >
                          忘记
                        </Button>
                      </TableCell>
                    </TableRow>
                  ))
                )}
              </TableBody>
            </Table>
          </SettingsGroup>
        </TabsContent>

        <TabsContent value="lexicon">
          <p className="mb-3 px-3 text-xs text-muted-foreground">保存仅更新自定义热词文件，不会改动个人词库。</p>
          <SettingsGroup className="overflow-hidden divide-y-0">
            <div className="flex flex-wrap items-center justify-between gap-3 border-b border-white/[0.07] px-4 py-2.5">
              <div className="flex items-center gap-2 min-w-0">
                <span className="font-mono text-[11.5px] text-[#8f8f99] truncate">
                  {wordsPath || "~/.config/zeta/user_words.txt"}
                </span>
                {wordsDirty && <Badge variant="warning">未保存</Badge>}
              </div>
              <Button size="xs" onClick={onSaveWords} disabled={savingWords}>
                <Save className="h-3 w-3" />
                {savingWords ? "保存中..." : "保存并热重载"}
              </Button>
            </div>
            <div className="p-3.5">
              <textarea
                value={wordsContent}
                onChange={(e) => onWordsChange(e.target.value)}
                spellCheck={false}
                rows={16}
                placeholder="# 每行一个自定义英文/项目专有词，# 开头为注释"
                className="w-full rounded-[7px] border border-white/[0.08] bg-[#121214] p-3.5 font-mono text-[12px] leading-relaxed text-[#ececee] placeholder:text-[#63636e] focus:border-[#3b82f6]/70 focus:outline-none resize-y"
              />
            </div>
          </SettingsGroup>
        </TabsContent>
      </Tabs>
    </div>
  );
}
