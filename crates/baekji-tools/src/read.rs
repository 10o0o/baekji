use crate::guard::assert_readable_target;
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use xxhash_rust::xxh32::xxh32;

const DEFAULT_READ_MAX_BYTES: usize = 50 * 1024;
const HEADER_SNIFF_BYTES: usize = 4100;
pub const MAX_IMAGE_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadOutcome {
    Text(String),
    Image {
        path: String,
        media_type: String,
        bytes: Vec<u8>,
    },
}

/// Detects supported raster image MIME types strictly by magic bytes (PNG, JPEG, GIF, WEBP).
pub fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.len() >= 3 && bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        Some("image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct ReadOptions {
    pub cwd: PathBuf,
    pub enable_hashline: bool,
    pub enable_dedup_guard: bool,
    pub default_limit: usize,
    pub max_bytes: usize,
    pub allow_env_templates: Vec<String>,
}

impl Default for ReadOptions {
    fn default() -> Self {
        Self {
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            enable_hashline: false,
            enable_dedup_guard: true,
            default_limit: 300,
            max_bytes: DEFAULT_READ_MAX_BYTES,
            allow_env_templates: vec![
                ".env.example".into(),
                ".env.sample".into(),
                ".env.template".into(),
            ],
        }
    }
}

#[derive(Debug, Clone)]
struct ReadCacheEntry {
    full_path: PathBuf,
    mtime_ns: u128,
    size: u64,
    seen_count: usize,
}

#[derive(Debug, Default)]
pub struct ReadCache {
    entries: HashMap<String, ReadCacheEntry>,
}

impl ReadCache {
    pub fn invalidate_path(&mut self, full_path: &Path) {
        self.entries.retain(|_, v| v.full_path != full_path);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Fast deterministic 16-bit folded `xxh32` line anchor hash (`4 hex chars`, e.g. `42:a3f1|...`).
pub fn compute_line_hash(line: &str) -> String {
    let h = xxh32(line.as_bytes(), 0);
    let folded = ((h >> 16) ^ (h & 0xffff)) & 0xffff;
    format!("{folded:04x}")
}

fn is_likely_binary(header: &[u8]) -> bool {
    if header.is_empty() {
        return false;
    }
    let utf16_bom = (header.len() >= 2 && header[0] == 0xff && header[1] == 0xfe)
        || (header.len() >= 2 && header[0] == 0xfe && header[1] == 0xff);
    if utf16_bom {
        return false;
    }
    header.iter().take(4096).any(|&b| b == 0)
}

fn format_lines(lines: &[&str], start_idx: usize, end_idx: usize, with_hash: bool) -> String {
    let mut out = Vec::with_capacity(end_idx.saturating_sub(start_idx));
    for (idx, line) in lines
        .iter()
        .enumerate()
        .take(end_idx.min(lines.len()))
        .skip(start_idx)
    {
        let line_no = idx + 1;
        if with_hash {
            out.push(format!("{line_no}:{}|{line}", compute_line_hash(line)));
        } else {
            out.push(format!("{line_no}\t{line}"));
        }
    }
    out.join("\n")
}

fn match_structural_symbol(line: &str, ext: &str) -> Option<String> {
    if line.is_empty() || line.len() > 240 {
        return None;
    }
    let trimmed = line.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("//")
        || trimmed.starts_with("#!")
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
    {
        return None;
    }
    let indent_cols: usize = line
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum();
    if indent_cols > 6 {
        return None;
    }
    let indent_prefix = if indent_cols > 0 { "  " } else { "" };
    match ext {
        "py" => {
            if trimmed.starts_with("def ")
                || trimmed.starts_with("async def ")
                || trimmed.starts_with("class ")
            {
                return Some(format!("{indent_prefix}{trimmed}"));
            }
        }
        "rs" => {
            let core = trimmed
                .trim_start_matches("pub(crate) ")
                .trim_start_matches("pub ")
                .trim_start_matches("async ")
                .trim_start_matches("unsafe ")
                .trim_start_matches("const ");
            if core.starts_with("fn ")
                || core.starts_with("struct ")
                || core.starts_with("enum ")
                || core.starts_with("trait ")
                || core.starts_with("impl ")
                || core.starts_with("impl<")
                || core.starts_with("mod ")
            {
                return Some(format!(
                    "{indent_prefix}{}",
                    trimmed.trim_end_matches('{').trim_end()
                ));
            }
        }
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => {
            let core = trimmed
                .trim_start_matches("export default ")
                .trim_start_matches("export ")
                .trim_start_matches("async ");
            if core.starts_with("function ")
                || core.starts_with("class ")
                || core.starts_with("interface ")
                || core.starts_with("type ")
                || core.starts_with("enum ")
                || trimmed.starts_with("export const ")
            {
                return Some(format!(
                    "{indent_prefix}{}",
                    trimmed.trim_end_matches('{').trim_end()
                ));
            }
        }
        "go" if trimmed.starts_with("func ") || trimmed.starts_with("type ") => {
            return Some(trimmed.trim_end_matches('{').trim_end().to_string());
        }
        "md" | "markdown"
            if trimmed.starts_with("# ")
                || trimmed.starts_with("## ")
                || trimmed.starts_with("### ") =>
        {
            return Some(trimmed.to_string());
        }
        _ => {}
    }
    None
}

fn extract_remaining_outline(
    lines: &[&str],
    from_idx: usize,
    ext: &str,
    max_symbols: usize,
) -> Vec<String> {
    let mut found = Vec::new();
    for (idx, line) in lines.iter().enumerate().skip(from_idx).take(12_000) {
        if let Some(sig) = match_structural_symbol(line, ext) {
            let clipped = if sig.len() > 88 {
                format!("{}...", sig.chars().take(85).collect::<String>())
            } else {
                sig
            };
            found.push(format!("  L{}: {clipped}", idx + 1));
        }
    }
    if found.len() <= max_symbols {
        return found;
    }
    let head = max_symbols.saturating_sub(2).max(2);
    let omitted = found.len().saturating_sub(max_symbols);
    let mut out = found[..head].to_vec();
    out.push(format!("  ... (+{omitted} more symbols) ..."));
    out.extend_from_slice(&found[found.len() - 2..]);
    out
}

pub fn execute_read(
    raw_path: &str,
    offset: Option<usize>,
    limit: Option<usize>,
    hashline_override: Option<bool>,
    opts: &ReadOptions,
    cache: Option<&mut ReadCache>,
) -> Result<String> {
    match execute_read_outcome(raw_path, offset, limit, hashline_override, opts, cache)? {
        ReadOutcome::Text(text) => Ok(text),
        ReadOutcome::Image {
            path,
            media_type,
            bytes,
        } => Ok(format!(
            "Loaded image {path} ({media_type}, {} bytes)",
            bytes.len()
        )),
    }
}

pub fn execute_read_outcome(
    raw_path: &str,
    offset: Option<usize>,
    limit: Option<usize>,
    hashline_override: Option<bool>,
    opts: &ReadOptions,
    cache: Option<&mut ReadCache>,
) -> Result<ReadOutcome> {
    if raw_path.trim().is_empty() {
        bail!("path cannot be empty");
    }
    let full_path = if Path::new(raw_path).is_absolute() {
        PathBuf::from(raw_path)
    } else {
        opts.cwd.join(raw_path)
    };
    assert_readable_target(raw_path, &full_path, &opts.allow_env_templates)?;

    if !full_path.exists() {
        bail!("File not found: {raw_path}");
    }
    let meta = fs::metadata(&full_path)
        .with_context(|| format!("failed to stat {}", full_path.display()))?;
    if meta.is_dir() {
        let mut entries: Vec<String> = fs::read_dir(&full_path)?
            .filter_map(|e| e.ok())
            .take(200)
            .map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    format!("{name}/")
                } else {
                    name
                }
            })
            .collect();
        entries.sort();
        return Ok(ReadOutcome::Text(format!(
            "Directory {raw_path} ({} entries shown):\n{}",
            entries.len(),
            entries.join("\n")
        )));
    }

    let mut header = vec![0u8; HEADER_SNIFF_BYTES.min(meta.len() as usize)];
    if !header.is_empty() {
        let mut f = File::open(&full_path)?;
        let n = f.read(&mut header)?;
        header.truncate(n);
    }

    if let Some(media_type) = sniff_image_mime(&header) {
        if meta.len() > MAX_IMAGE_BYTES {
            return Ok(ReadOutcome::Text(format!(
                "[Image file {raw_path} ({media_type}, {} bytes) exceeds 5MB limit. Resize or crop via bash before reading.]",
                meta.len()
            )));
        }
        let bytes = fs::read(&full_path)
            .with_context(|| format!("failed to read image bytes from {raw_path}"))?;
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            return Ok(ReadOutcome::Text(format!(
                "[Image file {raw_path} ({media_type}, {} bytes) exceeds 5MB limit. Resize or crop via bash before reading.]",
                bytes.len()
            )));
        }
        return Ok(ReadOutcome::Image {
            path: raw_path.to_string(),
            media_type: media_type.to_string(),
            bytes,
        });
    }

    let start_line = offset.unwrap_or(1).max(1);
    let line_limit = limit.unwrap_or(opts.default_limit).clamp(1, 2000);
    let use_hash = hashline_override.unwrap_or(opts.enable_hashline);

    if opts.enable_dedup_guard
        && let Some(cache) = cache
    {
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let size = meta.len();
        let cache_key = format!(
            "{}::{start_line}::{line_limit}::{}",
            full_path.display(),
            if use_hash { 1 } else { 0 }
        );
        if let Some(prev) = cache.entries.get_mut(&cache_key)
            && prev.mtime_ns == mtime_ns
            && prev.size == size
        {
            if prev.seen_count == 1 {
                prev.seen_count = 2;
                return Ok(ReadOutcome::Text(format!(
                    "[{raw_path} (offset={start_line}, limit={line_limit}) unchanged since earlier read in this session ({size} bytes already in context). Call read with the exact same range one more time if you truly need the full text again.]"
                )));
            }
            prev.seen_count = 1;
        } else {
            cache.entries.insert(
                cache_key,
                ReadCacheEntry {
                    full_path: full_path.clone(),
                    mtime_ns,
                    size,
                    seen_count: 1,
                },
            );
        }
    }

    if is_likely_binary(&header) {
        return Ok(ReadOutcome::Text(format!(
            "[Binary file {raw_path} ({} bytes) omitted from text read. Inspect metadata via bash if needed.]",
            meta.len()
        )));
    }

    let raw_text = fs::read_to_string(&full_path)
        .with_context(|| format!("failed to read UTF-8 text from {raw_path}"))?;
    let normalized = raw_text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let start_idx = start_line - 1;
    if start_idx >= lines.len() {
        bail!(
            "Offset {start_line} is beyond end of file {raw_path} ({} lines total)",
            lines.len()
        );
    }

    if lines[start_idx].len() > opts.max_bytes {
        let preview: String = lines[start_idx].chars().take(220).collect();
        return Ok(ReadOutcome::Text(format!(
            "[{raw_path}: line {start_line} alone is {} bytes (exceeds {} byte cap; likely minified). Preview: {preview}... Use bash (head -c / jq / rg) to inspect.]",
            lines[start_idx].len(),
            opts.max_bytes
        )));
    }

    let target_end = (start_idx + line_limit).min(lines.len());
    let mut end_idx = start_idx;
    let mut used = 0usize;
    while end_idx < target_end {
        let lb = lines[end_idx].len() + 12;
        if end_idx > start_idx && used + lb > opts.max_bytes {
            break;
        }
        used += lb;
        end_idx += 1;
    }
    let hit_cap = end_idx < target_end;

    let mut out = format!(
        "[{raw_path}: showing lines {start_line}-{end_idx} of {}]\n{}",
        lines.len(),
        format_lines(&lines, start_idx, end_idx, use_hash)
    );
    if end_idx < lines.len() {
        let cap_note = if hit_cap {
            format!(" ({} byte cap reached)", opts.max_bytes)
        } else {
            String::new()
        };
        out.push_str(&format!(
            "\n[... {} more lines{cap_note}; call read with offset={} to continue ...]",
            lines.len() - end_idx,
            end_idx + 1
        ));
        let ext = full_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let outline = extract_remaining_outline(&lines, end_idx, &ext, 20);
        if !outline.is_empty() {
            out.push_str(&format!(
                "\n[Outline of remaining lines {}-{}:\n{}]",
                end_idx + 1,
                lines.len(),
                outline.join("\n")
            ));
        }
    }
    Ok(ReadOutcome::Text(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedup_guard_and_symbol_outline_work() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("big.rs");
        let mut content = String::new();
        for i in 1..=25 {
            content.push_str(&format!("let x{i} = {i};\n"));
        }
        content.push_str("pub fn hidden_target() {\n    println!(\"ok\");\n}\n");
        fs::write(&f, content).unwrap();

        let opts = ReadOptions {
            cwd: tmp.path().to_path_buf(),
            default_limit: 10,
            ..Default::default()
        };
        let mut cache = ReadCache::default();
        let first =
            execute_read("big.rs", Some(1), Some(10), None, &opts, Some(&mut cache)).unwrap();
        assert!(first.contains("1\tlet x1 = 1;"));
        assert!(first.contains("pub fn hidden_target()"));

        let second =
            execute_read("big.rs", Some(1), Some(10), None, &opts, Some(&mut cache)).unwrap();
        assert!(second.contains("unchanged since earlier read"));

        let third =
            execute_read("big.rs", Some(1), Some(10), None, &opts, Some(&mut cache)).unwrap();
        assert!(third.contains("1\tlet x1 = 1;"));
    }

    #[test]
    fn reads_valid_images_and_enforces_security_and_size_caps() {
        let tmp = tempfile::tempdir().unwrap();
        let png_bytes = [
            0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
        ];
        let jpeg_bytes = [0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        let gif_bytes = b"GIF89a\x01\x00\x01\x00";
        let webp_bytes = b"RIFF\x24\x00\x00\x00WEBPVP8 ";

        fs::write(tmp.path().join("shot.png"), png_bytes).unwrap();
        fs::write(tmp.path().join("photo.jpg"), jpeg_bytes).unwrap();
        fs::write(tmp.path().join("anim.gif"), gif_bytes).unwrap();
        fs::write(tmp.path().join("pic.webp"), webp_bytes).unwrap();
        fs::write(
            tmp.path().join("blob.bin"),
            [0x7Fu8, b'E', b'L', b'F', 0x00],
        )
        .unwrap();
        fs::write(tmp.path().join(".env"), png_bytes).unwrap();

        let big_png = tmp.path().join("huge.png");
        let mut huge = png_bytes.to_vec();
        huge.resize((MAX_IMAGE_BYTES as usize) + 1, 0u8);
        fs::write(&big_png, huge).unwrap();

        let opts = ReadOptions {
            cwd: tmp.path().to_path_buf(),
            ..Default::default()
        };

        for (file, expected_mime) in [
            ("shot.png", "image/png"),
            ("photo.jpg", "image/jpeg"),
            ("anim.gif", "image/gif"),
            ("pic.webp", "image/webp"),
        ] {
            match execute_read_outcome(file, None, None, None, &opts, None).unwrap() {
                ReadOutcome::Image {
                    path,
                    media_type,
                    bytes,
                } => {
                    assert_eq!(path, file);
                    assert_eq!(media_type, expected_mime);
                    assert!(!bytes.is_empty());
                }
                other => panic!("expected image for {file}, got {other:?}"),
            }
        }

        // Non-image binary still returns text omission
        match execute_read_outcome("blob.bin", None, None, None, &opts, None).unwrap() {
            ReadOutcome::Text(s) => assert!(s.contains("[Binary file blob.bin")),
            other => panic!("expected text omission, got {other:?}"),
        }

        // Oversized image returns graceful cap message instead of OOM/error
        match execute_read_outcome("huge.png", None, None, None, &opts, None).unwrap() {
            ReadOutcome::Text(s) => assert!(s.contains("exceeds 5MB limit")),
            other => panic!("expected size cap notice, got {other:?}"),
        }

        // Secret file guard still blocks `.env` even when contents have PNG magic bytes
        assert!(execute_read_outcome(".env", None, None, None, &opts, None).is_err());
    }
}
