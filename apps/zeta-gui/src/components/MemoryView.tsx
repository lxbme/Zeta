import { useMemo, useState } from "react";
import { Save, Search, Trash2 } from "lucide-react";
import type { MemoryEntryDto } from "../types";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "./ui/table";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "./ui/tabs";

interface Props {
  entries: MemoryEntryDto[];
  wordsPath: string;
  wordsContent: string;
  savingWords: boolean;
  onWordsChange: (content: string) => void;
  onSaveWords: () => void;
  onForget: (raw: string) => void;
  onClearAll: () => void;
}

export function MemoryView({
  entries,
  wordsPath,
  wordsContent,
  savingWords,
  onWordsChange,
  onSaveWords,
  onForget,
  onClearAll,
}: Props) {
  const [query, setQuery] = useState("");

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
    <Tabs defaultValue="memory" className="flex flex-col">
      <div className="flex items-center justify-between px-5 py-3 border-b border-zinc-800/80">
        <TabsList>
          <TabsTrigger value="memory">纠错记忆 ({entries.length})</TabsTrigger>
          <TabsTrigger value="lexicon">自定义词库 ({wordLines} 词)</TabsTrigger>
        </TabsList>
        <span className="text-[11px] text-zinc-500">
          温和平滑权重 · 仅在 Alt+⌫ / Tab 显式纠错后记录
        </span>
      </div>

      <TabsContent value="memory" className="flex flex-col">
        <div className="flex items-center justify-between gap-3 px-5 py-3 border-b border-zinc-800/80">
          <div className="relative w-72">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-zinc-500" />
            <Input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="搜索原拼音、偏好词或场景..."
              className="pl-8"
            />
          </div>
          <Button
            size="sm"
            variant="destructive"
            disabled={entries.length === 0}
            onClick={onClearAll}
          >
            <Trash2 className="w-3 h-3" />
            清空记忆
          </Button>
        </div>

        <Table>
          <TableHeader>
            <TableRow className="hover:bg-transparent">
              <TableHead className="pl-5">原输入</TableHead>
              <TableHead>偏好词</TableHead>
              <TableHead>语言</TableHead>
              <TableHead>应用类别</TableHead>
              <TableHead className="text-right">强化次数</TableHead>
              <TableHead className="pr-5 text-right w-24">操作</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {filtered.length === 0 ? (
              <TableRow className="hover:bg-transparent">
                <TableCell colSpan={6} className="py-12 text-center text-zinc-500">
                  {entries.length === 0 ? "暂无持久化纠错记忆" : "无匹配记录"}
                </TableCell>
              </TableRow>
            ) : (
              filtered.map((entry) => (
                <TableRow key={`${entry.app_category}:${entry.raw_input}:${entry.preferred_text}`}>
                  <TableCell className="pl-5 font-mono text-zinc-300">{entry.raw_input}</TableCell>
                  <TableCell className="font-medium text-zinc-100">{entry.preferred_text}</TableCell>
                  <TableCell>
                    <Badge
                      variant={
                        entry.preferred_lang === "chinese"
                          ? "info"
                          : entry.preferred_lang === "english"
                            ? "secondary"
                            : "warning"
                      }
                    >
                      {entry.preferred_lang}
                    </Badge>
                  </TableCell>
                  <TableCell className="font-mono text-[11px] text-zinc-500">
                    {entry.app_category}
                  </TableCell>
                  <TableCell className="text-right font-mono tabular-nums text-zinc-300">
                    ×{entry.count}
                  </TableCell>
                  <TableCell className="pr-5 text-right">
                    <Button
                      size="xs"
                      variant="ghost"
                      onClick={() => onForget(entry.raw_input)}
                      className="text-zinc-400 hover:text-red-400"
                    >
                      忘记
                    </Button>
                  </TableCell>
                </TableRow>
              ))
            )}
          </TableBody>
        </Table>
      </TabsContent>

      <TabsContent value="lexicon" className="flex flex-col">
        <div className="flex items-center justify-between gap-3 px-5 py-3 border-b border-zinc-800/80">
          <div className="font-mono text-[11px] text-zinc-400 truncate">
            {wordsPath || "~/.config/zeta/user_words.txt"}
          </div>
          <Button size="sm" onClick={onSaveWords} disabled={savingWords}>
            <Save className="w-3 h-3" />
            {savingWords ? "保存中..." : "保存并热重载"}
          </Button>
        </div>
        <div className="p-5">
          <textarea
            value={wordsContent}
            onChange={(e) => onWordsChange(e.target.value)}
            spellCheck={false}
            rows={18}
            placeholder="# 每行一个自定义英文/项目专有词，# 开头为注释"
            className="w-full rounded-md border border-zinc-800 bg-zinc-950 p-3.5 font-mono text-xs leading-relaxed text-zinc-200 focus:border-zinc-600 focus:outline-none resize-y"
          />
        </div>
      </TabsContent>
    </Tabs>
  );
}
