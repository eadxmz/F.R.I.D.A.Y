use anyhow::{bail, Context, Result};
use crc32fast::Hasher;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

#[derive(Debug, Clone)]
struct ZipEntry {
    name: String,
    crc32: u32,
    uncompressed_len: u32,
    compressed_bytes: Vec<u8>,
    method: u16, // 0 = stored, 8 = deflate
}

/// Pure-Rust ZIP builder supporting Deflate (method 8) for XML and Stored (method 0) for PNG/JPEG media.
#[derive(Default)]
pub struct ZipBuilder {
    entries: Vec<ZipEntry>,
}

impl ZipBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_text(&mut self, path_in_zip: &str, text: &str) {
        self.add_bytes(path_in_zip, text.as_bytes(), true);
    }

    pub fn add_bytes(&mut self, path_in_zip: &str, data: &[u8], compress: bool) {
        let norm_name = path_in_zip.replace('\\', "/");
        let mut hasher = Hasher::new();
        hasher.update(data);
        let crc32 = hasher.finalize();

        let (compressed_bytes, method) = if compress && data.len() > 64 {
            let mut enc = DeflateEncoder::new(Vec::with_capacity(data.len() / 2), Compression::fast());
            if enc.write_all(data).is_ok() {
                if let Ok(done) = enc.finish() {
                    if done.len() < data.len() {
                        (done, 8u16)
                    } else {
                        (data.to_vec(), 0u16)
                    }
                } else {
                    (data.to_vec(), 0u16)
                }
            } else {
                (data.to_vec(), 0u16)
            }
        } else {
            (data.to_vec(), 0u16)
        };

        // Replace existing entry if updated
        self.entries.retain(|e| e.name != norm_name);
        self.entries.push(ZipEntry {
            name: norm_name,
            crc32,
            uncompressed_len: data.len() as u32,
            compressed_bytes,
            method,
        });
    }

    pub fn finish_bytes(&self) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(64 * 1024);
        let mut cd = Vec::with_capacity(8 * 1024);

        for ent in &self.entries {
            let name_bytes = ent.name.as_bytes();
            let local_offset = out.len() as u32;
            let comp_len = ent.compressed_bytes.len() as u32;

            // Local file header (30 bytes + name)
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag
            out.extend_from_slice(&ent.method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // mod time
            out.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
            out.extend_from_slice(&ent.crc32.to_le_bytes());
            out.extend_from_slice(&comp_len.to_le_bytes());
            out.extend_from_slice(&ent.uncompressed_len.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&ent.compressed_bytes);

            // Central directory header (46 bytes + name)
            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes()); // version made by
            cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
            cd.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
            cd.extend_from_slice(&ent.method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0x5421u16.to_le_bytes());
            cd.extend_from_slice(&ent.crc32.to_le_bytes());
            cd.extend_from_slice(&comp_len.to_le_bytes());
            cd.extend_from_slice(&ent.uncompressed_len.to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes()); // extra len
            cd.extend_from_slice(&0u16.to_le_bytes()); // comment len
            cd.extend_from_slice(&0u16.to_le_bytes()); // disk start
            cd.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            cd.extend_from_slice(&0u32.to_le_bytes()); // external attrs
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }

        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        let count = self.entries.len() as u16;
        out.extend_from_slice(&cd);

        // End of central directory (22 bytes)
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());

        Ok(out)
    }

    #[allow(dead_code)]
    pub fn write_to_file(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = self.finish_bytes()?;
        std::fs::write(path, bytes).with_context(|| format!("Failed writing {}", path.display()))
    }
}

/// Reads and decompresses matching entries from a `.docx`, `.pptx`, or `.xlsx` ZIP archive in memory.
/// Bounded to prevent huge archives from bloating potato-PC RAM.
pub fn read_zip_entries_matching(
    zip_path: &Path,
    predicate: impl Fn(&str) -> bool,
    max_total_uncompressed: usize,
) -> Result<Vec<(String, Vec<u8>)>> {
    let mut f = File::open(zip_path)?;
    let file_len = f.metadata()?.len() as usize;
    if file_len < 22 {
        bail!("File too small to be a valid OOXML ZIP");
    }

    let tail_len = file_len.min(65_557);
    f.seek(SeekFrom::Start((file_len - tail_len) as u64))?;
    let mut tail = vec![0u8; tail_len];
    f.read_exact(&mut tail)?;

    let eocd_rel = (0..=tail_len.saturating_sub(22))
        .rev()
        .find(|&i| tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
        .context("Missing ZIP end-of-central-directory record")?;

    let entry_count = u16::from_le_bytes([tail[eocd_rel + 10], tail[eocd_rel + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        tail[eocd_rel + 12],
        tail[eocd_rel + 13],
        tail[eocd_rel + 14],
        tail[eocd_rel + 15],
    ]) as usize;
    let cd_offset = u32::from_le_bytes([
        tail[eocd_rel + 16],
        tail[eocd_rel + 17],
        tail[eocd_rel + 18],
        tail[eocd_rel + 19],
    ]) as usize;

    if cd_offset + cd_size > file_len || cd_size > 16 * 1024 * 1024 {
        bail!("Invalid ZIP central directory bounds");
    }

    f.seek(SeekFrom::Start(cd_offset as u64))?;
    let mut cd = vec![0u8; cd_size];
    f.read_exact(&mut cd)?;

    let mut out = Vec::new();
    let mut total_acc = 0usize;
    let mut pos = 0usize;

    for _ in 0..entry_count {
        if pos + 46 > cd.len() || cd[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
            break;
        }
        let method = u16::from_le_bytes([cd[pos + 10], cd[pos + 11]]);
        let comp_size =
            u32::from_le_bytes([cd[pos + 20], cd[pos + 21], cd[pos + 22], cd[pos + 23]]) as usize;
        let name_len = u16::from_le_bytes([cd[pos + 28], cd[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd[pos + 30], cd[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([cd[pos + 32], cd[pos + 33]]) as usize;
        let local_off =
            u32::from_le_bytes([cd[pos + 42], cd[pos + 43], cd[pos + 44], cd[pos + 45]]) as u64;

        if pos + 46 + name_len > cd.len() {
            break;
        }
        let name = String::from_utf8_lossy(&cd[pos + 46..pos + 46 + name_len]).into_owned();
        pos += 46 + name_len + extra_len + comment_len;

        if !predicate(&name) || comp_size > 8 * 1024 * 1024 {
            continue;
        }

        f.seek(SeekFrom::Start(local_off))?;
        let mut lhdr = [0u8; 30];
        if f.read_exact(&mut lhdr).is_err() || lhdr[0..4] != [0x50, 0x4b, 0x03, 0x04] {
            continue;
        }
        let lname_len = u16::from_le_bytes([lhdr[26], lhdr[27]]) as i64;
        let lextra_len = u16::from_le_bytes([lhdr[28], lhdr[29]]) as i64;
        f.seek(SeekFrom::Current(lname_len + lextra_len))?;

        let mut comp_buf = vec![0u8; comp_size];
        if f.read_exact(&mut comp_buf).is_err() {
            continue;
        }

        let raw_bytes = match method {
            0 => comp_buf,
            8 => {
                let mut dec = DeflateDecoder::new(&comp_buf[..]);
                let mut decomp = Vec::new();
                let mut tmp = [0u8; 8192];
                loop {
                    match dec.read(&mut tmp) {
                        Ok(0) => break,
                        Ok(n) => {
                            if total_acc + decomp.len() + n > max_total_uncompressed {
                                break;
                            }
                            decomp.extend_from_slice(&tmp[..n]);
                        }
                        Err(_) => break,
                    }
                }
                decomp
            }
            _ => continue,
        };

        total_acc += raw_bytes.len();
        out.push((name, raw_bytes));
        if total_acc >= max_total_uncompressed {
            break;
        }
    }

    Ok(out)
}

/// Fast streaming text extractor for OOXML `.docx`, `.xlsx`, `.pptx` documents and PDF text streams.
pub fn extract_document_plain_text(path: &Path, max_chars: usize) -> String {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_lowercase)
        .unwrap_or_default();

    match ext.as_str() {
        "docx" => {
            if let Ok(parts) = read_zip_entries_matching(
                path,
                |n| n.eq_ignore_ascii_case("word/document.xml")
                    || n.starts_with("word/header")
                    || n.starts_with("word/footer"),
                2 * 1024 * 1024,
            ) {
                return xml_parts_to_text(&parts, max_chars);
            }
        }
        "xlsx" | "xlsm" => {
            if let Ok(parts) = read_zip_entries_matching(
                path,
                |n| n.eq_ignore_ascii_case("xl/sharedStrings.xml")
                    || (n.starts_with("xl/worksheets/sheet") && n.ends_with(".xml")),
                2 * 1024 * 1024,
            ) {
                return xml_parts_to_text(&parts, max_chars);
            }
        }
        "pptx" | "deckcraft" => {
            if let Ok(parts) = read_zip_entries_matching(
                path,
                |n| n.starts_with("ppt/slides/slide") && n.ends_with(".xml"),
                2 * 1024 * 1024,
            ) {
                return xml_parts_to_text(&parts, max_chars);
            }
        }
        "pdf" => {
            if let Ok(bytes) = std::fs::read(path) {
                return extract_pdf_text_with_flate(&bytes, max_chars);
            }
        }
        _ => {
            if let Ok(raw) = std::fs::read(path) {
                let s = String::from_utf8_lossy(&raw);
                return s.chars().take(max_chars).collect();
            }
        }
    }
    String::new()
}

fn xml_parts_to_text(parts: &[(String, Vec<u8>)], max_chars: usize) -> String {
    let mut out = String::new();
    for (_, bytes) in parts {
        let s = String::from_utf8_lossy(bytes);
        let mut in_tag = false;
        let mut cur_word = String::new();
        for ch in s.chars() {
            if ch == '<' {
                in_tag = true;
                if !cur_word.is_empty() {
                    out.push_str(&unescape_xml_entities(&cur_word));
                    out.push(' ');
                    cur_word.clear();
                    if out.len() >= max_chars {
                        return out.chars().take(max_chars).collect();
                    }
                }
            } else if ch == '>' {
                in_tag = false;
            } else if !in_tag {
                cur_word.push(ch);
            }
        }
        if !cur_word.is_empty() {
            out.push_str(&unescape_xml_entities(&cur_word));
            out.push('\n');
        }
    }
    out.chars().take(max_chars).collect()
}

pub fn unescape_xml_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// Extracts literal `(text)` operators + FlateDecode PDF streams in memory.
pub fn extract_pdf_text_with_flate(bytes: &[u8], max_chars: usize) -> String {
    let mut out = String::new();
    // 1. Scan uncompressed literal strings
    collect_pdf_parens(&String::from_utf8_lossy(bytes), &mut out, max_chars);

    // 2. Scan FlateDecode `stream ... endstream` compressed content streams
    if out.len() < max_chars {
        let slice = if bytes.len() > 4 * 1024 * 1024 {
            &bytes[..4 * 1024 * 1024]
        } else {
            bytes
        };
        let mut pos = 0usize;
        while pos + 16 < slice.len() && out.len() < max_chars {
            let Some(rel) = find_subslice(&slice[pos..], b"stream") else {
                break;
            };
            let mut st = pos + rel + 6;
            if st < slice.len() && slice[st] == b'\r' {
                st += 1;
            }
            if st < slice.len() && slice[st] == b'\n' {
                st += 1;
            }
            let Some(end_rel) = find_subslice(&slice[st..], b"endstream") else {
                break;
            };
            let raw_stream = &slice[st..st + end_rel];
            if raw_stream.len() >= 10 && raw_stream.len() <= 512 * 1024 {
                // Zlib-wrapped streams usually start with 0x78
                if raw_stream[0] == 0x78 {
                    let mut dec = flate2::read::ZlibDecoder::new(raw_stream);
                    let mut decomp = String::new();
                    if dec.read_to_string(&mut decomp).is_ok() {
                        collect_pdf_parens(&decomp, &mut out, max_chars);
                    }
                }
            }
            pos = st + end_rel + 9;
        }
    }

    out.chars().take(max_chars).collect()
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn collect_pdf_parens(src: &str, out: &mut String, max_chars: usize) {
    let mut in_paren = false;
    let mut esc = false;
    let mut cur = String::new();
    for c in src.chars() {
        if out.len() >= max_chars {
            break;
        }
        if esc {
            cur.push(c);
            esc = false;
            continue;
        }
        if c == '\\' && in_paren {
            esc = true;
            continue;
        }
        if c == '(' && !in_paren {
            in_paren = true;
            cur.clear();
        } else if c == ')' && in_paren {
            in_paren = false;
            if cur.len() >= 2 && cur.chars().all(|ch| !ch.is_control()) {
                out.push_str(&cur);
                out.push(' ');
            }
        } else if in_paren && cur.len() < 512 {
            cur.push(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_zip_roundtrip_and_text_extract() {
        let tmp = std::env::temp_dir().join("friday_zip_roundtrip_test.docx");
        let mut zb = ZipBuilder::new();
        zb.add_text("word/document.xml", "<w:document><w:body><w:p><w:r><w:t>Logarithm</w:t></w:r><w:r><w:t>0.3010</w:t></w:r></w:p></w:body></w:document>");
        zb.write_to_file(&tmp).unwrap();

        let txt = extract_document_plain_text(&tmp, 1024);
        assert!(txt.contains("Logarithm") && txt.contains("0.3010"), "got: {}", txt);
        let _ = std::fs::remove_file(&tmp);
    }
}
