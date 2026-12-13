//! Guided catalog of supported embedding tokenizers, spec resolution
//! (preset IDs, Hugging Face `org/model` slugs, URLs, or local files), and
//! on-demand disk caching beside the user's library.

use crate::chunks::chunker::fnv1a_hex;
use crate::chunks::tokenizer::{load_tokenizer, load_tokenizer_auto, HeuristicTokenizer, Tokenizer, TokenizerFormat};
use rknit_api::contract::{Error, ErrorCode, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const OPENAI_HOST: &str = "openaipublic.blob.core.windows.net";
const HF_HOST: &str = "huggingface.co";
const JSDELIVR_HOST: &str = "cdn.jsdelivr.net";

/// A curated tokenizer choice presented to users by embedding model family.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenizerPreset {
    /// Short identifier passed to the CLI, the MCP server, or a binding
    /// (`"heuristic"`, `"cl100k_base"`, `"o200k_base"`, `"bge-m3"`,
    /// `"voyage-3"`, ...).
    pub id: String,
    /// Human-friendly title for UI pickers.
    pub label: String,
    /// Representative embedding/LLM models that use this tokenizer.
    pub models: Vec<String>,
    /// Runtime file format; `None` for the built-in zero-download `heuristic`.
    pub format: Option<TokenizerFormat>,
    /// Primary public URL used to download the vocabulary file at runtime;
    /// empty for `heuristic`.
    pub download_url: String,
    /// Approximate download size in bytes (`0` for `heuristic`).
    pub size_bytes: u64,
}

/// Returns the public URLs of the OpenAI `.tiktoken` encoding `id`, in the order they are tried, or
/// none when the encoding is not a preset. OpenAI's own host is unreachable on many networks, so
/// the Hugging Face and jsDelivr mirrors of the exact file come before it.
fn tiktoken_urls(id: &str) -> Vec<String> {
    let mirror_repo = match id {
        "cl100k_base" => "microsoft/Phi-3-small-8k-instruct",
        "o200k_base" => "baseten/o200k-base-tiktoken",
        _ => return vec![],
    };
    vec![
        format!("https://{}/{}/resolve/main/{}.tiktoken", HF_HOST, mirror_repo, id),
        format!("https://{}/npm/gpt-tokenizer@3.0.1/data/{}.tiktoken", JSDELIVR_HOST, id),
        format!("https://{}/encodings/{}.tiktoken", OPENAI_HOST, id),
    ]
}

fn hf_tokenizer_url(repo: &str) -> String {
    format!("https://{}/{}/resolve/main/tokenizer.json", HF_HOST, repo)
}

/// Curated model-first tokenizer presets every client can display and fetch.
pub fn tokenizer_presets() -> Vec<TokenizerPreset> {
    vec![
        TokenizerPreset {
            id: "heuristic".to_string(),
            label: "Approximate (Unicode words & code, no download)".to_string(),
            models: vec!["Any embedding model (offline estimate)".to_string()],
            format: None,
            download_url: String::new(),
            size_bytes: 0,
        },
        TokenizerPreset {
            id: "cl100k_base".to_string(),
            label: "OpenAI Embeddings (cl100k_base)".to_string(),
            models: vec![
                "text-embedding-3-small".to_string(),
                "text-embedding-3-large".to_string(),
                "text-embedding-ada-002".to_string(),
            ],
            format: Some(TokenizerFormat::Tiktoken),
            download_url: tiktoken_urls("cl100k_base").remove(0),
            size_bytes: 1_681_126,
        },
        TokenizerPreset {
            id: "o200k_base".to_string(),
            label: "OpenAI o200k_base".to_string(),
            models: vec!["gpt-4o".to_string(), "o1".to_string(), "o3".to_string()],
            format: Some(TokenizerFormat::Tiktoken),
            download_url: tiktoken_urls("o200k_base").remove(0),
            size_bytes: 3_613_922,
        },
        TokenizerPreset {
            id: "voyage-3".to_string(),
            label: "Voyage 3 Embeddings".to_string(),
            models: vec![
                "voyage-3".to_string(),
                "voyage-3-lite".to_string(),
                "voyage-code-3".to_string(),
            ],
            format: Some(TokenizerFormat::HuggingFaceJson),
            download_url: hf_tokenizer_url("voyageai/voyage-3"),
            size_bytes: 7_028_015,
        },
        TokenizerPreset {
            id: "bge-small-en-v1.5".to_string(),
            label: "BAAI BGE English v1.5 (WordPiece)".to_string(),
            models: vec![
                "BAAI/bge-small-en-v1.5".to_string(),
                "BAAI/bge-base-en-v1.5".to_string(),
                "BAAI/bge-large-en-v1.5".to_string(),
            ],
            format: Some(TokenizerFormat::HuggingFaceJson),
            download_url: hf_tokenizer_url("BAAI/bge-small-en-v1.5"),
            size_bytes: 711_396,
        },
        TokenizerPreset {
            id: "bge-m3".to_string(),
            label: "BAAI BGE-M3 Multilingual (Unigram)".to_string(),
            models: vec!["BAAI/bge-m3".to_string(), "intfloat/multilingual-e5-large".to_string()],
            format: Some(TokenizerFormat::HuggingFaceJson),
            download_url: hf_tokenizer_url("BAAI/bge-m3"),
            size_bytes: 17_098_271,
        },
        TokenizerPreset {
            id: "nomic-embed-text-v1.5".to_string(),
            label: "Nomic Embed Text v1.5".to_string(),
            models: vec![
                "nomic-ai/nomic-embed-text-v1.5".to_string(),
                "sentence-transformers/all-MiniLM-L6-v2".to_string(),
            ],
            format: Some(TokenizerFormat::HuggingFaceJson),
            download_url: hf_tokenizer_url("nomic-ai/nomic-embed-text-v1.5"),
            size_bytes: 711_396,
        },
        TokenizerPreset {
            id: "qwen3-embedding".to_string(),
            label: "Qwen3 Embedding".to_string(),
            models: vec![
                "Qwen/Qwen3-Embedding-0.6B".to_string(),
                "Qwen/Qwen3-Embedding-4B".to_string(),
                "Qwen/Qwen3-Embedding-8B".to_string(),
            ],
            format: Some(TokenizerFormat::HuggingFaceJson),
            download_url: hf_tokenizer_url("Qwen/Qwen3-Embedding-0.6B"),
            size_bytes: 11_422_654,
        },
    ]
}

/// The result of resolving a user's tokenizer choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedTokenizer {
    /// Built-in zero-download heuristic estimator.
    Heuristic,
    /// A local `.tiktoken` or `tokenizer.json` file on disk.
    LocalFile {
        name: String,
        format: Option<TokenizerFormat>,
        path: String,
    },
    /// A downloadable vocabulary file (preset, Hugging Face `org/model` slug, or direct URL).
    Remote {
        name: String,
        format: Option<TokenizerFormat>,
        url: String,
        fallback_urls: Vec<String>,
        cache_file: String,
    },
}

fn cache_filename(name: &str, format: Option<TokenizerFormat>) -> String {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let ext = match format {
        Some(TokenizerFormat::Tiktoken) => "tiktoken",
        Some(TokenizerFormat::HuggingFaceJson) => "json",
        None => "tok",
    };
    format!("{}.{}", safe, ext)
}

fn format_from_hint(path_or_url: &str) -> Option<TokenizerFormat> {
    let lower = path_or_url
        .split('?')
        .next()
        .unwrap_or(path_or_url)
        .to_ascii_lowercase();
    if lower.ends_with(".tiktoken") {
        Some(TokenizerFormat::Tiktoken)
    } else if lower.ends_with(".json") {
        Some(TokenizerFormat::HuggingFaceJson)
    } else {
        None
    }
}

fn is_hf_repo_slug(spec: &str) -> bool {
    let Some((org, model)) = spec.split_once('/') else {
        return false;
    };
    !org.is_empty()
        && !model.is_empty()
        && !model.contains('/')
        && !org.starts_with('.')
        && org
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Returns the name of the tokenizer at `url`: for a Hugging Face `tokenizer.json`, its
/// `org/model` repository; for any other `tokenizer.*` file, its parent folder name; otherwise
/// the file stem (e.g. `cl100k_base`), or `"custom"` when the URL has no path segments.
fn name_of_url(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let segments: Vec<&str> = path
        .split("://")
        .nth(1)
        .unwrap_or(path)
        .split('/')
        .skip(1)
        .filter(|s| !s.is_empty())
        .collect();
    let stem = |segment: &str| {
        segment
            .trim_end_matches(".tiktoken")
            .trim_end_matches(".json")
            .to_string()
    };
    match segments.as_slice() {
        [org, model, "resolve", ..] if path.contains(HF_HOST) && path.ends_with("/tokenizer.json") => {
            format!("{}/{}", org, model)
        }
        [.., folder, file] if stem(file) == "tokenizer" => folder.to_string(),
        [.., file] => stem(file),
        [] => "custom".to_string(),
    }
}

/// Resolves a user-given `spec` (`"heuristic"`, preset ID, Hugging Face
/// `org/model` slug, direct URL, or local file path) into how to load it.
pub fn resolve_tokenizer_spec(spec: &str) -> Result<ResolvedTokenizer> {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("heuristic") {
        return Ok(ResolvedTokenizer::Heuristic);
    }

    if let Some(preset) = tokenizer_presets().into_iter().find(|p| p.id == trimmed) {
        return match preset.format {
            None => Ok(ResolvedTokenizer::Heuristic),
            Some(format) => Ok(ResolvedTokenizer::Remote {
                cache_file: cache_filename(&preset.id, Some(format)),
                fallback_urls: tiktoken_urls(&preset.id)
                    .into_iter()
                    .filter(|mirror| *mirror != preset.download_url)
                    .collect(),
                name: preset.id,
                format: Some(format),
                url: preset.download_url,
            }),
        };
    }

    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let format = format_from_hint(trimmed);
        let name = name_of_url(trimmed);
        let fallback_urls = tiktoken_urls(&name)
            .into_iter()
            .filter(|mirror| mirror != trimmed)
            .collect();
        // Two URLs may share a name (for example, different revisions of one Hugging Face repo or
        // different hosts with the same file name), but must never share a cache file
        let digest = fnv1a_hex(trimmed.as_bytes());
        return Ok(ResolvedTokenizer::Remote {
            cache_file: cache_filename(&format!("{}-{}", name, &digest[..8]), format),
            name,
            format,
            url: trimmed.to_string(),
            fallback_urls,
        });
    }

    let looks_like_path = trimmed.starts_with('/')
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || trimmed.ends_with(".json")
        || trimmed.ends_with(".tiktoken")
        || Path::new(trimmed).is_file();
    if looks_like_path {
        let path = Path::new(trimmed);
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty() && *s != "tokenizer")
            .or_else(|| path.parent().and_then(Path::file_name).and_then(|s| s.to_str()))
            .unwrap_or("custom")
            .to_string();
        return Ok(ResolvedTokenizer::LocalFile {
            name,
            format: format_from_hint(trimmed),
            path: trimmed.to_string(),
        });
    }

    if is_hf_repo_slug(trimmed) {
        let format = Some(TokenizerFormat::HuggingFaceJson);
        return Ok(ResolvedTokenizer::Remote {
            cache_file: cache_filename(trimmed, format),
            name: trimmed.to_string(),
            format,
            url: hf_tokenizer_url(trimmed),
            fallback_urls: Vec::new(),
        });
    }

    let known: Vec<String> = tokenizer_presets().into_iter().map(|p| p.id).collect();
    Err(Error::new(format!(
        "Unknown tokenizer `{}`: give one of [{}], a Hugging Face `org/model` slug, a URL, or a local `.tiktoken` / `tokenizer.json` file",
        trimmed,
        known.join(", ")
    )))
}

/// Downloads tokenizer `name` from `primary_url`, then from each of `fallback_urls`, until one
/// returns a file that parses. When none does, the error includes every URL's failure reason, and
/// is transient if any of them is.
fn download_and_validate(
    name: &str,
    format: Option<TokenizerFormat>,
    primary_url: &str,
    fallback_urls: &[String],
    mut download: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<(Box<dyn Tokenizer>, Vec<u8>)> {
    let mut failures: Vec<Error> = Vec::new();
    for candidate in std::iter::once(primary_url).chain(fallback_urls.iter().map(String::as_str)) {
        match download(candidate)
            .and_then(|bytes| parse_bytes(name.to_string(), format, &bytes).map(|tok| (tok, bytes)))
        {
            Ok(loaded) => return Ok(loaded),
            Err(err) => failures.push(err),
        }
    }
    let code = if failures.iter().any(Error::is_transient) {
        ErrorCode::Transient
    } else {
        failures[0].code
    };
    let causes: Vec<&str> = failures.iter().map(|failure| failure.cause.as_str()).collect();
    Err(Error::with_details(causes.join("; "), code))
}

/// Persistent folder of downloaded runtime tokenizers shared across local
/// clients (`<library_folder>/tokenizers`).
pub struct TokenizerCache {
    dir: PathBuf,
}

impl TokenizerCache {
    pub fn at(dir: impl Into<PathBuf>) -> TokenizerCache {
        TokenizerCache { dir: dir.into() }
    }

    /// Returns `None` when `library_path` is empty or `:memory:`. Otherwise returns the folder
    /// named by `READKNIT_TOKENIZERS` when non-empty, or the `tokenizers` folder next to
    /// `library_path`.
    pub fn beside_library(library_path: &str) -> Option<TokenizerCache> {
        if library_path.is_empty() || library_path == ":memory:" {
            return None;
        }
        if let Ok(overridden) = std::env::var("READKNIT_TOKENIZERS") {
            if !overridden.trim().is_empty() {
                return Some(TokenizerCache::at(overridden));
            }
        }
        let parent = Path::new(library_path).parent()?;
        let base = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        Some(TokenizerCache::at(base.join("tokenizers")))
    }

    /// Returns the preset IDs ready to use offline: always `"heuristic"`, plus any preset whose
    /// vocabulary file is cached on disk.
    pub fn cached_preset_ids(&self) -> HashSet<String> {
        let mut out = HashSet::new();
        out.insert("heuristic".to_string());
        for preset in tokenizer_presets() {
            if let Some(format) = preset.format {
                let file = self.dir.join(cache_filename(&preset.id, Some(format)));
                if file.is_file() {
                    out.insert(preset.id);
                }
            }
        }
        out
    }

    /// Loads `spec` from cache or local disk, calling `download(url)` only
    /// when a remote tokenizer is not cached yet (falling back across mirror
    /// URLs when available). Downloaded bytes are parsed and validated before
    /// being written to disk.
    pub fn load_or_download(
        &self,
        spec: &str,
        download: impl FnMut(&str) -> Result<Vec<u8>>,
    ) -> Result<(Box<dyn Tokenizer>, Option<PathBuf>)> {
        load(spec, Some(&self.dir), download)
    }
}

/// Loads `spec` without a persistent cache folder (e.g. for an `:memory:` library).
pub fn load_spec_uncached(spec: &str, download: impl FnMut(&str) -> Result<Vec<u8>>) -> Result<Box<dyn Tokenizer>> {
    Ok(load(spec, None, download)?.0)
}

/// Loads `spec` and returns the file it was read from or saved to. A local file is read in place. A
/// remote file is read from the `cache` folder when it is there. Otherwise it is downloaded and,
/// when there is a `cache` folder, saved in it.
fn load(
    spec: &str,
    cache: Option<&Path>,
    download: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<(Box<dyn Tokenizer>, Option<PathBuf>)> {
    match resolve_tokenizer_spec(spec)? {
        ResolvedTokenizer::Heuristic => Ok((Box::new(HeuristicTokenizer), None)),
        ResolvedTokenizer::LocalFile { name, format, path } => {
            let bytes = std::fs::read(&path)
                .map_err(|e| Error::new(format!("Could not read tokenizer file {}: {}", path, e)))?;
            let tok = parse_bytes(name, format, &bytes)?;
            Ok((tok, Some(PathBuf::from(path))))
        }
        ResolvedTokenizer::Remote {
            name,
            format,
            url,
            fallback_urls,
            cache_file,
        } => {
            let Some(dir) = cache else {
                let (tok, _) = download_and_validate(&name, format, &url, &fallback_urls, download)?;
                return Ok((tok, None));
            };
            let cached_path = dir.join(&cache_file);
            if cached_path.is_file() {
                let bytes = std::fs::read(&cached_path).map_err(|e| {
                    Error::new(format!(
                        "Could not read cached tokenizer {}: {}",
                        cached_path.display(),
                        e
                    ))
                })?;
                let tok = parse_bytes(name, format, &bytes)?;
                return Ok((tok, Some(cached_path)));
            }
            let (tok, bytes) = download_and_validate(&name, format, &url, &fallback_urls, download)?;
            std::fs::create_dir_all(dir).map_err(|e| {
                Error::new(format!(
                    "Could not create tokenizer cache folder {}: {}",
                    dir.display(),
                    e
                ))
            })?;
            // The file is written under a temporary name and then moved into place, so an
            // interrupted write never leaves a partial file where the cache expects a complete one
            let partial = dir.join(format!("{}.{}.part", cache_file, std::process::id()));
            std::fs::write(&partial, &bytes)
                .and_then(|_| std::fs::rename(&partial, &cached_path))
                .map_err(|e| {
                    let _ = std::fs::remove_file(&partial);
                    Error::new(format!("Could not save tokenizer to {}: {}", cached_path.display(), e))
                })?;
            Ok((tok, Some(cached_path)))
        }
    }
}

fn parse_bytes(name: String, format: Option<TokenizerFormat>, bytes: &[u8]) -> Result<Box<dyn Tokenizer>> {
    match format {
        Some(fmt) => load_tokenizer(name, fmt, bytes),
        None => load_tokenizer_auto(name, bytes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_presets_hf_slugs_and_local_paths() {
        assert_eq!(
            resolve_tokenizer_spec("heuristic").unwrap(),
            ResolvedTokenizer::Heuristic
        );
        match resolve_tokenizer_spec("cl100k_base").unwrap() {
            ResolvedTokenizer::Remote {
                name,
                format,
                url,
                fallback_urls,
                cache_file,
            } => {
                assert_eq!(name, "cl100k_base");
                assert_eq!(format, Some(TokenizerFormat::Tiktoken));
                assert!(url.contains("cl100k_base.tiktoken"));
                assert!(!fallback_urls.is_empty());
                assert_eq!(cache_file, "cl100k_base.tiktoken");
            }
            other => panic!("expected Remote, got {:?}", other),
        }
        match resolve_tokenizer_spec("jinaai/jina-embeddings-v3").unwrap() {
            ResolvedTokenizer::Remote {
                name,
                format,
                url,
                cache_file,
                ..
            } => {
                assert_eq!(name, "jinaai/jina-embeddings-v3");
                assert_eq!(format, Some(TokenizerFormat::HuggingFaceJson));
                assert!(url.ends_with("/jinaai/jina-embeddings-v3/resolve/main/tokenizer.json"));
                assert_eq!(cache_file, "jinaai_jina-embeddings-v3.json");
            }
            other => panic!("expected Remote, got {:?}", other),
        }
        assert!(resolve_tokenizer_spec("not a valid spec!").is_err());

        // Two Hugging Face files, both named `tokenizer.json`, are distinguished and cached
        // separately
        let hf_url = |repo: &str| format!("https://huggingface.co/{}/resolve/main/tokenizer.json", repo);
        let cached = |spec: &str| match resolve_tokenizer_spec(spec).unwrap() {
            ResolvedTokenizer::Remote { name, cache_file, .. } => (name, cache_file),
            other => panic!("expected Remote, got {:?}", other),
        };
        let (bge_name, bge_file) = cached(&hf_url("BAAI/bge-m3"));
        let (e5_name, e5_file) = cached(&hf_url("intfloat/e5-base-v2"));
        assert_eq!(bge_name, "BAAI/bge-m3");
        assert_eq!(e5_name, "intfloat/e5-base-v2");
        assert_ne!(bge_file, e5_file);
        let (mirror_name, _) = cached(&tiktoken_urls("cl100k_base")[0]);
        assert_eq!(mirror_name, "cl100k_base");

        // Falls back to secondary mirror if the primary URL fails
        let mut attempts = 0usize;
        let loaded = load_spec_uncached("cl100k_base", |_url| {
            attempts += 1;
            if attempts == 1 {
                Err(Error::new("primary unreachable"))
            } else {
                Ok(b"IQ== 0\nIg== 1\n".to_vec())
            }
        })
        .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(loaded.name(), "cl100k_base");
    }

    #[test]
    fn keeps_a_download_whole_and_reports_every_mirror_that_fails() {
        let folder = tempfile::tempdir().unwrap();
        let cache = TokenizerCache::at(folder.path().join("tokenizers"));
        let kept = || -> Vec<String> {
            std::fs::read_dir(folder.path().join("tokenizers"))
                .map(|entries| {
                    entries
                        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                        .collect()
                })
                .unwrap_or_default()
        };

        // No mirror responds: the error states the reason for each, and nothing is cached
        let mut asked = Vec::new();
        let failed = cache
            .load_or_download("cl100k_base", |url| {
                asked.push(url.to_string());
                match asked.len() {
                    2 => Err(Error::with_details(
                        "second timed out".to_string(),
                        ErrorCode::Transient,
                    )),
                    3 => Ok(b"nothing".to_vec()),
                    _ => Err(Error::new("first is gone")),
                }
            })
            .err()
            .unwrap();
        assert_eq!(asked, tiktoken_urls("cl100k_base"));
        assert_eq!(
            failed.cause,
            "first is gone; second timed out; Malformed .tiktoken entry on line 1"
        );
        assert!(failed.is_transient());
        assert!(kept().is_empty());

        // Downloaded once, cached under its own name only, and read from the cache afterwards
        let (loaded, path) = cache
            .load_or_download("cl100k_base", |_url| Ok(b"IQ== 0\nIg== 1\n".to_vec()))
            .unwrap();
        assert_eq!(loaded.name(), "cl100k_base");
        assert_eq!(path, Some(folder.path().join("tokenizers/cl100k_base.tiktoken")));
        assert_eq!(kept(), ["cl100k_base.tiktoken"]);
        assert!(cache.cached_preset_ids().contains("cl100k_base"));
        let again = cache.load_or_download("cl100k_base", |_url| Err(Error::new("asked again")));
        assert_eq!(again.unwrap().0.name(), "cl100k_base");
    }
}
