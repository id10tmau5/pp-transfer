// =============================================================================
// File        : relink.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Experimental, opt-in link rewriting. When outside files land
//               somewhere new on this computer (a chosen folder, a different
//               user name, or another drive letter), ProPresenter files that
//               point at the old location are updated to point at the new one.
//
//               ProPresenter files are protobuf: every text field carries
//               its own length, so a find-and-replace would corrupt them.
//               This walks the message structure without a schema, rewrites
//               only URL messages (field 1 = "file:///..." string exactly
//               matching a moved file, field 4 = LocalRelativePath) and fixes
//               every enclosing length. A reverse pass must reproduce the
//               original bytes exactly, or the file is left untouched.
//               Callers save each file into the restore point before writing,
//               so Undo puts the original back.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::decoders::{encode_varint, read_varint};
use crate::external::{tag_folder, ExternalRootTag};
use crate::model::Platform;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

pub const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Field {
    start: usize,
    payload_start: usize,
    end: usize,
    number: u64,
    wire: u8,
}

/// Fields of the message in `buf`; None if it isn't a clean message.
fn fields(buf: &[u8]) -> Option<Vec<Field>> {
    if buf.is_empty() {
        return None;
    }
    let limit = buf.len();
    let mut pos = 0usize;
    let mut out = Vec::new();
    while pos < limit {
        let start = pos;
        let key = read_varint(buf, &mut pos, limit).ok()?;
        let number = key >> 3;
        let wire = (key & 7) as u8;
        if !(1..=536_870_911).contains(&number) {
            return None;
        }
        match wire {
            0 => {
                read_varint(buf, &mut pos, limit).ok()?;
                out.push(Field { start, payload_start: pos, end: pos, number, wire });
            }
            1 | 5 => {
                let size = if wire == 1 { 8 } else { 4 };
                if limit - pos < size {
                    return None;
                }
                pos += size;
                out.push(Field { start, payload_start: pos - size, end: pos, number, wire });
            }
            2 => {
                let len = read_varint(buf, &mut pos, limit).ok()?;
                if len > (limit - pos) as u64 {
                    return None;
                }
                let end = pos + len as usize;
                out.push(Field { start, payload_start: pos, end, number, wire });
                pos = end;
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Offered each (message, depth); returns replacement bytes or None.
type Rewriter<'a> = dyn FnMut(&[u8], usize) -> Option<Vec<u8>> + 'a;

/// Post-order rewrite: nested messages first, then `f` is offered this
/// message. Returns new bytes, or None when nothing changed.
fn transform(buf: &[u8], depth: usize, f: &mut Rewriter) -> Option<Vec<u8>> {
    if depth > MAX_DEPTH {
        return None;
    }
    let parsed = fields(buf)?;
    let mut rebuilt: Vec<u8> = Vec::new();
    let mut changed = false;
    let mut last = 0usize;
    for fl in parsed.iter().filter(|fl| fl.wire == 2 && fl.end > fl.payload_start) {
        let Some(inner) = transform(&buf[fl.payload_start..fl.end], depth + 1, f) else { continue };
        if !changed {
            rebuilt.reserve(buf.len() + 64);
        }
        rebuilt.extend_from_slice(&buf[last..fl.start]);
        rebuilt.extend(encode_varint((fl.number << 3) | 2));
        rebuilt.extend(encode_varint(inner.len() as u64));
        rebuilt.extend(inner);
        last = fl.end;
        changed = true;
    }
    if changed {
        rebuilt.extend_from_slice(&buf[last..]);
        let replaced = f(&rebuilt, depth);
        return Some(replaced.unwrap_or(rebuilt));
    }
    f(buf, depth)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelinkError {
    NotProtobuf,
    RoundTripFailed,
}

impl std::fmt::Display for RelinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotProtobuf => write!(f, "not a ProPresenter (protobuf) file"),
            Self::RoundTripFailed => write!(f, "safety check failed, so the file was left untouched"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Replacement {
    /// New absolute "file:///..." string.
    pub absolute: Vec<u8>,
    /// New encoded LocalRelativePath (None = drop the old one).
    pub local: Option<Vec<u8>>,
}

pub type Mapping = HashMap<Vec<u8>, Replacement>;

/// ProPresenter's LocalRelativePath roots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalRoot {
    Boot = 1,
    Home = 2,
    Documents = 3,
    Downloads = 4,
    Music = 5,
    Pictures = 6,
    Movies = 7,
    ApplicationSupport = 8,
    Shared = 9,
    Desktop = 11,
}

/// Percent-encodes a path into a file URL. `strict` encodes everything but
/// unreserved characters; otherwise RFC 3986 sub-delimiters stay as they are
/// (how macOS writes them).
fn file_url(path: &str, strict: bool) -> String {
    let normalized = path.replace('\\', "/");
    let mut out = String::from("file://");
    if !normalized.starts_with('/') {
        out.push('/');
    }
    for ch in normalized.chars() {
        let keep = ch.is_ascii_alphanumeric() || "/-_.~".contains(ch) || (ch == ':') || (!strict && "!$&'()*+,;=@".contains(ch));
        if keep {
            out.push(ch);
        } else {
            let mut b = [0u8; 4];
            for byte in ch.encode_utf8(&mut b).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    out
}

/// Every spelling a link to `path` may have in a ProPresenter file.
pub fn url_variants(path: &str) -> BTreeSet<String> {
    let mut v = BTreeSet::new();
    v.insert(file_url(path, true));
    v.insert(file_url(path, false));
    let normalized = path.replace('\\', "/");
    v.insert(if normalized.starts_with('/') { format!("file://{normalized}") } else { format!("file:///{normalized}") });
    // Windows drive letters are written in either case.
    let more: Vec<String> = v
        .iter()
        .filter_map(|u| {
            let b = u.as_bytes();
            (b.len() > 10 && b[8].is_ascii_alphabetic() && b[9] == b':').then(|| {
                let mut s = u.clone();
                let c = b[8] as char;
                let flipped = if c.is_ascii_uppercase() { c.to_ascii_lowercase() } else { c.to_ascii_uppercase() };
                s.replace_range(8..9, &flipped.to_string());
                s
            })
        })
        .collect();
    v.extend(more);
    v
}

/// Which ProPresenter root `path` falls under, and the path below it.
pub fn local_path(path: &Path, home: &Path) -> (LocalRoot, String) {
    let rel = |base: &Path| -> Option<String> {
        let r = path.strip_prefix(base).ok()?;
        let s = r.to_string_lossy().replace('\\', "/");
        (!s.is_empty()).then_some(s)
    };
    for (tag, root) in [
        (ExternalRootTag::Documents, LocalRoot::Documents),
        (ExternalRootTag::Downloads, LocalRoot::Downloads),
        (ExternalRootTag::Music, LocalRoot::Music),
        (ExternalRootTag::Pictures, LocalRoot::Pictures),
        (ExternalRootTag::Movies, LocalRoot::Movies),
        (ExternalRootTag::Desktop, LocalRoot::Desktop),
        (ExternalRootTag::AppSupport, LocalRoot::ApplicationSupport),
        (ExternalRootTag::Shared, LocalRoot::Shared),
    ] {
        if let Some(base) = tag_folder(tag, home) {
            if let Some(r) = rel(&base) {
                return (root, r);
            }
        }
    }
    if let Some(r) = rel(home) {
        return (LocalRoot::Home, r);
    }
    let s = path.to_string_lossy().replace('\\', "/");
    let s = if Platform::current() == Platform::Windows { s } else { s.trim_start_matches('/').to_string() };
    (LocalRoot::Boot, s)
}

pub fn encode_local(root: LocalRoot, path: &str) -> Vec<u8> {
    let p = path.as_bytes();
    let mut out = vec![0x08];
    out.extend(encode_varint(root as u64));
    out.push(0x12);
    out.extend(encode_varint(p.len() as u64));
    out.extend_from_slice(p);
    out
}

/// Byte strings to look for, mapped to their replacement, from old path ->
/// new path (paths as the source computer / this computer write them).
pub fn mapping(old_to_new: &[(String, std::path::PathBuf)], home: &Path) -> Mapping {
    let mut out = Mapping::new();
    for (old, new) in old_to_new {
        let new_str = new.to_string_lossy();
        if old.as_str() == new_str {
            continue;
        }
        let (root, rel) = local_path(new, home);
        let rep = Replacement { absolute: file_url(&new_str, true).into_bytes(), local: Some(encode_local(root, &rel)) };
        for v in url_variants(old) {
            out.insert(v.into_bytes(), rep.clone());
        }
    }
    out
}

/// True when the data mentions any old link at all (cheap pre-check): one
/// pass over the data, however many files moved.
pub fn mentions_any(data: &[u8], map: &Mapping) -> bool {
    const START: &[u8] = b"file://";
    let lengths: std::collections::BTreeSet<usize> = map.keys().map(Vec::len).filter(|n| *n >= START.len()).collect();
    (0..data.len())
        .filter(|at| data[*at] == b'f' && data[*at..].starts_with(START))
        .any(|at| lengths.iter().filter_map(|n| data.get(at..at + n)).any(|link| map.contains_key(link)))
}

/// Rewrites matching URL messages. Returns the new bytes and the number of
/// links changed (0 = untouched). An error means the file must be left alone.
pub fn relink(data: &[u8], map: &Mapping) -> Result<(Vec<u8>, usize), RelinkError> {
    if fields(data).is_none() {
        return Err(RelinkError::NotProtobuf);
    }
    let mut log: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    let forward = transform(data, 0, &mut |buf, depth| {
        if depth == 0 {
            return None; // the file's top-level message is never a URL
        }
        let parsed = fields(buf)?;
        let hit = parsed.iter().find(|f| f.number == 1 && f.wire == 2)?;
        let rep = map.get(&buf[hit.payload_start..hit.end])?;
        let mut out = Vec::with_capacity(buf.len() + 64);
        for f in &parsed {
            if f.number == 1 && f.wire == 2 {
                out.push(0x0A);
                out.extend(encode_varint(rep.absolute.len() as u64));
                out.extend_from_slice(&rep.absolute);
            } else if f.number == 4 && f.wire == 2 {
                if let Some(local) = &rep.local {
                    out.push(0x22);
                    out.extend(encode_varint(local.len() as u64));
                    out.extend_from_slice(local);
                }
            } else {
                out.extend_from_slice(&buf[f.start..f.end]);
            }
        }
        log.push((buf.to_vec(), out.clone()));
        Some(out)
    });
    let Some(new) = forward.filter(|_| !log.is_empty()) else { return Ok((data.to_vec(), 0)) };

    // Proof: putting every original URL message back must reproduce the
    // original file byte-for-byte.
    let mut reverse: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
    for (before, after) in &log {
        if let Some(existing) = reverse.get(after) {
            if existing != before {
                return Err(RelinkError::RoundTripFailed);
            }
        }
        reverse.insert(after.clone(), before.clone());
    }
    let back = transform(&new, 0, &mut |buf, depth| if depth > 0 { reverse.get(buf).cloned() } else { None });
    if back.as_deref() != Some(data) {
        return Err(RelinkError::RoundTripFailed);
    }
    Ok((new, log.len()))
}

/// Results of one relink pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelinkSummary {
    pub updated_files: Vec<String>,
    pub links_changed: usize,
    /// Mention a moved file but couldn't be updated safely.
    pub not_updated: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGINAL: &[u8] = include_bytes!("../tests/vectors/relink-original.bin");
    const EXPECTED: &[u8] = include_bytes!("../tests/vectors/relink-expected.bin");
    const LOCAL: &[u8] = include_bytes!("../tests/vectors/relink-local.bin");

    #[test]
    fn matches_reference_vector() {
        let mut map = Mapping::new();
        map.insert(
            b"file:///Users/alice/Downloads/pp-test/bg%20one.png".to_vec(),
            Replacement {
                absolute: b"file:///Volumes/Show%20Drive/Imported/downloads/pp-test/bg%20one.png".to_vec(),
                local: Some(LOCAL.to_vec()),
            },
        );
        let (out, n) = relink(ORIGINAL, &map).unwrap();
        assert_eq!(n, 4);
        assert_eq!(out, EXPECTED);
        assert_eq!(encode_local(LocalRoot::Boot, "Volumes/Show Drive/Imported/downloads/pp-test/bg one.png"), LOCAL);
    }

    #[test]
    fn garbage_is_never_touched() {
        let mut map = Mapping::new();
        map.insert(b"file:///x".to_vec(), Replacement { absolute: b"file:///y".to_vec(), local: None });
        let mut seed = 9u64;
        for _ in 0..2000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let len = (seed >> 33) as usize % 400;
            let blob: Vec<u8> = (0..len)
                .map(|i| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(i as u64);
                    (seed >> 56) as u8
                })
                .collect();
            if let Ok((out, n)) = relink(&blob, &map) {
                assert_eq!(n, 0);
                assert_eq!(out, blob);
            }
        }
    }

    #[test]
    fn spellings() {
        let v = url_variants("/Users/a/My Show (1)/x.mov");
        assert!(v.contains("file:///Users/a/My%20Show%20%281%29/x.mov"));
        assert!(v.contains("file:///Users/a/My%20Show%20(1)/x.mov"));
        let w = url_variants("D:\\Media\\bg.png");
        assert!(w.contains("file:///D:/Media/bg.png"));
        assert!(w.contains("file:///d:/Media/bg.png"));
    }
}
