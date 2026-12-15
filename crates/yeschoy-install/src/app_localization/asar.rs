//! Pure-Rust Electron ASAR archive reader, patcher, and integrity updater.
//!
//! Electron stores desktop app resources in ASAR archives:
//! `[u32(4), u32(header_pickle_len), u32(payload_len), i32(json_len), json_bytes, pad4, file_payloads...]`
//!
//! Patching entries in-memory lets us merge JSON i18n catalogs into `ion-dist.asar`
//! and `app.asar` without extracting thousands of files to disk, while preserving
//! `unpacked`, `executable`, and `link` flags on untouched entries.

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub(super) const ASAR_BLOCK_SIZE: usize = 4 * 1024 * 1024;
/// Electron 37+ macOS dictionary digest slot sentinel in `Electron Framework`.
pub(super) const INTEGRITY_DIGEST_SENTINEL: &[u8] = b"AGbevlPCksUGKNL8TSn7wGmJEuJsXb2A";

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex_lower(&digest)
}

pub(super) fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn align4(value: usize) -> usize {
    (value + 3) & !3
}

pub(super) struct AsarArchive {
    data: Vec<u8>,
    payload_start: usize,
    #[cfg(test)]
    header_string: String,
    header: Value,
}

impl AsarArchive {
    pub(super) fn parse(data: Vec<u8>) -> Result<Self, &'static str> {
        if data.len() < 16 {
            return Err("invalid_asar");
        }
        let size_pickle = u32::from_le_bytes(data[0..4].try_into().map_err(|_| "invalid_asar")?);
        let header_size =
            u32::from_le_bytes(data[4..8].try_into().map_err(|_| "invalid_asar")?) as usize;
        if size_pickle != 4 || header_size < 8 || data.len() < 8usize.saturating_add(header_size) {
            return Err("invalid_asar");
        }
        let header_pickle = &data[8..8 + header_size];
        let payload_size =
            u32::from_le_bytes(header_pickle[0..4].try_into().map_err(|_| "invalid_asar")?)
                as usize;
        let string_size =
            i32::from_le_bytes(header_pickle[4..8].try_into().map_err(|_| "invalid_asar")?);
        if string_size < 2 {
            return Err("invalid_asar");
        }
        let string_size = string_size as usize;
        let expected_payload = align4(4usize.saturating_add(string_size));
        if payload_size != expected_payload
            || header_size != 4usize.saturating_add(payload_size)
            || 8usize.saturating_add(string_size) > header_pickle.len()
        {
            return Err("invalid_asar");
        }
        let header_string = std::str::from_utf8(&header_pickle[8..8 + string_size])
            .map_err(|_| "invalid_asar")?
            .to_owned();
        let header: Value = serde_json::from_str(&header_string).map_err(|_| "invalid_asar")?;
        if !header.is_object() {
            return Err("invalid_asar");
        }
        Ok(Self {
            data,
            payload_start: 8 + header_size,
            #[cfg(test)]
            header_string,
            header,
        })
    }

    #[cfg(test)]
    pub(super) fn header_hash(&self) -> String {
        sha256_hex(self.header_string.as_bytes())
    }

    pub(super) fn entry(&self, relative: &str) -> Option<&Map<String, Value>> {
        let mut node = self.header.as_object()?;
        let parts: Vec<&str> = relative.split('/').collect();
        for (idx, part) in parts.iter().enumerate() {
            let child = node.get("files")?.as_object()?.get(*part)?.as_object()?;
            if idx + 1 == parts.len() {
                if child.contains_key("files") {
                    return None;
                }
                return Some(child);
            }
            node = child;
        }
        None
    }

    pub(super) fn read_entry(&self, relative: &str) -> Result<Option<&[u8]>, &'static str> {
        let Some(entry) = self.entry(relative) else {
            return Ok(None);
        };
        if entry.get("unpacked").and_then(Value::as_bool) == Some(true)
            || entry.get("link").is_some()
        {
            return Ok(None);
        }
        let offset = parse_offset(entry)?;
        let size = parse_size(entry)?;
        let start = self
            .payload_start
            .checked_add(offset)
            .ok_or("invalid_asar")?;
        let end = start.checked_add(size).ok_or("invalid_asar")?;
        if end > self.data.len() {
            return Err("invalid_asar");
        }
        Ok(Some(&self.data[start..end]))
    }

    pub(super) fn list_files(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(root) = self.header.as_object() {
            collect_paths(root, "", &mut out);
        }
        out
    }

    /// Rebuilds the archive with the given relative paths replaced or inserted.
    /// Untouched entries keep their original bytes and metadata (`unpacked`, `executable`, `link`).
    pub(super) fn patch_entries(
        &self,
        updates: &BTreeMap<String, Vec<u8>>,
    ) -> Result<(Vec<u8>, String), &'static str> {
        let mut header = self.header.clone();
        for path in updates.keys() {
            ensure_valid_asar_path(path)?;
            ensure_file_slot(&mut header, path)?;
        }

        // Rebuild body sequentially from the header tree so offsets are strictly monotonic
        // and no stale bytes remain in the archive.
        let mut body = Vec::with_capacity(self.data.len());
        let root = header.as_object_mut().ok_or("invalid_asar")?;
        rewrite_tree(root, "", &self.data, self.payload_start, updates, &mut body)?;

        let header_string = serde_json::to_string(&header).map_err(|_| "invalid_asar")?;
        let hash = sha256_hex(header_string.as_bytes());
        let encoded_header = encode_header(&header_string)?;
        let mut out = Vec::with_capacity(encoded_header.len() + body.len());
        out.extend_from_slice(&encoded_header);
        out.extend_from_slice(&body);
        Ok((out, hash))
    }
}

fn ensure_valid_asar_path(path: &str) -> Result<(), &'static str> {
    if path.is_empty()
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || path
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
    {
        return Err("invalid_asar_path");
    }
    Ok(())
}

fn ensure_file_slot(header: &mut Value, relative: &str) -> Result<(), &'static str> {
    let parts: Vec<&str> = relative.split('/').collect();
    let mut node = header.as_object_mut().ok_or("invalid_asar")?;
    for (idx, part) in parts.iter().enumerate() {
        let files = node
            .entry("files")
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .ok_or("invalid_asar")?;
        if idx + 1 == parts.len() {
            let slot = files
                .entry((*part).to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
            let obj = slot.as_object_mut().ok_or("invalid_asar")?;
            if obj.contains_key("files") {
                return Err("invalid_asar_path");
            }
            obj.remove("unpacked");
            obj.remove("link");
            return Ok(());
        }
        let child = files
            .entry((*part).to_owned())
            .or_insert_with(|| json!({ "files": {} }));
        node = child.as_object_mut().ok_or("invalid_asar")?;
    }
    Ok(())
}

fn collect_paths(node: &Map<String, Value>, prefix: &str, out: &mut Vec<String>) {
    let Some(files) = node.get("files").and_then(Value::as_object) else {
        return;
    };
    for (name, value) in files {
        let Some(child) = value.as_object() else {
            continue;
        };
        let next = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if child.contains_key("files") {
            collect_paths(child, &next, out);
        } else {
            out.push(next);
        }
    }
}

fn rewrite_tree(
    node: &mut Map<String, Value>,
    prefix: &str,
    original_data: &[u8],
    original_payload_start: usize,
    updates: &BTreeMap<String, Vec<u8>>,
    body: &mut Vec<u8>,
) -> Result<(), &'static str> {
    let Some(files) = node.get_mut("files").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    for (name, value) in files.iter_mut() {
        let Some(child) = value.as_object_mut() else {
            return Err("invalid_asar");
        };
        let next = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if child.contains_key("files") {
            rewrite_tree(
                child,
                &next,
                original_data,
                original_payload_start,
                updates,
                body,
            )?;
            continue;
        }
        if child.get("link").is_some()
            || child.get("unpacked").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        let bytes: &[u8] = if let Some(updated) = updates.get(&next) {
            updated.as_slice()
        } else {
            let old_offset = parse_offset(child)?;
            let old_size = parse_size(child)?;
            let start = original_payload_start
                .checked_add(old_offset)
                .ok_or("invalid_asar")?;
            let end = start.checked_add(old_size).ok_or("invalid_asar")?;
            if end > original_data.len() {
                return Err("invalid_asar");
            }
            &original_data[start..end]
        };
        let new_offset = body.len();
        body.extend_from_slice(bytes);
        child.insert("size".into(), Value::from(bytes.len() as u64));
        child.insert("offset".into(), Value::String(new_offset.to_string()));
        if updates.contains_key(&next) || child.contains_key("integrity") {
            child.insert("integrity".into(), content_integrity(bytes));
        }
    }
    Ok(())
}

fn parse_offset(entry: &Map<String, Value>) -> Result<usize, &'static str> {
    match entry.get("offset") {
        Some(Value::String(text)) => text.parse::<usize>().map_err(|_| "invalid_asar"),
        Some(Value::Number(num)) => num
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or("invalid_asar"),
        _ => Err("invalid_asar"),
    }
}

fn parse_size(entry: &Map<String, Value>) -> Result<usize, &'static str> {
    entry
        .get("size")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or("invalid_asar")
}

pub(super) fn content_integrity(data: &[u8]) -> Value {
    let blocks: Vec<String> = if data.is_empty() {
        vec![sha256_hex(b"")]
    } else {
        data.chunks(ASAR_BLOCK_SIZE).map(sha256_hex).collect()
    };
    json!({
        "algorithm": "SHA256",
        "hash": sha256_hex(data),
        "blockSize": ASAR_BLOCK_SIZE,
        "blocks": blocks,
    })
}

pub(super) fn encode_header(header_string: &str) -> Result<Vec<u8>, &'static str> {
    let bytes = header_string.as_bytes();
    let payload_size = align4(4usize.checked_add(bytes.len()).ok_or("invalid_asar")?);
    let header_pickle_size = 4usize.checked_add(payload_size).ok_or("invalid_asar")?;
    let mut out = Vec::with_capacity(8 + header_pickle_size);
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(
        &u32::try_from(header_pickle_size)
            .map_err(|_| "invalid_asar")?
            .to_le_bytes(),
    );
    out.extend_from_slice(
        &u32::try_from(payload_size)
            .map_err(|_| "invalid_asar")?
            .to_le_bytes(),
    );
    out.extend_from_slice(
        &i32::try_from(bytes.len())
            .map_err(|_| "invalid_asar")?
            .to_le_bytes(),
    );
    out.extend_from_slice(bytes);
    let pad = payload_size - 4 - bytes.len();
    out.resize(out.len() + pad, 0);
    Ok(out)
}

/// Computes Electron's package-time `ElectronAsarIntegrity` dictionary digest:
/// SHA-256 over sorted `(key + algorithm + hash)`.
pub(super) fn compute_integrity_dictionary_digest(
    integrity: &BTreeMap<String, (String, String)>,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for (key, (algorithm, hash)) in integrity {
        hasher.update(key.as_bytes());
        hasher.update(algorithm.as_bytes());
        hasher.update(hash.as_bytes());
    }
    hasher.finalize().into()
}

/// Updates all enabled (`used == 1`) Electron 37+ dictionary digest slots inside
/// macOS `Electron Framework` (one per Mach-O slice).
pub(super) fn patch_electron_framework_sentinel(data: &mut [u8], digest: [u8; 32]) -> usize {
    let mut updated = 0;
    let sentinel_len = INTEGRITY_DIGEST_SENTINEL.len();
    let mut start = 0;
    while start + sentinel_len + 34 <= data.len() {
        let Some(rel) = find_bytes(&data[start..], INTEGRITY_DIGEST_SENTINEL) else {
            break;
        };
        let slot = start + rel + sentinel_len;
        if slot + 34 <= data.len() && data[slot] == 1 {
            data[slot] = 1;
            data[slot + 1] = 1;
            data[slot + 2..slot + 34].copy_from_slice(&digest);
            updated += 1;
        }
        start = start + rel + 1;
    }
    updated
}

/// Updates an embedded Windows PE Electron ASAR integrity JSON entry in-place:
/// `{"file":"resources\\<asar_name>","alg":"SHA256","value":"<64 hex>"}`.
pub(super) fn patch_exe_asar_integrity(
    exe_bytes: &mut [u8],
    asar_name: &str,
    new_hash: &str,
) -> Result<bool, &'static str> {
    if new_hash.len() != 64
        || !new_hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("invalid_asar_hash");
    }
    let markers = [
        format!(r#"{{"file":"resources\\{asar_name}","alg":"SHA256","value":""#),
        format!(r#"{{"file":"resources\/{asar_name}","alg":"SHA256","value":""#),
        format!(r#"{{"file":"resources/{asar_name}","alg":"SHA256","value":""#),
    ];
    let mut patched = false;
    for marker in &markers {
        let needle = marker.as_bytes();
        let mut start = 0;
        while start + needle.len() + 64 <= exe_bytes.len() {
            let Some(rel) = find_bytes(&exe_bytes[start..], needle) else {
                break;
            };
            let hash_offset = start + rel + needle.len();
            let current = &exe_bytes[hash_offset..hash_offset + 64];
            if current
                .iter()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
            {
                if current != new_hash.as_bytes() {
                    exe_bytes[hash_offset..hash_offset + 64].copy_from_slice(new_hash.as_bytes());
                }
                patched = true;
            }
            start = hash_offset + 64;
        }
    }
    Ok(patched)
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
pub(super) fn build_test_asar(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut header = json!({ "files": {} });
    let mut body = Vec::new();
    for (path, content) in files {
        ensure_file_slot(&mut header, path).unwrap();
        let parts: Vec<&str> = path.split('/').collect();
        let mut cursor = &mut header;
        for (idx, part) in parts.iter().enumerate() {
            cursor = cursor
                .get_mut("files")
                .and_then(Value::as_object_mut)
                .and_then(|m| m.get_mut(*part))
                .unwrap();
            if idx + 1 == parts.len() {
                let entry = cursor.as_object_mut().unwrap();
                entry.insert("offset".into(), Value::String(body.len().to_string()));
                entry.insert("size".into(), Value::from(content.len() as u64));
                entry.insert("integrity".into(), content_integrity(content));
                body.extend_from_slice(content);
            }
        }
    }
    let header_string = serde_json::to_string(&header).unwrap();
    let mut out = encode_header(&header_string).unwrap();
    out.extend_from_slice(&body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asar_roundtrip_updates_existing_and_inserts_new_entries_with_valid_integrity() {
        let bytes = build_test_asar(&[
            ("i18n/en-US.json", br#"{"hello":"Hello"}"#),
            ("assets/v1/index-abc.js", b"const langs=[\"en-US\"];"),
        ]);
        let archive = AsarArchive::parse(bytes).unwrap();
        assert_eq!(
            archive.read_entry("i18n/en-US.json").unwrap(),
            Some(&br#"{"hello":"Hello"}"#[..])
        );

        let mut updates = BTreeMap::new();
        updates.insert(
            "i18n/zh-CN.json".into(),
            br#"{"hello":"\u4f60\u597d"}"#.to_vec(),
        );
        updates.insert(
            "assets/v1/index-abc.js".into(),
            b"const langs=[\"en-US\",\"zh-CN\"];".to_vec(),
        );

        let (patched_bytes, hash) = archive.patch_entries(&updates).unwrap();
        let reparsed = AsarArchive::parse(patched_bytes).unwrap();
        assert_eq!(reparsed.header_hash(), hash);
        assert_eq!(
            reparsed.read_entry("i18n/en-US.json").unwrap(),
            Some(&br#"{"hello":"Hello"}"#[..])
        );
        assert_eq!(
            reparsed.read_entry("i18n/zh-CN.json").unwrap(),
            Some(&br#"{"hello":"\u4f60\u597d"}"#[..])
        );
        assert_eq!(
            reparsed.read_entry("assets/v1/index-abc.js").unwrap(),
            Some(&b"const langs=[\"en-US\",\"zh-CN\"];"[..])
        );
        let integrity = reparsed
            .entry("i18n/zh-CN.json")
            .unwrap()
            .get("integrity")
            .unwrap();
        assert_eq!(integrity["algorithm"], "SHA256");
        assert_eq!(
            integrity["hash"],
            sha256_hex(br#"{"hello":"\u4f60\u597d"}"#)
        );
    }

    #[test]
    fn asar_rejects_traversal_and_truncated_headers() {
        assert!(AsarArchive::parse(vec![0; 10]).is_err());
        let bytes = build_test_asar(&[("a.txt", b"ok")]);
        let archive = AsarArchive::parse(bytes).unwrap();
        for bad in ["", "../x", "/etc/passwd", "a\\b", "a/"] {
            let mut updates = BTreeMap::new();
            updates.insert(bad.into(), b"x".to_vec());
            assert!(archive.patch_entries(&updates).is_err(), "{bad}");
        }
    }

    #[test]
    fn framework_sentinel_and_windows_exe_hashes_update_in_place() {
        let mut integrity = BTreeMap::new();
        integrity.insert(
            "Resources/app.asar".into(),
            ("SHA256".into(), "a".repeat(64)),
        );
        integrity.insert(
            "Resources/ion-dist.asar".into(),
            ("SHA256".into(), "b".repeat(64)),
        );
        let digest = compute_integrity_dictionary_digest(&integrity);

        let mut framework = Vec::new();
        framework.extend_from_slice(b"prefix");
        framework.extend_from_slice(INTEGRITY_DIGEST_SENTINEL);
        framework.push(1); // used = 1
        framework.push(1); // version = 1
        framework.extend_from_slice(&[0u8; 32]);
        framework.extend_from_slice(INTEGRITY_DIGEST_SENTINEL);
        framework.push(0); // used = 0 -> untouched
        framework.push(1);
        framework.extend_from_slice(&[9u8; 32]);

        assert_eq!(patch_electron_framework_sentinel(&mut framework, digest), 1);
        let first_slot = b"prefix".len() + INTEGRITY_DIGEST_SENTINEL.len();
        assert_eq!(&framework[first_slot + 2..first_slot + 34], &digest);
        let second_slot = first_slot + 34 + INTEGRITY_DIGEST_SENTINEL.len();
        assert_eq!(&framework[second_slot + 2..second_slot + 34], &[9u8; 32]);

        let old_hash = "0".repeat(64);
        let new_hash = "f".repeat(64);
        let mut exe = format!(
            r#"MZ...{{"file":"resources\\ion-dist.asar","alg":"SHA256","value":"{old_hash}"}}...END"#
        )
        .into_bytes();
        assert!(patch_exe_asar_integrity(&mut exe, "ion-dist.asar", &new_hash).unwrap());
        assert!(std::str::from_utf8(&exe).unwrap().contains(&new_hash));
        assert!(!std::str::from_utf8(&exe).unwrap().contains(&old_hash));
    }
}
