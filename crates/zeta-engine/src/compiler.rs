//! Explicit source formats only. Never infer pronunciations or count adjacent
//! dictionary lines as training data. Source hashes belong in BuildReport, so
//! row order, timestamps and local paths cannot affect the compiled bytes.

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{
    AssetError, Bundle, Lang, LexemeKey, WordId,
    asset::{Word, digest, encode, word_id},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(default)]
    pub release: bool,
    sources: Vec<Source>,
    #[serde(skip)]
    path: PathBuf,
}

impl Manifest {
    /// Resolve relative sources from the containing directory, independent of cwd.
    pub fn load(path: &Path) -> Result<Self, AssetError> {
        let mut manifest: Self = toml::from_str(&fs::read_to_string(path)?)?;
        manifest.path = std::path::absolute(path)?;
        Ok(manifest)
    }
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Format {
    Lexicon,
    Rime,
    Pairs,
    Segmented,
}

impl Format {
    fn dictionary(self) -> bool {
        matches!(self, Self::Lexicon | Self::Rime)
    }

    fn fields(self) -> &'static str {
        match self {
            Self::Lexicon | Self::Rime => "surface, reading, optional frequency",
            Self::Pairs => "left surface, left reading, right surface, right reading, count",
            Self::Segmented => "one sentence per line, whitespace-separated unambiguous surfaces",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Source {
    path: PathBuf,
    format: Format,
    #[serde(default)]
    source: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    license: String,
    #[serde(default)]
    redistributable: bool,
    #[serde(skip_serializing)]
    sha256: Option<String>,
    #[serde(default = "one")]
    scale: u64,
}

fn one() -> u64 {
    1
}

impl Source {
    fn cleared(&self) -> bool {
        self.redistributable
            && self.sha256.is_some()
            && [&self.source, &self.version, &self.license]
                .iter()
                .all(|s| {
                    !matches!(
                        s.trim().to_ascii_lowercase().as_str(),
                        "" | "unknown"
                            | "unspecified"
                            | "unverified"
                            | "none"
                            | "n/a"
                            | "noassertion"
                    )
                })
    }
}

#[derive(Debug, Serialize)]
pub struct Rejection {
    pub line: usize,
    pub reason: &'static str,
}

#[derive(Serialize)]
pub struct SourceReport {
    #[serde(flatten)]
    input: Source,
    pub fields: &'static str,
    pub sha256: String,
    pub accepted: usize,
    pub unknown_frequency: usize,
    pub rejection_counts: BTreeMap<&'static str, usize>,
    pub rejected: Vec<Rejection>,
}

#[derive(Serialize)]
pub struct BuildReport {
    pub sha256: String,
    pub words: usize,
    pub duplicates: usize,
    pub pairs: usize,
    pub unigram_only: bool,
    pub sources: Vec<SourceReport>,
}

enum Accepted {
    Known,
    UnknownFrequency,
}

impl SourceReport {
    fn new(source: &Source) -> Self {
        Self {
            input: source.clone(),
            fields: source.format.fields(),
            sha256: String::new(),
            accepted: 0,
            unknown_frequency: 0,
            rejection_counts: BTreeMap::new(),
            rejected: Vec::new(),
        }
    }

    fn read(
        &mut self,
        root: &Path,
        mut parse: impl FnMut(&str) -> Result<Accepted, &'static str>,
    ) -> Result<(), AssetError> {
        let bytes = fs::read(root.join(&self.input.path))?;
        self.sha256 = digest(&bytes);
        if self
            .input
            .sha256
            .as_ref()
            .is_some_and(|s| !s.eq_ignore_ascii_case(&self.sha256))
        {
            return Err(AssetError::Source("SHA-256 mismatch"));
        }
        let mut header = self.input.format == Format::Rime;
        for (index, raw) in bytes.split(|&b| b == b'\n').enumerate() {
            let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
            if header {
                header = raw != b"...";
                continue;
            }
            if raw.is_empty() || raw.starts_with(b"#") {
                continue;
            }
            let result = std::str::from_utf8(raw)
                .map_err(|_| "invalid UTF-8")
                .and_then(&mut parse);
            match result {
                Ok(status) => {
                    self.accepted += 1;
                    self.unknown_frequency +=
                        usize::from(matches!(status, Accepted::UnknownFrequency));
                }
                Err(reason) => {
                    *self.rejection_counts.entry(reason).or_default() += 1;
                    self.rejected.push(Rejection {
                        line: index + 1,
                        reason,
                    });
                }
            }
        }
        if header {
            return Err(AssetError::Source(
                "missing standalone Rime header terminator",
            ));
        }
        Ok(())
    }
}

fn key(text: &str, reading: &str) -> Result<LexemeKey, &'static str> {
    let syllables: Vec<_> = reading.split_whitespace().collect();
    if syllables.is_empty() || reading.bytes().all(|b| b.is_ascii_digit()) {
        return Err("missing reading");
    }
    let key =
        LexemeKey::new(Lang::Chinese, &syllables, text).map_err(|_| "invalid key or syllable")?;
    if text.chars().count() != syllables.len() {
        return Err("reading length mismatch");
    }
    Ok(key)
}

fn scaled(value: &str, scale: u64) -> Result<u64, &'static str> {
    let n = value.parse::<u64>().map_err(|_| "invalid count")?;
    n.checked_mul(scale)
        .filter(|&n| n != u64::MAX)
        .ok_or("count overflow")
}

fn dictionary(sources: &mut [SourceReport], root: &Path) -> Result<(Vec<Word>, usize), AssetError> {
    let mut words = Vec::new();
    for source in sources.iter_mut().filter(|s| s.input.format.dictionary()) {
        let scale = source.input.scale;
        source.read(root, |line| {
            let mut fields = line.split('\t');
            let text = fields.next().ok_or("missing surface")?;
            let reading = fields.next().ok_or("missing reading")?;
            let key = key(text, reading)?;
            let frequency = fields.next().map(|n| scaled(n, scale)).transpose()?;
            if fields.next().is_some() {
                return Err("extra fields");
            }
            words.push(Word { key, frequency });
            Ok(if frequency.is_some() {
                Accepted::Known
            } else {
                Accepted::UnknownFrequency
            })
        })?;
    }
    if words.is_empty() {
        return Err(AssetError::Source("no valid words"));
    }
    // Multiple copies of a lexeme are not independent corpus observations.
    // Keep the largest scaled weight, including an explicit zero over unknown.
    words.sort_unstable_by(|a, b| {
        a.key
            .cmp(&b.key)
            .then_with(|| b.frequency.cmp(&a.frequency))
    });
    let count = words.len();
    words.dedup_by(|a, b| a.key == b.key);
    let duplicates = count - words.len();
    u32::try_from(words.len()).map_err(|_| AssetError::Overflow)?;
    Ok((words, duplicates))
}

type Count = (WordId, WordId, u64);

fn corpus(
    sources: &mut [SourceReport],
    root: &Path,
    words: &[Word],
) -> Result<Vec<Count>, AssetError> {
    let mut surfaces = HashMap::new();
    if sources.iter().any(|s| s.input.format == Format::Segmented) {
        for (i, word) in words.iter().enumerate() {
            surfaces
                .entry(word.key.text())
                .and_modify(|id| *id = None)
                .or_insert(Some(WordId(i as u32)));
        }
    }
    let mut counts = BTreeMap::<(WordId, WordId), u64>::new();
    for source in sources.iter_mut().filter(|s| !s.input.format.dictionary()) {
        let format = source.input.format;
        let scale = source.input.scale;
        let mut overflow = false;
        source.read(root, |line| {
            let mut observe = |left, right, count| {
                let total = counts.entry((left, right)).or_default();
                match total.checked_add(count) {
                    Some(n) => *total = n,
                    None => overflow = true,
                }
            };
            if format == Format::Segmented {
                // Reject the whole ambiguous sentence. Never link across a gap.
                let ids = line
                    .split_whitespace()
                    .map(|s| {
                        surfaces
                            .get(s)
                            .ok_or("unknown surface")?
                            .ok_or("ambiguous reading")
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if ids.len() < 2 {
                    return Err("missing adjacent words");
                }
                for pair in ids.windows(2) {
                    observe(pair[0], pair[1], scale);
                }
            } else {
                let fields = line.split('\t').collect::<Vec<_>>();
                let [left, lread, right, rread, n] = fields.as_slice() else {
                    return Err("expected five fields");
                };
                let left = word_id(words, &key(left, lread)?).ok_or("unknown left key")?;
                let right = word_id(words, &key(right, rread)?).ok_or("unknown right key")?;
                let count = scaled(n, scale)?;
                if count == 0 {
                    return Err("zero pair count");
                }
                observe(left, right, count);
            }
            Ok(Accepted::Known)
        })?;
        if overflow {
            return Err(AssetError::Overflow);
        }
    }
    Ok(counts
        .into_iter()
        .map(|((left, right), n)| (left, right, n))
        .collect())
}

/// Write only a verified bundle. The caller can persist the separate JSON
/// provenance report without leaking source paths into the runtime asset.
pub fn compile(input: &Manifest, out: &Path) -> Result<BuildReport, AssetError> {
    if input.release && !input.sources.iter().all(Source::cleared) {
        return Err(AssetError::Source(
            "release requires pinned, attributed, redistributable sources",
        ));
    }
    if input.sources.iter().any(|s| s.scale == 0) {
        return Err(AssetError::Source("scale must be positive"));
    }
    let root = input.path.parent().unwrap_or(Path::new("."));
    if out.try_exists()? {
        let output = out.canonicalize()?;
        for path in std::iter::once(input.path.clone())
            .chain(input.sources.iter().map(|source| root.join(&source.path)))
        {
            if output == path.canonicalize()? {
                return Err(AssetError::Source("output overlaps build input"));
            }
        }
    }
    let mut sources = input
        .sources
        .iter()
        .map(SourceReport::new)
        .collect::<Vec<_>>();
    let (words, duplicates) = dictionary(&mut sources, root)?;
    let pairs = corpus(&mut sources, root, &words)?;
    let bytes = encode(&words, &pairs)?;
    let mut report = BuildReport {
        sha256: String::new(),
        words: words.len(),
        duplicates,
        pairs: pairs.len(),
        unigram_only: pairs.is_empty(),
        sources,
    };
    drop(words);
    drop(pairs);
    report.sha256 = Bundle::decode(&bytes)?.digest().to_owned();
    let mut file = NamedTempFile::new_in(out.parent().unwrap_or(Path::new(".")))?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    file.persist(out).map_err(|e| e.error)?;
    Ok(report)
}
