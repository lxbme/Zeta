import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { RefreshCw, Trash2 } from "lucide-react";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { api, type PersonalCommand, type PersonalKey, type PersonalReply } from "../api";
import { Switch } from "./ui/switch";
import { SettingsGroup, SettingsRow } from "./ui/settings-list";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "./ui/table";

const FIRST_PAGE = [null];
const PAGE_SIZE = 20;
const LANG_LABEL = { chinese: "中文", english: "英文" };

export function PersonalDictionary() {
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
    let received = false;
    try {
      if (command) {
        const reply = await api.personal(command);
        if (latest.current !== id) return;
        received = true;
        switch (reply.result) {
          case "ok":
          case "saved":
            if (command.action === "clear") setNotice("个人词库已清空。");
            if (command.action === "forget") setNotice("已忘记此读音。");
            if (command.action === "collect") setNotice("已收录到个人词库。");
            if (command.action === "status") setNotice("已重试保存，请核对词库状态。");
            break;
          case "invalid":
            setError(command.action === "collect"
              ? "请检查词条和拼音。中文每个字对应一个完整音节，英文也需要拼音读音。"
              : "词条无效，请刷新后重试。");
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
          case "unsaved":
            setError("修改已在本次运行中生效，但未保存。请重试保存。");
            break;
          case "pending":
            break;
        }
        if (command.action === "collect" && !["stale", "rejected"].includes(reply.result)) {
          setText("");
          setReading("");
        }
      }
      let data = await api.personal({ action: "list", limit: PAGE_SIZE, cursor: pages.at(-1) });
      if (latest.current !== id) return;
      if (data.result === "stale") {
        pages = FIRST_PAGE;
        data = await api.personal({ action: "list", limit: PAGE_SIZE });
        if (latest.current !== id) return;
        setNotice("词库已有更新，已返回第一页。");
      }
      setPage(data.result === "ok" ? data : null);
      setHistory(pages);
    } catch {
      if (latest.current !== id) return;
      setPage(null);
      if (command && !received) setError("未收到操作结果，请刷新核对后再试。");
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
    setNotice("");
    const syllables = reading.trim().toLowerCase().split(/\s*['’]\s*|\s+/u);
    if (!text.trim() || syllables.some((s) => !/^[a-zü]+$/u.test(s))) {
      setError("请填写词条，并用空格分隔不带声调的拼音音节。");
      return;
    }
    if (lang === "chinese" && Array.from(text.trim()).length !== syllables.length) {
      setError("中文词条的每个字都需要一个拼音音节。");
      return;
    }
    change({ action: "collect", key: { lang, text: text.trim(), reading: syllables } });
  }

  return (
    <div className="space-y-4" aria-busy={busy}>
      <SettingsGroup>
        {status && (
          <SettingsRow
            title="Tab 组词学习"
            description={!status.tab_enabled
              ? <>要在 Wayland 下学习逐字选定的词，请在配置文件的 <code>[general]</code> 下设置 <code>rime_manual_learning = true</code>，然后重启服务。</>
              : status.paused
                ? "已暂停，服务重启后恢复。仍可使用已有词条或手动收录新词。"
                : "仅在 Wayland 应用确认上屏后，记住用 Tab 逐字选定的词。普通输入不会自动收录。"}
          >
            <Switch
              aria-label="Tab 组词学习"
              checked={status.tab_enabled && !status.paused}
              disabled={busy || !status.tab_enabled}
              onCheckedChange={(enabled) => change({ action: "pause", paused: !enabled })}
            />
          </SettingsRow>
        )}
        <div className="flex flex-wrap items-center gap-2 px-4 py-2.5 text-xs text-muted-foreground">
          <span role="status">
            {!status ? (busy ? "正在读取个人词库…" : "个人词库不可用，请检查本地服务及版本。")
              : status.save_error ? <Badge variant="destructive">保存失败</Badge>
              : pending ? <Badge variant="warning">已生效，等待保存</Badge>
              : <Badge variant="success">已保存到本机</Badge>}
          </span>
          {status?.read_only && <Badge variant="warning">只读</Badge>}
          {status && (
            <span>
              {status.rime_active ? "Rime 组句已开启，英文仅支持整词匹配" : "Rime 组句未开启，仅支持全拼整词匹配"}
            </span>
          )}
          {status && (pending || status.save_error) && (
            <Button size="xs" variant="secondary" disabled={busy}
              onClick={() => change({ action: "status", retry_save: true })}>重试保存</Button>
          )}
          <Button size="xs" variant="ghost" className="ml-auto" disabled={busy} onClick={() => void refresh(history)}>
            <RefreshCw className="size-3.5" /> 刷新
          </Button>
        </div>
        {status?.rime_active && status.rime_skipped > 0 && (
          <p role="status" className="px-4 py-2.5 text-xs text-muted-foreground">
            有 {status.rime_skipped} 条中文词未能加入 Rime 组句，仍可用全拼匹配整词。
          </p>
        )}
      </SettingsGroup>

      {error && <p role="alert" className="px-3 text-xs text-red-500">{error}</p>}
      {notice && <p role="status" className="px-3 text-xs text-muted-foreground">{notice}</p>}

      {status && page && (
        <>
          <SettingsGroup>
            <form onSubmit={collect} autoComplete="off" className="space-y-2 px-4 py-3">
              <h3 className="text-sm font-medium">手动收录</h3>
              <p className="text-xs text-muted-foreground">
                在 Wayland 的 Tab 选词窗中，也可按 Ctrl+Shift+S 收录高亮词。方向键调整范围，R 修改读音，回车确认。
              </p>
              <div className="flex flex-wrap items-end gap-2 text-xs text-muted-foreground">
                <label className="grid min-w-28 flex-1 gap-1">词条
                  <Input spellCheck={false} autoCapitalize="none" disabled={disabled} value={text}
                    placeholder={lang === "chinese" ? "林钰墨" : "Zeta"}
                    onChange={(event) => setText(event.target.value)} />
                </label>
                <label className="grid min-w-40 flex-[1.5] gap-1">拼音（用空格分隔音节）
                  <Input disabled={disabled} spellCheck={false} autoCapitalize="none"
                    value={reading} placeholder={lang === "chinese" ? "lin yu mo" : "ze ta"}
                    onChange={(event) => setReading(event.target.value)} />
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
              <p className="text-xs text-muted-foreground">
                {lang === "chinese" ? "每个汉字对应一个拼音音节。同一个词可以分别收录不同读音。" :
                  "输入英文词条的中文读音。例如将 Zeta 收录为 ze ta，输入 zeta 即可匹配。"}
              </p>
            </form>
          </SettingsGroup>
          <SettingsGroup className="overflow-hidden">
            <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5">
              <h3 className="text-sm font-medium">词条</h3>
              {clear ? (
                <div className="flex flex-wrap items-center gap-2 text-xs">
                  <span>清空所有个人词条？纠错记忆和自定义热词会保留。</span>
                  <Button size="xs" variant="destructive" disabled={disabled} onClick={() => change({ action: "clear" })}>确认清空</Button>
                  <Button size="xs" variant="ghost" onClick={() => setClear(false)}>取消</Button>
                </div>
              ) : (
                <Button size="xs" variant="ghost" disabled={disabled || page.entries.length === 0} onClick={() => setClear(true)}>
                  <Trash2 className="size-3.5" /> 清空个人词库
                </Button>
              )}
            </div>
            <Table>
              <TableHeader><TableRow>
                <TableHead>词条</TableHead><TableHead>读音</TableHead><TableHead>语言</TableHead>
                <TableHead className="text-right whitespace-nowrap">学习次数</TableHead>
                <TableHead className="text-right">操作</TableHead>
              </TableRow></TableHeader>
              <TableBody>
                {page.entries.length === 0 && (
                  <TableRow><TableCell colSpan={5} className="py-8 text-center text-muted-foreground">还没有个人词条，可在上方手动收录。</TableCell></TableRow>
                )}
                {page.entries.map(({ key, retained, legacy, explicit, ordinary }) => (
                  <TableRow key={JSON.stringify(key)}>
                    <TableCell className="max-w-40 break-all font-medium">
                      {key.text} {retained ? <Badge variant="secondary">手动</Badge> : legacy && <Badge variant="outline">已迁移</Badge>}
                    </TableCell>
                    <TableCell className="max-w-48 font-mono text-muted-foreground">{key.reading.join(" ")}</TableCell>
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
