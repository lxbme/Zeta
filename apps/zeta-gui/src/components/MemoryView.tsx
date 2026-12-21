import { useMemo, useState } from "react";
import { Save, Search, Trash2 } from "lucide-react";
import type { MemoryEntryDto } from "../types";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { PersonalDictionary } from "./PersonalDictionary";
import { SettingsGroup } from "./ui/settings-list";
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
          <TabsList aria-label="词库类型" className="h-auto flex-wrap">
            <TabsTrigger value="personal">个人词库</TabsTrigger>
            <TabsTrigger value="memory">纠错记忆</TabsTrigger>
            <TabsTrigger value="lexicon">自定义热词 ({wordLines})</TabsTrigger>
          </TabsList>
        </div>

        <TabsContent value="personal">
          <PersonalDictionary />
        </TabsContent>

        <TabsContent value="memory">
          <p className="mb-3 px-3 text-xs text-muted-foreground">
            显示最近 80 条纠错记录。忘记同一原输入会清除它在所有场景下的偏好，个人词库和热词不受影响。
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
                  <span className="text-[12px] text-red-400">清空所有纠错记录，包括未显示的记录？</span>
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
                  清空记忆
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
                      {legacyUnavailable ? "暂时无法读取纠错记忆，请检查本地服务。" :
                        entries.length === 0 ? "暂无持久化纠错记忆" : "无匹配记录"}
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
