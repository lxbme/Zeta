//! ZET v1, all integers little-endian. The fixed header holds magic, version,
//! byte-order tag, SHA-256 of the section table and payload, then six contiguous
//! (offset, length) pairs in bytes. No native usize, padding or floats on disk.
//! Sections are the canonical syllable table, breadth-first trie, word records,
//! UTF-8 pool, reading IDs, and sorted (previous, current, count) records.
//! Version 1 imports explicitly aligned Mandarin lexemes only.

use std::{fs, ops::Range, path::Path};

use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{Lang, LexemeKey, Model, SYLLABLES, SyllableId, key::canonical_syllable};

const MAGIC: &[u8; 4] = b"ZETA";
const VERSION: u32 = 1;
const ENDIAN: u32 = 0x01020304;
const TABLE: usize = 12 + 32;
const SECTIONS: usize = 6;
const HEADER: usize = TABLE + SECTIONS * 8;

#[derive(Debug, Error)]
pub enum AssetError {
    #[error("asset I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid manifest: {0}")]
    Manifest(#[from] toml::de::Error),
    #[error("invalid lexical source: {0}")]
    Source(&'static str),
    #[error("invalid lexical bundle: {0}")]
    Invalid(&'static str),
    #[error("lexical asset exceeds numeric limits")]
    Overflow,
}

/// Transient, scoped to one immutable Bundle. Persist LexemeKey instead.
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WordId(pub u32);

pub(crate) struct Word {
    pub key: LexemeKey,
    pub frequency: Option<u64>,
}

pub(crate) fn word_id(words: &[Word], key: &LexemeKey) -> Option<WordId> {
    let i = words.binary_search_by(|word| word.key.cmp(key)).ok()?;
    Some(WordId(i.try_into().ok()?))
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub struct Bundle {
    digest: String,
    words: Vec<Word>,
    nodes: Vec<Node>,
    model: Model,
}

impl Bundle {
    pub fn open(path: &Path) -> Result<Self, AssetError> {
        Self::decode(&fs::read(path)?)
    }

    pub fn digest(&self) -> &str {
        &self.digest
    }

    pub fn syllable(&self, spelling: &str) -> Option<SyllableId> {
        let spelling = canonical_syllable(spelling)?;
        Some(SyllableId(SYLLABLES.binary_search(&spelling).ok()? as u16))
    }

    pub fn word_id(&self, key: &LexemeKey) -> Option<WordId> {
        word_id(&self.words, key)
    }

    pub fn key(&self, id: WordId) -> Option<&LexemeKey> {
        self.words.get(id.0 as usize).map(|w| &w.key)
    }

    pub fn frequency(&self, id: WordId) -> Option<u64> {
        self.words.get(id.0 as usize)?.frequency
    }

    pub fn model(&self) -> &Model {
        &self.model
    }

    pub fn root(&self) -> TrieCursor<'_> {
        TrieCursor {
            nodes: &self.nodes,
            current: &self.nodes[0],
        }
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, AssetError> {
        let [spellings, trie, mut records, mut text, mut ids, mut counts] = sections(bytes)?;
        if spellings != SYLLABLES.join("\0").as_bytes() {
            return Err(AssetError::Invalid("syllable table"));
        }
        let mut words: Vec<Word> = Vec::new();
        while !records.is_empty() {
            // Lengths consume each pool once, in canonical word order.
            let size = read_u32(&mut records)? as usize;
            let len = read_u32(&mut records)? as usize;
            let frequency = u64::from_le_bytes(array(&mut records)?);
            let surface = std::str::from_utf8(take(&mut text, size)?)
                .map_err(|_| AssetError::Invalid("UTF-8"))?;
            if surface.chars().count() != len {
                return Err(AssetError::Invalid("reading alignment"));
            }
            let mut reading = Vec::new();
            for _ in 0..len {
                let id = u16::from_le_bytes(array(&mut ids)?);
                reading.push(
                    *SYLLABLES
                        .get(id as usize)
                        .ok_or(AssetError::Invalid("syllable ID"))?,
                );
            }
            let key = LexemeKey::new(Lang::Chinese, &reading, surface)
                .map_err(|_| AssetError::Invalid("word key"))?;
            if words.last().is_some_and(|w| w.key >= key) {
                return Err(AssetError::Invalid("unsorted or duplicate words"));
            }
            words.push(Word {
                key,
                frequency: (frequency != u64::MAX).then_some(frequency),
            });
        }
        if words.is_empty() || !text.is_empty() || !ids.is_empty() {
            return Err(AssetError::Invalid("word pools"));
        }

        // Compare every node to its canonical ranges before exposing cursors.
        // Even a recomputed checksum cannot make a cycle or stale ID valid.
        let nodes = build_trie(&words)?;
        if !nodes.iter().flat_map(Node::bytes).eq(trie.iter().copied()) {
            return Err(AssetError::Invalid("prefix tree"));
        }
        let mut pairs = Vec::new();
        let mut last = None;
        while !counts.is_empty() {
            let left = WordId(read_u32(&mut counts)?);
            let right = WordId(read_u32(&mut counts)?);
            let count = u64::from_le_bytes(array(&mut counts)?);
            if left.0 as usize >= words.len()
                || right.0 as usize >= words.len()
                || count == 0
                || last >= Some((left, right))
            {
                return Err(AssetError::Invalid("bigram reference or order"));
            }
            pairs.push((left, right, count));
            last = Some((left, right));
        }
        let model = Model::new(&words, &pairs);
        Ok(Self {
            digest: digest(bytes),
            words,
            nodes,
            model,
        })
    }
}

#[derive(Copy, Clone)]
pub struct TrieCursor<'a> {
    nodes: &'a [Node],
    current: &'a Node,
}

impl TrieCursor<'_> {
    pub fn step(self, id: SyllableId) -> Option<Self> {
        let children =
            &self.nodes[self.current.children.start as usize..self.current.children.end as usize];
        let i = children
            .binary_search_by_key(&u32::from(id.0), |node| node.label)
            .ok()?;
        Some(Self {
            nodes: self.nodes,
            current: &children[i],
        })
    }

    pub fn has_children(self) -> bool {
        !self.current.children.is_empty()
    }

    pub fn terminals(self) -> impl ExactSizeIterator<Item = WordId> {
        self.current.terminals.clone().map(WordId)
    }
}

struct Node {
    label: u32,
    children: Range<u32>,
    terminals: Range<u32>,
}

impl Node {
    fn bytes(&self) -> impl Iterator<Item = u8> {
        [
            self.label,
            self.children.start,
            self.children.end,
            self.terminals.start,
            self.terminals.end,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
    }
}

fn narrow(n: usize) -> Result<u32, AssetError> {
    n.try_into().map_err(|_| AssetError::Overflow)
}

// A pending node's terminal range initially includes all of its descendants.
// In sorted reading order exact words precede the contiguous child groups.
fn build_trie(words: &[Word]) -> Result<Vec<Node>, AssetError> {
    let mut nodes = vec![Node {
        label: u32::MAX,
        children: 0..0,
        terminals: 0..narrow(words.len())?,
    }];
    let mut level = 0..1;
    let mut depth = 0;
    while !level.is_empty() {
        let next = level.end;
        for index in level {
            let range = nodes[index].terminals.clone();
            let mut pos = range.start as usize;
            let end = range.end as usize;
            while pos < end && words[pos].key.reading().len() == depth {
                pos += 1;
            }
            nodes[index].terminals.end = narrow(pos)?;
            let first = narrow(nodes.len())?;
            while pos < end {
                let start = pos;
                let spelling = words[pos].key.reading()[depth];
                while pos < end && words[pos].key.reading()[depth] == spelling {
                    pos += 1;
                }
                let label = SYLLABLES
                    .binary_search(&spelling)
                    .map_err(|_| AssetError::Invalid("syllable"))?;
                nodes.push(Node {
                    label: narrow(label)?,
                    children: 0..0,
                    terminals: narrow(start)?..narrow(pos)?,
                });
            }
            nodes[index].children = first..narrow(nodes.len())?;
        }
        level = next..nodes.len();
        depth += 1;
    }
    Ok(nodes)
}

pub(crate) fn encode(
    words: &[Word],
    pairs: &[(WordId, WordId, u64)],
) -> Result<Vec<u8>, AssetError> {
    let mut data = Vec::with_capacity(HEADER);
    data.extend(MAGIC);
    data.extend(VERSION.to_le_bytes());
    data.extend(ENDIAN.to_le_bytes());
    data.resize(HEADER, 0);
    let mut start = HEADER;
    let mut finish = |data: &mut Vec<u8>, i: usize| -> Result<(), AssetError> {
        let pos = TABLE + i * 8;
        let len = narrow(data.len() - start)?;
        data[pos..pos + 4].copy_from_slice(&narrow(start)?.to_le_bytes());
        data[pos + 4..pos + 8].copy_from_slice(&len.to_le_bytes());
        start = data.len();
        Ok(())
    };
    data.extend(SYLLABLES.join("\0").as_bytes());
    finish(&mut data, 0)?;
    for node in build_trie(words)? {
        data.extend(node.bytes());
    }
    finish(&mut data, 1)?;
    for w in words {
        data.extend(narrow(w.key.text().len())?.to_le_bytes());
        data.extend(narrow(w.key.reading().len())?.to_le_bytes());
        data.extend(w.frequency.unwrap_or(u64::MAX).to_le_bytes());
    }
    finish(&mut data, 2)?;
    for w in words {
        data.extend(w.key.text().as_bytes());
    }
    finish(&mut data, 3)?;
    for w in words {
        for spelling in w.key.reading() {
            let id = SYLLABLES
                .binary_search(spelling)
                .map_err(|_| AssetError::Invalid("syllable"))?;
            data.extend(
                u16::try_from(id)
                    .map_err(|_| AssetError::Overflow)?
                    .to_le_bytes(),
            );
        }
    }
    finish(&mut data, 4)?;
    for &(left, right, count) in pairs {
        data.extend(left.0.to_le_bytes());
        data.extend(right.0.to_le_bytes());
        data.extend(count.to_le_bytes());
    }
    finish(&mut data, 5)?;
    let checksum = Sha256::digest(&data[TABLE..]);
    data[12..TABLE].copy_from_slice(&checksum);
    Ok(data)
}

fn sections(bytes: &[u8]) -> Result<[&[u8]; SECTIONS], AssetError> {
    let mut cursor = bytes;
    if take(&mut cursor, 4)? != MAGIC
        || read_u32(&mut cursor)? != VERSION
        || read_u32(&mut cursor)? != ENDIAN
    {
        return Err(AssetError::Invalid("header"));
    }
    if take(&mut cursor, 32)? != &Sha256::digest(cursor)[..] {
        return Err(AssetError::Invalid("checksum"));
    }
    let mut pos = HEADER;
    let mut output = [&[][..]; SECTIONS];
    for section in &mut output {
        let start = read_u32(&mut cursor)? as usize;
        let len = read_u32(&mut cursor)? as usize;
        if start != pos {
            return Err(AssetError::Invalid("non-contiguous sections"));
        }
        pos = start.checked_add(len).ok_or(AssetError::Overflow)?;
        *section = bytes
            .get(start..pos)
            .ok_or(AssetError::Invalid("section length"))?;
    }
    if pos != bytes.len() {
        return Err(AssetError::Invalid("trailing bytes"));
    }
    Ok(output)
}

fn take<'a>(bytes: &mut &'a [u8], size: usize) -> Result<&'a [u8], AssetError> {
    let (head, tail) = bytes
        .split_at_checked(size)
        .ok_or(AssetError::Invalid("truncated record"))?;
    *bytes = tail;
    Ok(head)
}

fn array<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N], AssetError> {
    take(bytes, N)?
        .try_into()
        .map_err(|_| AssetError::Invalid("field size"))
}

fn read_u32(bytes: &mut &[u8]) -> Result<u32, AssetError> {
    Ok(u32::from_le_bytes(array(bytes)?))
}
