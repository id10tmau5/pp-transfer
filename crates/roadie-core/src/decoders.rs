// =============================================================================
// File        : decoders.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-for-propresenter)
// Description : Read-only decoders so scans can look INSIDE compressed files
//               (experimental, opt-in): Snappy blocks, LevelDB tables (.ldb/
//               .sst, ProPresenter's workspace database), gzip and zip.
//               All in memory with strict limits; malformed input returns an
//               error and callers fall back to the raw bytes, so a strange
//               file can never break a transfer. Nothing is written back.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use flate2::read::{DeflateDecoder, GzDecoder};
use std::io::Read;
use std::path::Path;

/// Largest file read at all, largest buffer produced, most entries.
pub const MAX_INPUT: usize = 64 << 20;
pub const MAX_OUTPUT: usize = 256 << 20;
pub const MAX_ENTRIES: usize = 200_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    Malformed(&'static str),
    TooLarge,
    Unsupported(&'static str),
}

type R<T> = Result<T, DecodeError>;

/// Reads a base-128 varint at `pos`, never past `limit`.
pub fn read_varint(buf: &[u8], pos: &mut usize, limit: usize) -> R<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        if *pos >= limit || *pos >= buf.len() || shift > 63 {
            return Err(DecodeError::Malformed("varint"));
        }
        let b = buf[*pos];
        *pos += 1;
        result |= u64::from(b & 0x7F) << shift;
        if b < 0x80 {
            return Ok(result);
        }
        shift += 7;
    }
}

fn read_usize(buf: &[u8], pos: &mut usize, limit: usize, max: usize) -> R<usize> {
    let v = read_varint(buf, pos, limit)?;
    if v > max as u64 {
        return Err(DecodeError::Malformed("value out of range"));
    }
    Ok(v as usize)
}

/// Minimal varint encoding.
pub fn encode_varint(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut b = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            return out;
        }
    }
}

fn le(buf: &[u8], pos: usize, n: usize) -> u64 {
    let mut v = 0u64;
    for i in 0..n {
        v |= u64::from(buf[pos + i]) << (8 * i);
    }
    v
}

/// Raw (block) Snappy decompression with full bounds checks.
pub fn snappy_decompress(src: &[u8]) -> R<Vec<u8>> {
    let mut pos = 0;
    let declared = read_usize(src, &mut pos, src.len(), MAX_OUTPUT)?;
    let mut out: Vec<u8> = Vec::with_capacity(declared);
    while pos < src.len() {
        let tag = src[pos];
        pos += 1;
        let kind = tag & 3;
        if kind == 0 {
            let mut length = (tag >> 2) as usize + 1;
            if length > 60 {
                let extra = length - 60;
                if extra > src.len() - pos {
                    return Err(DecodeError::Malformed("snappy literal header"));
                }
                length = le(src, pos, extra) as usize + 1;
                pos += extra;
            }
            if length > src.len() - pos || length > declared - out.len() {
                return Err(DecodeError::Malformed("snappy literal overrun"));
            }
            out.extend_from_slice(&src[pos..pos + length]);
            pos += length;
            continue;
        }
        let (length, offset) = match kind {
            1 => {
                if pos >= src.len() {
                    return Err(DecodeError::Malformed("snappy copy1"));
                }
                let l = 4 + ((tag >> 2) & 7) as usize;
                let o = ((tag as usize >> 5) << 8) | src[pos] as usize;
                pos += 1;
                (l, o)
            }
            2 => {
                if src.len() - pos < 2 {
                    return Err(DecodeError::Malformed("snappy copy2"));
                }
                let o = le(src, pos, 2) as usize;
                pos += 2;
                ((tag >> 2) as usize + 1, o)
            }
            _ => {
                if src.len() - pos < 4 {
                    return Err(DecodeError::Malformed("snappy copy4"));
                }
                let o = le(src, pos, 4) as usize;
                pos += 4;
                ((tag >> 2) as usize + 1, o)
            }
        };
        if offset == 0 || offset > out.len() || length > declared - out.len() {
            return Err(DecodeError::Malformed("snappy copy out of range"));
        }
        let start = out.len() - offset;
        for i in 0..length {
            let b = out[start + i];
            out.push(b);
        }
    }
    if out.len() != declared {
        return Err(DecodeError::Malformed("snappy length mismatch"));
    }
    Ok(out)
}

/// One LevelDB entry (keys keep the 8-byte sequence/type suffix).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyValue {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}

const TABLE_MAGIC: u64 = 0xDB47_7524_8B80_FB57;
const FOOTER: usize = 48;

pub fn looks_like_table(data: &[u8]) -> bool {
    data.len() >= FOOTER && le(data, data.len() - 8, 8) == TABLE_MAGIC
}

/// Every key/value in a LevelDB .ldb/.sst file.
pub fn leveldb_entries(data: &[u8]) -> R<Vec<KeyValue>> {
    if !looks_like_table(data) {
        return Err(DecodeError::Unsupported("not a LevelDB table"));
    }
    let footer = &data[data.len() - FOOTER..];
    let mut p = 0;
    read_varint(footer, &mut p, footer.len())?;
    read_varint(footer, &mut p, footer.len())?;
    let index_off = read_usize(footer, &mut p, footer.len(), data.len())?;
    let index_size = read_usize(footer, &mut p, footer.len(), data.len())?;
    let index = read_block(data, index_off, index_size)?;
    let mut out = Vec::new();
    for handle in block_entries(&index)? {
        let mut q = 0;
        let off = read_usize(&handle.value, &mut q, handle.value.len(), data.len())?;
        let size = read_usize(&handle.value, &mut q, handle.value.len(), data.len())?;
        out.extend(block_entries(&read_block(data, off, size)?)?);
        if out.len() > MAX_ENTRIES {
            return Err(DecodeError::TooLarge);
        }
    }
    Ok(out)
}

fn read_block(data: &[u8], off: usize, size: usize) -> R<Vec<u8>> {
    if off > data.len() || size > data.len() - off || data.len() - off - size < 5 {
        return Err(DecodeError::Malformed("block outside file"));
    }
    let raw = &data[off..off + size];
    match data[off + size] {
        0 => Ok(raw.to_vec()),
        1 => snappy_decompress(raw),
        _ => Err(DecodeError::Unsupported("block compression")),
    }
}

fn block_entries(block: &[u8]) -> R<Vec<KeyValue>> {
    if block.len() < 4 {
        return Err(DecodeError::Malformed("short block"));
    }
    let restarts = le(block, block.len() - 4, 4) as usize;
    if restarts > (block.len() - 4) / 4 {
        return Err(DecodeError::Malformed("restart count"));
    }
    let limit = block.len() - 4 - 4 * restarts;
    let mut pos = 0;
    let mut last: Vec<u8> = Vec::new();
    let mut out = Vec::new();
    while pos < limit {
        let shared = read_usize(block, &mut pos, limit, limit)?;
        let unshared = read_usize(block, &mut pos, limit, limit)?;
        let vlen = read_usize(block, &mut pos, limit, limit)?;
        if shared > last.len() || unshared > limit - pos || vlen > limit - pos - unshared {
            return Err(DecodeError::Malformed("entry overrun"));
        }
        let mut key = last[..shared].to_vec();
        key.extend_from_slice(&block[pos..pos + unshared]);
        pos += unshared;
        let value = block[pos..pos + vlen].to_vec();
        pos += vlen;
        last = key.clone();
        out.push(KeyValue { key, value });
        if out.len() > MAX_ENTRIES {
            return Err(DecodeError::TooLarge);
        }
    }
    Ok(out)
}

pub fn looks_like_gzip(d: &[u8]) -> bool {
    d.len() >= 18 && d[0] == 0x1F && d[1] == 0x8B && d[2] == 8
}

pub fn looks_like_zip(d: &[u8]) -> bool {
    d.len() >= 22 && d[..4] == [0x50, 0x4B, 0x03, 0x04]
}

/// Reads at most MAX_OUTPUT bytes from a decoder.
fn read_limited<Rd: Read>(r: Rd) -> R<Vec<u8>> {
    let mut out = Vec::new();
    r.take(MAX_OUTPUT as u64 + 1).read_to_end(&mut out).map_err(|_| DecodeError::Malformed("deflate"))?;
    if out.len() > MAX_OUTPUT {
        return Err(DecodeError::TooLarge);
    }
    Ok(out)
}

/// gzip (all members) with an output cap.
pub fn gunzip(data: &[u8]) -> R<Vec<u8>> {
    if !looks_like_gzip(data) {
        return Err(DecodeError::Unsupported("not gzip"));
    }
    read_limited(GzDecoder::new(data))
}

/// Stored and deflated entries of a zip held in memory (encrypted and
/// zip64 entries are skipped).
pub fn unzip_entries(data: &[u8]) -> R<Vec<(String, Vec<u8>)>> {
    if !looks_like_zip(data) {
        return Err(DecodeError::Unsupported("not zip"));
    }
    let floor = data.len().saturating_sub(65_557);
    let mut eocd = None;
    let mut i = data.len() - 22;
    loop {
        if data[i..i + 4] == [0x50, 0x4B, 0x05, 0x06] {
            eocd = Some(i);
            break;
        }
        if i == floor {
            break;
        }
        i -= 1;
    }
    let eocd = eocd.ok_or(DecodeError::Malformed("zip end record"))?;
    let count = le(data, eocd + 10, 2) as usize;
    let dir_size = le(data, eocd + 12, 4) as usize;
    let dir_off = le(data, eocd + 16, 4) as usize;
    if count > 10_000 || dir_off > data.len() || dir_size > data.len() - dir_off {
        return Err(DecodeError::Malformed("zip directory"));
    }
    let mut pos = dir_off;
    let mut out = Vec::new();
    let mut total = 0usize;
    for _ in 0..count {
        if data.len().saturating_sub(pos) < 46 || le(data, pos, 4) != 0x0201_4B50 {
            return Err(DecodeError::Malformed("zip central header"));
        }
        let flags = le(data, pos + 8, 2);
        let method = le(data, pos + 10, 2);
        let csize = le(data, pos + 20, 4) as usize;
        let size = le(data, pos + 24, 4) as usize;
        let nlen = le(data, pos + 28, 2) as usize;
        let xlen = le(data, pos + 30, 2) as usize;
        let clen = le(data, pos + 32, 2) as usize;
        let lho = le(data, pos + 42, 4) as usize;
        if data.len().saturating_sub(pos + 46) < nlen {
            return Err(DecodeError::Malformed("zip name"));
        }
        let name = String::from_utf8_lossy(&data[pos + 46..pos + 46 + nlen]).into_owned();
        pos += 46 + nlen + xlen + clen;
        if flags & 1 != 0 || csize == 0xFFFF_FFFF || size == 0xFFFF_FFFF {
            continue;
        }
        if size > MAX_OUTPUT || total + size > 4 * MAX_OUTPUT {
            return Err(DecodeError::TooLarge);
        }
        if lho > data.len().saturating_sub(30) || le(data, lho, 4) != 0x0403_4B50 {
            return Err(DecodeError::Malformed("zip local header"));
        }
        let start = lho + 30 + le(data, lho + 26, 2) as usize + le(data, lho + 28, 2) as usize;
        if start > data.len() || csize > data.len() - start {
            return Err(DecodeError::Malformed("zip data"));
        }
        let blob = &data[start..start + csize];
        let content = match method {
            0 => blob.to_vec(),
            8 => read_limited(DeflateDecoder::new(blob))?,
            _ => continue,
        };
        if content.len() != size {
            return Err(DecodeError::Malformed("zip size"));
        }
        total += size;
        out.push((name, content));
    }
    Ok(out)
}

/// Decoded contents of a container; empty for plain or undecodable data.
pub fn expanded(bytes: &[u8], file_name: &str) -> Vec<Vec<u8>> {
    let ext = Path::new(file_name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let result = if looks_like_gzip(bytes) {
        gunzip(bytes).map(|b| vec![b])
    } else if looks_like_zip(bytes) {
        unzip_entries(bytes).map(|v| v.into_iter().map(|(_, d)| d).collect())
    } else if (ext == "ldb" || ext == "sst") && looks_like_table(bytes) {
        leveldb_entries(bytes).map(|entries| {
            let mut joined = Vec::new();
            for kv in entries {
                joined.extend_from_slice(&kv.key);
                joined.push(0);
                joined.extend_from_slice(&kv.value);
                joined.push(0);
                if joined.len() > MAX_OUTPUT {
                    break;
                }
            }
            vec![joined]
        })
    } else {
        return vec![];
    };
    result.unwrap_or_default()
}

/// Buffers worth scanning: the raw file, plus (when `expand`) decoded
/// contents of supported containers, one level deep.
pub fn buffers(path: &Path, expand: bool) -> Vec<Vec<u8>> {
    let Ok(meta) = std::fs::metadata(path) else { return vec![] };
    if meta.len() > MAX_INPUT as u64 {
        return vec![];
    }
    let Ok(raw) = std::fs::read(path) else { return vec![] };
    if !expand {
        return vec![raw];
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut out = expanded(&raw, &name);
    out.insert(0, raw);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SNAPPY: &[u8] = include_bytes!("../tests/vectors/snappy.bin");
    const TABLE: &[u8] = include_bytes!("../tests/vectors/leveldb-table.ldb");
    const GZ: &[u8] = include_bytes!("../tests/vectors/sample.gz");
    const ZIP: &[u8] = include_bytes!("../tests/vectors/sample.zip");

    #[test]
    fn snappy_matches_reference() {
        let out = snappy_decompress(SNAPPY).unwrap();
        assert_eq!(out.len(), 1136);
        assert_eq!(crate::support::sha256_bytes(&out), "855396b8de8e297c4fbca782fe6b396251f7001d82583dcda3e70eff8384f36b");
    }

    #[test]
    fn damage_never_panics() {
        let mut seed = 7u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        for _ in 0..2000 {
            let mut s = SNAPPY.to_vec();
            let mut t = TABLE.to_vec();
            let mut z = ZIP.to_vec();
            for _ in 0..1 + next() % 6 {
                let i = next() % s.len();
                s[i] = next() as u8;
                let j = next() % t.len();
                t[j] = next() as u8;
                let k = next() % z.len();
                z[k] = next() as u8;
            }
            let _ = snappy_decompress(&s);
            let _ = leveldb_entries(&t);
            let _ = unzip_entries(&z);
        }
        assert!(snappy_decompress(&[0x05, 0x01]).is_err());
        assert!(snappy_decompress(&[0xFF, 0xFF, 0xFF, 0xFF, 0x7F]).is_err());
    }

    #[test]
    fn leveldb_from_real_leveldb() {
        let entries = leveldb_entries(TABLE).unwrap();
        let mut user = std::collections::HashMap::new();
        for kv in entries {
            let k = String::from_utf8_lossy(&kv.key[..kv.key.len() - 8]).into_owned();
            user.entry(k).or_insert_with(|| String::from_utf8_lossy(&kv.value).into_owned());
        }
        assert_eq!(user.len(), 151);
        assert_eq!(user["special"], "file:///Volumes/Show%20Drive/loops/intro.mov");
        assert!(user["key-0042"].starts_with("file:///Users/alice/Downloads/pp-test/bg42.png"));
    }

    #[test]
    fn gzip_and_zip() {
        let gz = gunzip(GZ).unwrap();
        assert!(String::from_utf8_lossy(&gz).contains("file:///Users/alice/Downloads/zipped/intro.mov"));
        let e = unzip_entries(ZIP).unwrap();
        assert_eq!(e.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["data.pro", "meta.txt"]);
        assert_eq!(e[1].1, b"stored entry");
        assert!(String::from_utf8_lossy(&e[0].1).contains("intro.mov"));
        let mut junk = vec![0x1F, 0x8B, 8];
        junk.extend([0u8; 30]);
        assert!(expanded(&junk, "x.gz").is_empty());
    }
}
