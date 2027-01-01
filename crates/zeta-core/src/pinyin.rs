use std::collections::{HashMap, HashSet};

/// The larger scan is reserved for explicit, single-syllable selection.
pub const CHARACTER_SCAN_LIMIT: usize = 512;

#[derive(Debug, Clone, PartialEq)]
pub struct PinyinCandidate {
    pub text: String,
    pub comment: Option<String>,
    /// Rank score in (0.0, 1.0], higher is better.
    pub score: f32,
}

/// Platform-agnostic pinyin decoding backend (implemented by `zeta-rime` via `librime`).
pub trait PinyinEngine: Send + Sync {
    /// Only backends with a private, rebuildable learning dictionary opt in.
    fn supports_word_learning(&self) -> bool {
        false
    }

    /// Replay a confirmed manual choice. Returns true only for a new entry.
    fn learn_word(&self, _syllables: &[&str], _text: &str) -> anyhow::Result<bool> {
        anyhow::bail!("manual word learning unavailable")
    }

    /// Remove a previously learned word. False means it was already absent.
    fn forget_word(&self, _syllables: &[&str], _text: &str) -> anyhow::Result<bool> {
        anyhow::bail!("manual word learning unavailable")
    }

    fn clear_learned_words(&self) -> anyhow::Result<()> {
        anyhow::bail!("manual word learning unavailable")
    }

    fn query(&self, raw_pinyin: &str, limit: usize) -> Vec<PinyinCandidate>;
    /// Full phrases and leading words for manual composition. Each Han character
    /// consumes one syllable. Decoders with native prefix results can use one lookup.
    fn query_words(&self, syllables: &[&str]) -> Vec<String> {
        let mut words = Vec::new();
        for count in (2..=syllables.len())
            .rev()
            .filter(|&n| n <= 4 || n == syllables.len())
        {
            words.extend(
                self.query(&syllables[..count].concat(), 9)
                    .into_iter()
                    .map(|c| c.text)
                    .filter(|text| {
                        text.chars().count() == count && text.chars().all(crate::context::is_han)
                    }),
            );
        }
        words
    }

    /// Character menu for one exact syllable. Never used during automatic decoding.
    fn query_characters(&self, syllable: &str) -> Vec<char> {
        if !crate::lexicon::is_pinyin_syllable(syllable) {
            return Vec::new();
        }
        unique_characters(
            self.query(syllable, CHARACTER_SCAN_LIMIT)
                .into_iter()
                .map(|c| c.text),
        )
    }
    fn name(&self) -> &'static str;
    fn bigrams(&self) -> Option<std::sync::Arc<PinyinBigrams>> {
        None
    }
}

/// Preserve decoder order while excluding phrases, symbols and duplicate readings.
pub fn unique_characters(texts: impl Iterator<Item = String>) -> Vec<char> {
    let mut seen = HashSet::new();
    texts
        .filter_map(|text| {
            let mut chars = text.chars();
            let ch = chars.next()?;
            (chars.next().is_none() && crate::context::is_han(ch) && seen.insert(ch)).then_some(ch)
        })
        .collect()
}

/// Compact, immutable syllable pair priors shared by all sessions.
/// Keep only the highest frequency for homophones in the Rime base dictionary.
pub struct PinyinBigrams(Vec<u8>);

impl PinyinBigrams {
    pub fn from_dictionary(data: &str) -> Self {
        use crate::lexicon::SYLLABLES;
        let mut values = vec![0; SYLLABLES.len().pow(2)];
        for line in data.lines().filter(|s| !s.starts_with('#')) {
            let mut cols = line.split('\t').skip(1);
            let Some((a, b)) = cols.next().and_then(|s| s.split_once(' ')) else {
                continue;
            };
            if b.contains(' ') {
                continue;
            }
            let Some(freq) = cols.next().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let (Ok(i), Ok(j)) = (SYLLABLES.binary_search(&a), SYLLABLES.binary_search(&b)) else {
                continue;
            };
            let slot = &mut values[i * SYLLABLES.len() + j];
            *slot = (*slot).max(match freq {
                400_000.. => 38,
                100_000.. => 30,
                30_000.. => 21,
                10_000.. => 13,
                3_000.. => 7,
                _ => 0,
            });
        }
        Self(values)
    }

    pub(crate) fn score(&self, a: usize, b: usize) -> i32 {
        self.0[a * crate::lexicon::SYLLABLES.len() + b] as i32
    }
}

/// Deterministic lightweight pinyin engine for unit tests & offline fallback.
#[derive(Debug, Clone)]
pub struct MockPinyinEngine {
    entries: HashMap<String, Vec<String>>,
}

impl Default for MockPinyinEngine {
    fn default() -> Self {
        let mut entries: HashMap<String, Vec<String>> = HashMap::new();
        let pairs: &[(&str, &[&str])] = &[
            ("xi'an", &["西安"]),
            ("meitian", &["每天"]),
            ("you", &["有"]),
            ("xiao", &["小"]),
            ("qu", &["去"]),
            ("chengdu", &["程度", "成都"]),
            ("hunshu", &["混熟", "混输"]),
            ("yong", &["用"]),
            ("shiyong", &["使用"]),
            ("shiyongjs", &["实用技术"]),
            ("open", &["哦喷"]),
            ("dayin", &["打印", "大印"]),
            ("de", &["的", "得"]),
            ("zhi", &["只", "知", "值"]),
            ("qingwei", &["轻微", "请为"]),
            ("bangwoyouhuazhege", &["帮我优化这个"]),
            ("bimianchongfuqingqiu", &["避免重复请求"]),
            ("bianxiedanyuanceshi", &["编写单元测试"]),
            ("shuchu", &["输出"]),
            ("xianzai", &["现在"]),
            ("an", &["按", "安"]),
            ("xianzaishijian", &["现在是见", "现在时间"]),
            ("nihaoshijie", &["你好世界"]),
            ("niahoshijie", &["你啊红世界"]),
            ("nihao", &["你好", "拟好"]),
            ("xiufu", &["修复", "修补"]),
            ("zhege", &["这个", "折个"]),
            ("zenme", &["怎么"]),
            ("wo", &["我"]),
            ("woxielege", &["我写了个", "我写了歌"]),
            ("jiaoben", &["脚本", "教本"]),
            ("kaifa", &["开发", "开法"]),
            ("shurufa", &["输入法"]),
            ("ceshi", &["测试", "侧室"]),
            ("wenti", &["问题", "文体"]),
            ("baocuo", &["报错", "包错"]),
            ("hanshu", &["函数", "寒暑"]),
            ("bianliang", &["变量"]),
            ("zhushi", &["注释", "注视"]),
            ("daima", &["代码", "带吗"]),
            ("he", &["和", "喝", "河"]),
            ("ai", &["爱", "矮", "哀"]),
            ("can", &["参", "残", "餐"]),
            ("main", &["买呢", "麦呢"]),
            ("aaa", &["啊啊啊"]),
            ("shijian", &["时间", "事件"]),
            ("jiejue", &["解决"]),
            ("yige", &["一个"]),
            ("xuyao", &["需要"]),
            ("keyi", &["可以"]),
            ("zhongwen", &["中文"]),
            ("yingwen", &["英文"]),
            ("qiehuan", &["切换"]),
            ("zhuangtai", &["状态"]),
            ("huancun", &["缓存"]),
            ("yanchi", &["延迟"]),
            ("moxing", &["模型"]),
            ("peizhi", &["配置"]),
            ("rizhi", &["日志"]),
            ("tijiao", &["提交"]),
            ("fenzhi", &["分支"]),
            ("hebing", &["合并"]),
            ("qingqiu", &["请求"]),
            ("jiekou", &["接口"]),
            ("shuju", &["数据"]),
            ("fuwu", &["服务"]),
            ("bendide", &["本地的"]),
            ("yuancheng", &["远程"]),
            ("dangqiande", &["当前的"]),
            ("shiduoshao", &["是多少"]),
            ("nimaide", &["你买的", "你卖的"]),
            ("daolema", &["到了吗"]),
            ("banben", &["版本"]),
            ("woyongdeshi", &["我用的是"]),
            ("zenmeyang", &["怎么样"]),
            ("nian", &["年"]),
            ("kanyixianidiannaode", &["看一下你电脑的"]),
            ("zhanyongliang", &["占用量"]),
            ("make", &["马克"]),
            ("mini", &["迷你"]),
        ];
        for (k, vs) in pairs {
            entries.insert((*k).to_string(), vs.iter().map(|s| (*s).to_string()).collect());
        }
        Self { entries }
    }
}

impl PinyinEngine for MockPinyinEngine {
    fn query(&self, raw_pinyin: &str, limit: usize) -> Vec<PinyinCandidate> {
        let key = raw_pinyin.to_ascii_lowercase();
        let Some(items) = self.entries.get(&key) else {
            return Vec::new();
        };
        items
            .iter()
            .take(limit)
            .enumerate()
            .map(|(idx, text)| PinyinCandidate {
                text: text.clone(),
                comment: None,
                score: (0.95 - idx as f32 * 0.08).max(0.1),
            })
            .collect()
    }

    fn name(&self) -> &'static str {
        "mock"
    }
}
