//! Token counting and budget-bounded string slicing without bundled
//! vocabulary data.
//!
//! Core chunking talks only to `Tokenizer`. `HeuristicTokenizer` estimates
//! token counts in pure code with zero downloads; `TiktokenTokenizer` and
//! `HfJsonTokenizer` count with the vocabulary of a `.tiktoken` or
//! Hugging Face `tokenizer.json` file loaded at runtime; and a foreign binding
//! (`ffi`) can also implement `Tokenizer` directly.
//!
//! The loaded tokenizers apply the file's own merges, word pieces or unigram scores to text that is
//! split approximately the way the model's reference tokenizer splits it. A count can therefore
//! differ from the reference by a few tokens where the two split differently:
//! - `.tiktoken` and ByteLevel BPE files share one splitter modeled on `cl100k_base`'s pattern. It
//!   keeps a space separate from the punctuation after it, and makes none of `o200k_base`'s splits
//!   at a change of case.
//! - Of a `tokenizer.json`'s normalizers, only BERT's `lowercase` flag is applied: no accent
//!   stripping, no Unicode normalization.
//! - A Unigram (SentencePiece) model treats only spaces as word breaks: a tab or a newline is
//!   counted as one more character.

use rknit_api::contract::{decode_base64, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// The runtime file formats the built-in tokenizer loaders read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenizerFormat {
    /// OpenAI `.tiktoken` lines: `<base64_token_bytes> <rank>`.
    Tiktoken,
    /// Hugging Face `tokenizer.json` (BPE, WordPiece, or Unigram).
    HuggingFaceJson,
}

/// Counts tokens and finds UTF-8 slice boundaries within a token budget.
pub trait Tokenizer: Send + Sync {
    /// Identifier recorded on each chunk (`"heuristic"`, `"cl100k_base"`,
    /// `"bge-m3"`, or a custom runner's name).
    fn name(&self) -> &str;

    /// Number of tokens in `text`.
    fn count(&self, text: &str) -> usize;

    /// Largest UTF-8 character-boundary byte index `<= text.len()` whose
    /// prefix `text[..end]` fits in `max_tokens`. Advances by at least one
    /// character when `max_tokens > 0` and `text` is non-empty so splitting
    /// always makes forward progress.
    fn prefix_within(&self, text: &str, max_tokens: usize) -> usize {
        if text.is_empty() || max_tokens == 0 {
            return 0;
        }
        if self.count(text) <= max_tokens {
            return text.len();
        }
        match longest_prefix_within(text, max_tokens, |prefix| self.count(prefix)) {
            0 => text.chars().next().map_or(0, char::len_utf8),
            end => end,
        }
    }

    /// Smallest UTF-8 character-boundary byte index `<= text.len()` whose
    /// suffix `text[start..]` fits in `max_tokens`.
    fn suffix_within(&self, text: &str, max_tokens: usize) -> usize {
        if text.is_empty() || max_tokens == 0 {
            return text.len();
        }
        if self.count(text) <= max_tokens {
            return 0;
        }
        let boundaries: Vec<usize> = text
            .char_indices()
            .map(|(idx, _)| idx)
            .chain(std::iter::once(text.len()))
            .collect();
        let mut low = 0usize;
        let mut high = boundaries.len() - 1;
        let mut best = text.len();
        while low <= high {
            let mid = low + (high - low) / 2;
            let start = boundaries[mid];
            if self.count(&text[start..]) <= max_tokens {
                best = start;
                if mid == 0 {
                    break;
                }
                high = mid - 1;
            } else {
                low = mid + 1;
            }
        }
        best
    }
}

/// Pure-code token estimator requiring zero vocabulary data.
///
/// Models subword splits on long identifiers, 1–3 digit numeric groupings,
/// CJK/ideograph single-character tokens, and repeated punctuation runs.
#[derive(Debug, Clone)]
pub struct HeuristicTokenizer;

fn is_cjk_or_kana(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2EBFF
    )
}

impl Tokenizer for HeuristicTokenizer {
    fn name(&self) -> &str {
        "heuristic"
    }

    fn count(&self, text: &str) -> usize {
        let mut tokens = 0usize;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c.is_whitespace() {
                // Newlines beyond a single space-like separator often form a token
                let mut newlines = usize::from(c == '\n');
                while let Some(&next) = chars.peek() {
                    if next.is_whitespace() {
                        if next == '\n' {
                            newlines += 1;
                        }
                        chars.next();
                    } else {
                        break;
                    }
                }
                if newlines >= 2 {
                    tokens += 1;
                }
            } else if is_cjk_or_kana(c) {
                tokens += 1;
            } else if c.is_alphabetic() {
                let mut len = 1usize;
                while let Some(&next) = chars.peek() {
                    if next.is_alphabetic() && !is_cjk_or_kana(next) {
                        len += 1;
                        chars.next();
                    } else {
                        break;
                    }
                }
                // Short words (1-5 chars) are 1 token; longer words add 1 token per 5 chars
                tokens += 1 + len.saturating_sub(1) / 5;
            } else if c.is_numeric() {
                let mut digits = 1usize;
                while let Some(&next) = chars.peek() {
                    if next.is_numeric() {
                        digits += 1;
                        chars.next();
                    } else {
                        break;
                    }
                }
                tokens += digits.div_ceil(3);
            } else {
                let mut run = 1usize;
                while let Some(&next) = chars.peek() {
                    if next == c {
                        run += 1;
                        chars.next();
                    } else {
                        break;
                    }
                }
                tokens += run.div_ceil(4);
            }
        }
        tokens
    }
}

/// Constructs a runtime tokenizer from raw `.tiktoken` or `tokenizer.json` bytes.
pub fn load_tokenizer(name: impl Into<String>, format: TokenizerFormat, bytes: &[u8]) -> Result<Box<dyn Tokenizer>> {
    let name = name.into();
    match format {
        TokenizerFormat::Tiktoken => Ok(Box::new(TiktokenTokenizer::from_bytes(name, bytes)?)),
        TokenizerFormat::HuggingFaceJson => Ok(Box::new(HfJsonTokenizer::from_bytes(name, bytes)?)),
    }
}

/// Auto-detects `HuggingFaceJson` (starts with `{`) versus `Tiktoken` lines.
pub fn load_tokenizer_auto(name: impl Into<String>, bytes: &[u8]) -> Result<Box<dyn Tokenizer>> {
    let trimmed = bytes.iter().copied().find(|b| !b.is_ascii_whitespace());
    let format = match trimmed {
        Some(b'{') => TokenizerFormat::HuggingFaceJson,
        _ => TokenizerFormat::Tiktoken,
    };
    load_tokenizer(name, format, bytes)
}

/// Standard byte-pair merge count over a single pre-tokenized piece.
fn bpe_piece_count(piece: &[u8], ranks: &HashMap<Vec<u8>, u32>) -> usize {
    if piece.is_empty() {
        return 0;
    }
    if piece.len() == 1 || ranks.contains_key(piece) {
        return 1;
    }
    // Cap worst-case quadratic merge on huge unsegmented byte blobs (e.g. minified base64)
    if piece.len() > 192 {
        return piece.chunks(128).map(|part| bpe_piece_count(part, ranks)).sum();
    }
    let mut parts: Vec<std::ops::Range<usize>> = (0..piece.len()).map(|i| i..i + 1).collect();
    while parts.len() > 1 {
        let mut best_idx = None;
        let mut best_rank = u32::MAX;
        for i in 0..parts.len() - 1 {
            let merged = &piece[parts[i].start..parts[i + 1].end];
            if let Some(&rank) = ranks.get(merged) {
                if rank < best_rank {
                    best_rank = rank;
                    best_idx = Some(i);
                }
            }
        }
        match best_idx {
            Some(i) => {
                parts[i] = parts[i].start..parts[i + 1].end;
                parts.remove(i + 1);
            }
            None => break,
        }
    }
    parts.len()
}

/// Splits `text` into `cl100k_base`-style pre-tokenization spans (returning
/// `(start_byte, end_byte)` ranges covering `text` in order) without regex lookahead.
fn tiktoken_pieces(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < text.len() {
        let rest = &text[i..];
        // English contractions ('s, 't, 're, 've, 'm, 'll, 'd), case-insensitive
        if bytes[i] == b'\'' {
            let after = &rest[1..];
            let contraction_len = ["re", "ve", "ll", "RE", "VE", "LL"]
                .iter()
                .find(|p| after.starts_with(*p))
                .map(|_| 3)
                .or_else(|| {
                    ["s", "t", "m", "d", "S", "T", "M", "D"]
                        .iter()
                        .find(|p| after.starts_with(*p))
                        .map(|_| 2)
                });
            if let Some(len) = contraction_len {
                let next_char = rest[len..].chars().next();
                if !next_char.is_some_and(char::is_alphabetic) {
                    spans.push((i, i + len));
                    i += len;
                    continue;
                }
            }
        }

        let mut chars = rest.char_indices().peekable();
        let (_, first) = chars.next().unwrap();

        // Optional single non-newline, non-alphanumeric lead (often `' '` before a word) + letters
        if !matches!(first, '\r' | '\n') && !first.is_alphabetic() && !first.is_numeric() {
            if let Some(&(_, second)) = chars.peek() {
                if second.is_alphabetic() {
                    chars.next();
                    let mut end = rest.len();
                    while let Some(&(offset, ch)) = chars.peek() {
                        if ch.is_alphabetic() {
                            chars.next();
                        } else {
                            end = offset;
                            break;
                        }
                    }
                    spans.push((i, i + end));
                    i += end;
                    continue;
                }
            }
        }

        if first.is_alphabetic() {
            let mut end = rest.len();
            for (offset, ch) in chars {
                if !ch.is_alphabetic() {
                    end = offset;
                    break;
                }
            }
            spans.push((i, i + end));
            i += end;
        } else if first.is_numeric() {
            // 1 to 3 digits per piece
            let mut count = 1usize;
            let mut end = rest.len();
            for (offset, ch) in chars {
                if ch.is_numeric() && count < 3 {
                    count += 1;
                } else {
                    end = offset;
                    break;
                }
            }
            spans.push((i, i + end));
            i += end;
        } else if first.is_whitespace() {
            // Keep whitespace runs, leaving the final space attached to a following word when possible
            let mut ws_offsets = vec![(0usize, first)];
            let mut end = rest.len();
            for (offset, ch) in chars {
                if ch.is_whitespace() {
                    ws_offsets.push((offset, ch));
                } else {
                    end = offset;
                    break;
                }
            }
            let next_after = rest[end..].chars().next();
            if ws_offsets.len() > 1
                && ws_offsets.last().is_some_and(|&(_, ch)| ch == ' ')
                && next_after.is_some_and(|ch| !ch.is_whitespace())
            {
                let split_at = ws_offsets[ws_offsets.len() - 1].0;
                spans.push((i, i + split_at));
                i += split_at;
            } else {
                spans.push((i, i + end));
                i += end;
            }
        } else {
            // Consume non-whitespace, non-alphanumeric symbols (a preceding space is emitted separately above)
            let mut end = rest.len();
            for (offset, ch) in chars {
                if ch.is_whitespace() || ch.is_alphabetic() || ch.is_numeric() {
                    end = offset;
                    break;
                }
            }
            spans.push((i, i + end));
            i += end;
        }
    }
    spans
}

/// Runtime `.tiktoken` BPE tokenizer (`cl100k_base`, `o200k_base`, or custom `.tiktoken`).
pub struct TiktokenTokenizer {
    name: String,
    ranks: HashMap<Vec<u8>, u32>,
}

impl TiktokenTokenizer {
    pub fn from_bytes(name: impl Into<String>, bytes: &[u8]) -> Result<TiktokenTokenizer> {
        let content =
            std::str::from_utf8(bytes).map_err(|e| Error::new(format!("Invalid UTF-8 in .tiktoken data: {}", e)))?;
        let content = content.trim_start_matches('\u{feff}');
        let approx_lines = bytes.iter().filter(|&&b| b == b'\n').count();
        let mut ranks = HashMap::with_capacity(approx_lines);
        for (line_no, line) in content.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Some((b64, rank_str)) = line.split_once(char::is_whitespace) else {
                return Err(Error::new(format!("Malformed .tiktoken entry on line {}", line_no + 1)));
            };
            let token = decode_base64(b64.trim())
                .filter(|token| !token.is_empty())
                .ok_or_else(|| Error::new(format!("Invalid base64 token on .tiktoken line {}", line_no + 1)))?;
            let rank: u32 = rank_str
                .trim()
                .parse()
                .map_err(|_| Error::new(format!("Invalid rank number on .tiktoken line {}", line_no + 1)))?;
            ranks.insert(token, rank);
        }
        if ranks.is_empty() {
            return Err(Error::new("The .tiktoken file contains no vocabulary entries"));
        }
        Ok(TiktokenTokenizer {
            name: name.into(),
            ranks,
        })
    }
}

impl Tokenizer for TiktokenTokenizer {
    fn name(&self) -> &str {
        &self.name
    }

    fn count(&self, text: &str) -> usize {
        tiktoken_pieces(text)
            .into_iter()
            .map(|(start, end)| bpe_piece_count(&text.as_bytes()[start..end], &self.ranks))
            .sum()
    }

    fn prefix_within(&self, text: &str, max_tokens: usize) -> usize {
        if text.is_empty() || max_tokens == 0 {
            return 0;
        }
        let mut used = 0usize;
        let mut last_end = 0usize;
        for (start, end) in tiktoken_pieces(text) {
            let piece_tokens = bpe_piece_count(&text.as_bytes()[start..end], &self.ranks);
            if used + piece_tokens <= max_tokens {
                used += piece_tokens;
                last_end = end;
            } else {
                // Slice within the boundary piece if nothing fit yet or budget remains
                let remaining = max_tokens - used;
                if remaining > 0 {
                    let sub = &text[start..end];
                    let sub_end = longest_prefix_within(sub, remaining, |s| self.count(s));
                    if sub_end > 0 {
                        last_end = start + sub_end;
                    }
                }
                if last_end == 0 {
                    last_end = text.chars().next().map_or(0, char::len_utf8);
                }
                return last_end;
            }
        }
        text.len()
    }
}

/// Largest UTF-8 character-boundary byte index whose prefix `text[..end]`
/// fits in `max_tokens` by `count`; `0` when not even the first character does.
fn longest_prefix_within(text: &str, max_tokens: usize, count: impl Fn(&str) -> usize) -> usize {
    if text.is_empty() || max_tokens == 0 {
        return 0;
    }
    let boundaries: Vec<usize> = text
        .char_indices()
        .map(|(idx, _)| idx)
        .chain(std::iter::once(text.len()))
        .collect();
    let mut low = 1usize;
    let mut high = boundaries.len() - 1;
    let mut best = 0usize;
    while low <= high {
        let mid = low + (high - low) / 2;
        let end = boundaries[mid];
        if count(&text[..end]) <= max_tokens {
            best = end;
            low = mid + 1;
        } else if mid == 1 {
            break;
        } else {
            high = mid - 1;
        }
    }
    best
}

/// GPT-2 ByteLevel byte-to-unicode mapping used by Hugging Face ByteLevel BPE tokenizers.
fn gpt2_byte_to_char() -> [char; 256] {
    let mut table = ['\0'; 256];
    let mut n = 0u32;
    for b in 0u16..=255 {
        let direct = matches!(b, 33..=126 | 161..=172 | 174..=255);
        table[b as usize] = if direct {
            char::from_u32(b as u32).unwrap()
        } else {
            let c = char::from_u32(256 + n).unwrap();
            n += 1;
            c
        };
    }
    table
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreTokenizeKind {
    ByteLevel,
    Metaspace { add_prefix_space: bool },
    WhitespacePunct,
}

enum HfModel {
    Bpe {
        vocab: HashMap<String, u32>,
        merges: HashMap<(String, String), u32>,
        continuing_prefix: String,
        end_of_word_suffix: String,
    },
    WordPiece {
        vocab: HashMap<String, u32>,
        continuing_prefix: String,
        max_input_chars_per_word: usize,
    },
    Unigram {
        scores: HashMap<String, f64>,
        max_token_bytes: usize,
    },
}

/// Runtime Hugging Face `tokenizer.json` runner supporting BPE, WordPiece, and Unigram models.
pub struct HfJsonTokenizer {
    name: String,
    lowercase: bool,
    pre: PreTokenizeKind,
    byte_map: [char; 256],
    added_tokens: Vec<String>,
    model: HfModel,
}

impl HfJsonTokenizer {
    pub fn from_bytes(name: impl Into<String>, bytes: &[u8]) -> Result<HfJsonTokenizer> {
        let root: Value = serde_json::from_slice(bytes)
            .map_err(|e| Error::new(format!("Invalid Hugging Face tokenizer.json: {}", e)))?;
        let model_obj = root
            .get("model")
            .ok_or_else(|| Error::new("tokenizer.json is missing a `model` object"))?;

        let lowercase = json_contains_flag(root.get("normalizer"), "lowercase");
        let pre = detect_pre_tokenizer(root.get("pre_tokenizer"), root.get("normalizer"), model_obj);

        let mut added_tokens: Vec<String> = root
            .get("added_tokens")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|item| item.get("special").and_then(Value::as_bool) != Some(true))
                    .filter_map(|item| item.get("content").and_then(Value::as_str))
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        added_tokens.sort_by_key(|token| std::cmp::Reverse(token.len()));

        let model_type = model_obj.get("type").and_then(Value::as_str).unwrap_or_else(|| {
            if model_obj.get("merges").is_some() {
                "BPE"
            } else if model_obj.get("vocab").is_some_and(Value::is_array) {
                "Unigram"
            } else {
                "WordPiece"
            }
        });

        let model = match model_type {
            "BPE" => parse_hf_bpe(model_obj)?,
            "WordPiece" => parse_hf_wordpiece(model_obj)?,
            "Unigram" => parse_hf_unigram(model_obj)?,
            other => {
                return Err(Error::new(format!(
                    "Unsupported Hugging Face tokenizer model type `{}`",
                    other
                )))
            }
        };

        Ok(HfJsonTokenizer {
            name: name.into(),
            lowercase,
            pre,
            byte_map: gpt2_byte_to_char(),
            added_tokens,
            model,
        })
    }

    fn count_segment(&self, segment: &str) -> usize {
        if segment.is_empty() {
            return 0;
        }
        let normalized = if self.lowercase {
            segment.to_lowercase()
        } else {
            segment.to_string()
        };
        match (&self.model, self.pre) {
            (
                HfModel::Bpe {
                    vocab,
                    merges,
                    continuing_prefix,
                    end_of_word_suffix,
                },
                pre,
            ) => {
                let pieces = match pre {
                    PreTokenizeKind::ByteLevel => tiktoken_pieces(&normalized)
                        .into_iter()
                        .map(|(s, e)| {
                            normalized.as_bytes()[s..e]
                                .iter()
                                .map(|&b| self.byte_map[b as usize])
                                .collect::<String>()
                        })
                        .collect::<Vec<_>>(),
                    PreTokenizeKind::Metaspace { add_prefix_space } => metaspace_pieces(&normalized, add_prefix_space),
                    PreTokenizeKind::WhitespacePunct => whitespace_punct_pieces(&normalized),
                };
                pieces
                    .iter()
                    .map(|piece| hf_bpe_word_count(piece, vocab, merges, continuing_prefix, end_of_word_suffix))
                    .sum()
            }
            (
                HfModel::WordPiece {
                    vocab,
                    continuing_prefix,
                    max_input_chars_per_word,
                },
                _,
            ) => whitespace_punct_pieces(&normalized)
                .iter()
                .map(|word| wordpiece_word_count(word, vocab, continuing_prefix, *max_input_chars_per_word))
                .sum(),
            (
                HfModel::Unigram {
                    scores,
                    max_token_bytes,
                },
                pre,
            ) => {
                let prepared = match pre {
                    PreTokenizeKind::Metaspace { add_prefix_space } => {
                        let trimmed = normalized.trim();
                        if trimmed.is_empty() {
                            return 0;
                        }
                        let replaced = trimmed.replace(' ', "\u{2581}");
                        if add_prefix_space && !replaced.starts_with('\u{2581}') {
                            format!("\u{2581}{}", replaced)
                        } else {
                            replaced
                        }
                    }
                    _ => normalized,
                };
                unigram_viterbi_count(&prepared, scores, *max_token_bytes)
            }
        }
    }
}

impl Tokenizer for HfJsonTokenizer {
    fn name(&self) -> &str {
        &self.name
    }

    fn count(&self, text: &str) -> usize {
        if text.is_empty() {
            return 0;
        }
        if self.added_tokens.is_empty() {
            return self.count_segment(text);
        }
        // Match explicit non-special added tokens first, counting surrounding slices normally
        let mut total = 0usize;
        let mut cursor = 0usize;
        while cursor < text.len() {
            let rest = &text[cursor..];
            if let Some(added) = self.added_tokens.iter().find(|tok| rest.starts_with(tok.as_str())) {
                total += 1;
                cursor += added.len();
                continue;
            }
            // No added token starts here, so the next one is further on
            let next_hit = self
                .added_tokens
                .iter()
                .filter_map(|tok| rest.find(tok.as_str()))
                .min()
                .unwrap_or(rest.len());
            total += self.count_segment(&rest[..next_hit]);
            cursor += next_hit;
        }
        total
    }
}

fn json_contains_flag(node: Option<&Value>, field: &str) -> bool {
    let Some(node) = node else {
        return false;
    };
    match node {
        Value::Object(map) => {
            if map.get(field).and_then(Value::as_bool) == Some(true) {
                return true;
            }
            map.values().any(|child| json_contains_flag(Some(child), field))
        }
        Value::Array(items) => items.iter().any(|child| json_contains_flag(Some(child), field)),
        _ => false,
    }
}

fn json_contains_type(node: Option<&Value>, target: &str) -> bool {
    let Some(node) = node else {
        return false;
    };
    match node {
        Value::Object(map) => {
            if map.get("type").and_then(Value::as_str) == Some(target) {
                return true;
            }
            map.values().any(|child| json_contains_type(Some(child), target))
        }
        Value::Array(items) => items.iter().any(|child| json_contains_type(Some(child), target)),
        _ => false,
    }
}

fn detect_pre_tokenizer(pre: Option<&Value>, normalizer: Option<&Value>, model: &Value) -> PreTokenizeKind {
    if json_contains_type(pre, "ByteLevel") {
        PreTokenizeKind::ByteLevel
    } else if json_contains_type(pre, "Metaspace")
        || json_contains_type(normalizer, "Replace")
        || model.get("type").and_then(Value::as_str) == Some("Unigram")
    {
        let add_prefix_space = !matches!(
            pre.and_then(|p| p.get("add_prefix_space")).and_then(Value::as_bool),
            Some(false)
        ) && !matches!(
            pre.and_then(|p| p.get("prepend_scheme")).and_then(Value::as_str),
            Some("never")
        );
        PreTokenizeKind::Metaspace { add_prefix_space }
    } else {
        PreTokenizeKind::WhitespacePunct
    }
}

fn parse_vocab_map(model: &Value) -> Result<HashMap<String, u32>> {
    let vocab = model
        .get("vocab")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::new("tokenizer.json `model.vocab` is missing or not an object"))?;
    let mut out = HashMap::with_capacity(vocab.len());
    for (token, id) in vocab {
        if let Some(id) = id.as_u64() {
            out.insert(token.clone(), id as u32);
        }
    }
    if out.is_empty() {
        return Err(Error::new("tokenizer.json `model.vocab` is empty"));
    }
    Ok(out)
}

fn parse_hf_bpe(model: &Value) -> Result<HfModel> {
    let vocab = parse_vocab_map(model)?;
    let merges_raw = model
        .get("merges")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("BPE tokenizer.json is missing `model.merges`"))?;
    let mut merges = HashMap::with_capacity(merges_raw.len());
    for (rank, entry) in merges_raw.iter().enumerate() {
        let pair = match entry {
            Value::String(s) => s.split_once(' ').map(|(a, b)| (a.to_string(), b.to_string())),
            Value::Array(pair) if pair.len() == 2 => match (pair[0].as_str(), pair[1].as_str()) {
                (Some(a), Some(b)) => Some((a.to_string(), b.to_string())),
                _ => None,
            },
            _ => None,
        };
        if let Some(pair) = pair {
            merges.insert(pair, rank as u32);
        }
    }
    let continuing_prefix = model
        .get("continuing_subword_prefix")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let end_of_word_suffix = model
        .get("end_of_word_suffix")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Ok(HfModel::Bpe {
        vocab,
        merges,
        continuing_prefix,
        end_of_word_suffix,
    })
}

fn parse_hf_wordpiece(model: &Value) -> Result<HfModel> {
    let vocab = parse_vocab_map(model)?;
    let continuing_prefix = model
        .get("continuing_subword_prefix")
        .and_then(Value::as_str)
        .unwrap_or("##")
        .to_string();
    let max_input_chars_per_word = model
        .get("max_input_chars_per_word")
        .and_then(Value::as_u64)
        .unwrap_or(100) as usize;
    Ok(HfModel::WordPiece {
        vocab,
        continuing_prefix,
        max_input_chars_per_word,
    })
}

fn parse_hf_unigram(model: &Value) -> Result<HfModel> {
    let entries = model
        .get("vocab")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("Unigram tokenizer.json `model.vocab` must be an array"))?;
    let mut scores = HashMap::with_capacity(entries.len());
    let mut max_token_bytes = 1usize;
    for entry in entries {
        if let Some(pair) = entry.as_array() {
            if let (Some(token), Some(score)) = (
                pair.first().and_then(Value::as_str),
                pair.get(1).and_then(Value::as_f64),
            ) {
                max_token_bytes = max_token_bytes.max(token.len());
                scores.insert(token.to_string(), score);
            }
        }
    }
    if scores.is_empty() {
        return Err(Error::new("Unigram tokenizer.json `model.vocab` is empty"));
    }
    Ok(HfModel::Unigram {
        scores,
        max_token_bytes,
    })
}

fn whitespace_punct_pieces(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
        } else if !c.is_alphanumeric() || is_cjk_or_kana(c) {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            out.push(c.to_string());
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn metaspace_pieces(text: &str, add_prefix_space: bool) -> Vec<String> {
    let mut pieces = Vec::new();
    for (idx, word) in text.split_whitespace().enumerate() {
        if idx == 0 && !add_prefix_space && !text.starts_with(char::is_whitespace) {
            pieces.push(word.to_string());
        } else {
            pieces.push(format!("\u{2581}{}", word));
        }
    }
    pieces
}

fn hf_bpe_word_count(
    word: &str,
    vocab: &HashMap<String, u32>,
    merges: &HashMap<(String, String), u32>,
    continuing_prefix: &str,
    end_of_word_suffix: &str,
) -> usize {
    if word.is_empty() {
        return 0;
    }
    if end_of_word_suffix.is_empty() && vocab.contains_key(word) {
        return 1;
    }
    let chars: Vec<char> = word.chars().collect();
    if chars.len() > 160 {
        return chars
            .chunks(96)
            .map(|chunk| {
                let sub: String = chunk.iter().collect();
                hf_bpe_word_count(&sub, vocab, merges, continuing_prefix, end_of_word_suffix)
            })
            .sum();
    }
    let mut symbols: Vec<String> = chars
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let mut s = String::new();
            if i > 0 && !continuing_prefix.is_empty() {
                s.push_str(continuing_prefix);
            }
            s.push(*c);
            if i + 1 == chars.len() && !end_of_word_suffix.is_empty() {
                s.push_str(end_of_word_suffix);
            }
            s
        })
        .collect();

    while symbols.len() > 1 {
        let mut best_idx = None;
        let mut best_rank = u32::MAX;
        for i in 0..symbols.len() - 1 {
            let key = (symbols[i].clone(), symbols[i + 1].clone());
            if let Some(&rank) = merges.get(&key) {
                if rank < best_rank {
                    best_rank = rank;
                    best_idx = Some(i);
                }
            }
        }
        match best_idx {
            Some(i) => {
                let right = symbols.remove(i + 1);
                let stripped = if !continuing_prefix.is_empty() {
                    right.strip_prefix(continuing_prefix).unwrap_or(&right)
                } else {
                    right.as_str()
                };
                symbols[i].push_str(stripped);
            }
            None => break,
        }
    }
    symbols.len()
}

fn wordpiece_word_count(
    word: &str,
    vocab: &HashMap<String, u32>,
    continuing_prefix: &str,
    max_input_chars_per_word: usize,
) -> usize {
    if word.is_empty() {
        return 0;
    }
    if word.chars().count() > max_input_chars_per_word {
        return 1; // [UNK]
    }
    if vocab.contains_key(word) {
        return 1;
    }
    let mut start = 0usize;
    let mut sub_tokens = 0usize;
    while start < word.len() {
        let mut end = word.len();
        let mut matched = false;
        while start < end {
            let slice = &word[start..end];
            let candidate = if start == 0 {
                slice.to_string()
            } else {
                format!("{}{}", continuing_prefix, slice)
            };
            if vocab.contains_key(&candidate) {
                sub_tokens += 1;
                start = end;
                matched = true;
                break;
            }
            // Step back one UTF-8 character
            end = word[..end].char_indices().next_back().map_or(start, |(idx, _)| idx);
        }
        if !matched {
            return 1; // Whole word falls back to single [UNK] token
        }
    }
    sub_tokens
}

fn unigram_viterbi_count(text: &str, scores: &HashMap<String, f64>, max_token_bytes: usize) -> usize {
    if text.is_empty() {
        return 0;
    }
    let boundaries: Vec<usize> = text
        .char_indices()
        .map(|(idx, _)| idx)
        .chain(std::iter::once(text.len()))
        .collect();
    let n = boundaries.len() - 1;
    // (best_log_prob, token_count)
    let mut best = vec![(f64::NEG_INFINITY, usize::MAX); n + 1];
    best[0] = (0.0, 0);
    const UNK_PENALTY: f64 = -20.0;

    for i in 0..n {
        let (base_score, base_count) = best[i];
        if base_count == usize::MAX {
            continue;
        }
        let start_byte = boundaries[i];
        for j in (i + 1)..=n {
            let end_byte = boundaries[j];
            if end_byte - start_byte > max_token_bytes && j > i + 1 {
                break;
            }
            let slice = &text[start_byte..end_byte];
            if let Some(&score) = scores.get(slice) {
                let candidate = base_score + score;
                if candidate > best[j].0 {
                    best[j] = (candidate, base_count + 1);
                }
            } else if j == i + 1 {
                // Single-character unknown fallback keeps the lattice connected
                let candidate = base_score + UNK_PENALTY;
                if candidate > best[j].0 {
                    best[j] = (candidate, base_count + 1);
                }
            }
        }
    }
    match best[n].1 {
        usize::MAX => text.chars().count(),
        count => count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::contract::encode_base64;

    #[test]
    fn heuristic_counts_words_identifiers_numbers_and_cjk() {
        let tok = HeuristicTokenizer;
        assert_eq!(tok.count(""), 0);
        assert!(tok.count("hello world") >= 2);
        // Long CamelCase identifier splits into multiple subword tokens
        assert!(tok.count("ArtificialAnalysisIntelligenceIndex") >= 5);
        // Six digits split into two 3-digit tokens
        assert_eq!(tok.count("123456"), 2);
        // Prefix and suffix budgets slice cleanly on UTF-8 boundaries
        let sample = "Alpha beta gamma delta epsilon zeta eta theta";
        let end = tok.prefix_within(sample, 4);
        assert!(end > 0 && end < sample.len());
        assert!(tok.count(&sample[..end]) <= 4);
        let start = tok.suffix_within(sample, 3);
        assert!(start > 0 && start < sample.len());
        assert!(tok.count(&sample[start..]) <= 3);
    }

    #[test]
    fn tiktoken_loader_merges_bpe_ranks_at_runtime() {
        let entries: &[(&[u8], u32)] = &[
            (b"t", 0),
            (b"a", 1),
            (b"l", 2),
            (b"y", 3),
            (b" ", 4),
            (b"ta", 5),
            (b"ll", 6),
            (b"tall", 7),
            (b"tally", 8),
            (b" tally", 9),
        ];
        let file: String = entries
            .iter()
            .map(|(tok, rank)| format!("{} {}\n", encode_base64(tok), rank))
            .collect();
        let tok = TiktokenTokenizer::from_bytes("custom_tiktoken", file.as_bytes()).unwrap();
        assert_eq!(tok.name(), "custom_tiktoken");
        // "tally" merges completely to 1 token, " tally" merges completely to 1 token
        assert_eq!(tok.count("tally tally"), 2);
        let end = tok.prefix_within("tally tally tally", 2);
        assert_eq!(&"tally tally tally"[..end], "tally tally");
    }

    #[test]
    fn hf_json_loader_supports_wordpiece_bpe_and_unigram() {
        let wordpiece = r###"{
            "normalizer": { "type": "BertNormalizer", "lowercase": true },
            "pre_tokenizer": { "type": "BertPreTokenizer" },
            "model": {
                "type": "WordPiece",
                "continuing_subword_prefix": "##",
                "vocab": { "[UNK]": 0, "play": 1, "##ing": 2, "tall": 3, "##ies": 4, ".": 5 }
            }
        }"###;
        let wp = HfJsonTokenizer::from_bytes("wp", wordpiece.as_bytes()).unwrap();
        // "Playing" -> "play" + "##ing" (2), "tallies" -> "tall" + "##ies" (2), "." -> "." (1)
        assert_eq!(wp.count("Playing tallies."), 5);

        let bpe = r#"{
            "pre_tokenizer": { "type": "Whitespace" },
            "model": {
                "type": "BPE",
                "vocab": { "r": 0, "u": 1, "s": 2, "t": 3, "ru": 4, "st": 5, "rust": 6 },
                "merges": [["r", "u"], ["s", "t"], ["ru", "st"]]
            }
        }"#;
        let bpe_tok = load_tokenizer_auto("bpe", bpe.as_bytes()).unwrap();
        assert_eq!(bpe_tok.count("rust"), 1);

        let unigram = r#"{
            "pre_tokenizer": { "type": "Metaspace", "add_prefix_space": true },
            "model": {
                "type": "Unigram",
                "vocab": [["<unk>", 0.0], ["\u2581read", -1.0], ["knit", -1.2], ["\u2581", -3.0], ["r", -5.0]]
            }
        }"#;
        let uni_tok = HfJsonTokenizer::from_bytes("unigram", unigram.as_bytes()).unwrap();
        // "readknit" -> "▁read" + "knit" = 2 tokens
        assert_eq!(uni_tok.count("readknit"), 2);
    }
}
