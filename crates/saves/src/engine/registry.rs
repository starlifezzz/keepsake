//! Registry subtrees holding game saves: snapshots of a key and its subkeys,
//! and the backends that read and write them (the Wine prefix files here, the
//! Windows registry through the host on Windows).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// The registry hive a key belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RegistryHive {
    /// `HKEY_CURRENT_USER` (`HKCU`).
    CurrentUser,
    /// `HKEY_LOCAL_MACHINE` (`HKLM`).
    LocalMachine,
}

impl RegistryHive {
    /// Reads `HKCU` / `HKLM` (and the long names), case-insensitively.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "hkcu" | "hkey_current_user" | "currentuser" | "current_user" => Some(Self::CurrentUser),
            "hklm" | "hkey_local_machine" | "localmachine" | "local_machine" => Some(Self::LocalMachine),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CurrentUser => "HKCU",
            Self::LocalMachine => "HKLM",
        }
    }

    /// The full hive name shown to users.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::CurrentUser => "HKEY_CURRENT_USER",
            Self::LocalMachine => "HKEY_LOCAL_MACHINE",
        }
    }

    /// A key path displayed with its hive (`HKEY_CURRENT_USER\Software\...`).
    pub fn display_path(self, path: &str) -> String {
        format!("{}\\{}", self.display_name(), path)
    }

    /// The file holding this hive in a Wine prefix.
    fn wine_file(self) -> &'static str {
        match self {
            Self::CurrentUser => "user.reg",
            Self::LocalMachine => "system.reg",
        }
    }
}

/// A registry value's data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegistryData {
    Sz(String),
    ExpandSz(String),
    MultiSz(Vec<String>),
    Dword(u32),
    Qword(u64),
    Binary(Vec<u8>),
    Other { kind: u32, data: Vec<u8> },
}

/// One value of a key; the default value's name is empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryValue {
    #[serde(default)]
    pub name: String,
    pub data: RegistryData,
}

/// One key with its values; `path` is relative to its hive root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryKey {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub values: Vec<RegistryValue>,
}

/// A key and its subkeys as backed up or restored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistrySnapshot {
    /// `HKCU` or `HKLM`.
    #[serde(default)]
    pub hive: String,
    /// The root key path below the hive root (forward or back slashes).
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub keys: Vec<RegistryKey>,
}

impl RegistrySnapshot {
    pub fn hive(&self) -> Option<RegistryHive> {
        RegistryHive::parse(&self.hive)
    }

    pub fn normalized_path(&self) -> Option<String> {
        normalize_key_path(&self.path)
    }

    /// Sorts keys and values by their case-folded path/name and canonicalizes
    /// the hive and root path, so equal contents serialize identically.
    pub fn normalize(&mut self) {
        if let Some(hive) = self.hive() {
            self.hive = hive.as_str().to_owned();
        }
        if let Some(path) = normalize_key_path(&self.path) {
            self.path = path;
        }
        for key in &mut self.keys {
            if let Some(path) = normalize_key_path(&key.path) {
                key.path = path;
            }
            key.values.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()).then_with(|| a.name.cmp(&b.name)));
        }
        self.keys.sort_by(|a, b| a.path.to_ascii_lowercase().cmp(&b.path.to_ascii_lowercase()).then_with(|| a.path.cmp(&b.path)));
    }
}

/// Serializes a snapshot in its canonical form (stable bytes for hashing and
/// comparing).
pub fn snapshot_bytes(snapshot: &RegistrySnapshot) -> Result<Vec<u8>, String> {
    let mut canonical = snapshot.clone();
    canonical.normalize();
    serde_json::to_vec_pretty(&canonical).map_err(|e| format!("serializing the registry snapshot: {e}"))
}

/// SHA-256 of [`snapshot_bytes`].
pub fn snapshot_sha256(snapshot: &RegistrySnapshot) -> Result<String, String> {
    snapshot_bytes(snapshot).map(|bytes| super::manifest::sha256_bytes(&bytes))
}

/// Checks a snapshot before storing or restoring it: a known hive, a valid
/// root key path, and every key inside that subtree.
pub fn validated_snapshot(snapshot: &RegistrySnapshot) -> Result<RegistrySnapshot, String> {
    let hive = snapshot.hive().ok_or_else(|| format!("unknown registry hive '{}'", snapshot.hive))?;
    let path = normalize_key_path(&snapshot.path).ok_or_else(|| format!("invalid registry key path '{}'", snapshot.path))?;
    if snapshot.keys.is_empty() {
        return Err(format!("the snapshot of {} has no keys", hive.display_path(&path)));
    }
    let mut out = snapshot.clone();
    out.hive = hive.as_str().to_owned();
    out.path = path.clone();
    for key in &mut out.keys {
        let key_path = normalize_key_path(&key.path).ok_or_else(|| format!("invalid registry key path '{}'", key.path))?;
        if !in_subtree(&key_path, &path) {
            return Err(format!("registry key {key_path} is outside {path}"));
        }
        key.path = key_path;
    }
    out.normalize();
    Ok(out)
}

/// Reads and writes registry keys of a game's saves.
pub trait RegistryBackend: Send + Sync {
    /// The key `path` and all of its subkeys, or `None` when the key does not
    /// exist. Key paths are relative to the hive root and use back slashes.
    fn read_key(&self, hive: RegistryHive, path: &str) -> Result<Option<Vec<RegistryKey>>, String>;

    /// Replaces the subtree at `path` with `keys` (validated to be inside the
    /// subtree), leaving keys outside it alone; `None` deletes the subtree.
    fn write_key(&self, hive: RegistryHive, path: &str, keys: Option<&[RegistryKey]>) -> Result<(), String>;

    /// The Wine prefix this backend reads, when it is a prefix's files.
    fn wine_prefix(&self) -> Option<&Path> {
        None
    }
}

/// Reads `path` and its subkeys into a snapshot; `None` when the key does not
/// exist.
pub fn collect_snapshot(backend: &dyn RegistryBackend, hive: RegistryHive, path: &str) -> Result<Option<RegistrySnapshot>, String> {
    let norm = normalize_key_path(path).ok_or_else(|| format!("invalid registry key path '{path}'"))?;
    let keys = backend.read_key(hive, &norm)?;
    Ok(keys.map(|keys| {
        let mut snapshot = RegistrySnapshot { hive: hive.as_str().to_owned(), path: norm, keys };
        snapshot.normalize();
        snapshot
    }))
}

/// Normalizes a registry key path relative to its hive: segments separated by
/// single back slashes, no leading or trailing separators, and no `.` or `..`
/// segments.
pub fn normalize_key_path(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.trim().split(['\\', '/']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.chars().any(char::is_control) {
            return None;
        }
        parts.push(part);
    }
    (!parts.is_empty()).then(|| parts.join("\\"))
}

/// Whether `path` equals `root` or is a descendant of it (case-insensitive).
pub(crate) fn in_subtree(path: &str, root: &str) -> bool {
    if path.eq_ignore_ascii_case(root) {
        return true;
    }
    path.len() > root.len() && path.as_bytes()[root.len()] == b'\\' && path[..root.len()].eq_ignore_ascii_case(root)
}

/// Collects the keys of `norm` and its descendants from a map keyed by
/// case-folded path; implied parent keys are added with no values.
fn subtree_keys(map: &BTreeMap<String, RegistryKey>, norm: &str) -> Option<Vec<RegistryKey>> {
    let depth = norm.split('\\').count();
    let mut selected: BTreeMap<String, RegistryKey> = BTreeMap::new();
    for key in map.values() {
        let Some(key_path) = normalize_key_path(&key.path) else { continue };
        if !in_subtree(&key_path, norm) {
            continue;
        }
        let parts: Vec<&str> = key_path.split('\\').collect();
        for d in depth..parts.len() {
            let ancestor = parts[..d].join("\\");
            let lower = ancestor.to_ascii_lowercase();
            selected.entry(lower).or_insert_with(|| RegistryKey {
                path: if ancestor.eq_ignore_ascii_case(norm) { norm.to_owned() } else { ancestor },
                values: Vec::new(),
            });
        }
        let display = if key_path.eq_ignore_ascii_case(norm) { norm.to_owned() } else { key_path };
        let lower = display.to_ascii_lowercase();
        selected.insert(lower, RegistryKey { path: display, values: key.values.clone() });
    }
    if selected.is_empty() {
        None
    } else {
        Some(selected.into_values().collect())
    }
}

/// A registry backend kept in memory, for tests and callers without real
/// registry files.
#[derive(Debug, Default)]
pub struct MemoryRegistry {
    keys: Mutex<BTreeMap<RegistryHive, BTreeMap<String, RegistryKey>>>,
}

impl MemoryRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, BTreeMap<RegistryHive, BTreeMap<String, RegistryKey>>> {
        self.keys.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Stores `key` (replacing an existing key of the same path).
    pub fn upsert(&self, hive: RegistryHive, key: RegistryKey) -> Result<(), String> {
        let path = normalize_key_path(&key.path).ok_or_else(|| format!("invalid registry key path '{}'", key.path))?;
        let mut guard = self.guard();
        guard.entry(hive).or_default().insert(path.to_ascii_lowercase(), RegistryKey { path, values: key.values });
        Ok(())
    }

    /// Removes `path` and its subkeys.
    pub fn remove(&self, hive: RegistryHive, path: &str) {
        let Some(norm) = normalize_key_path(path) else { return };
        let mut guard = self.guard();
        if let Some(map) = guard.get_mut(&hive) {
            map.retain(|_, key| normalize_key_path(&key.path).is_none_or(|p| !in_subtree(&p, &norm)));
        }
    }

    /// Reads `path` and its subkeys as a snapshot, when the key exists.
    pub fn snapshot(&self, hive: RegistryHive, path: &str) -> Option<RegistrySnapshot> {
        let keys = self.read_key(hive, path).ok().flatten()?;
        let norm = normalize_key_path(path)?;
        let mut snapshot = RegistrySnapshot { hive: hive.as_str().to_owned(), path: norm, keys };
        snapshot.normalize();
        Some(snapshot)
    }
}

impl RegistryBackend for MemoryRegistry {
    fn read_key(&self, hive: RegistryHive, path: &str) -> Result<Option<Vec<RegistryKey>>, String> {
        let norm = normalize_key_path(path).ok_or_else(|| format!("invalid registry key path '{path}'"))?;
        let guard = self.guard();
        Ok(guard.get(&hive).and_then(|map| subtree_keys(map, &norm)))
    }

    fn write_key(&self, hive: RegistryHive, path: &str, keys: Option<&[RegistryKey]>) -> Result<(), String> {
        let norm = normalize_key_path(path).ok_or_else(|| format!("invalid registry key path '{path}'"))?;
        let mut replaced: Vec<RegistryKey> = Vec::new();
        if let Some(keys) = keys {
            for key in keys {
                let key_path = normalize_key_path(&key.path).ok_or_else(|| format!("invalid registry key path '{}'", key.path))?;
                if !in_subtree(&key_path, &norm) {
                    return Err(format!("registry key {key_path} is outside {norm}"));
                }
                replaced.push(RegistryKey { path: key_path, values: key.values.clone() });
            }
        }
        let mut guard = self.guard();
        let map = guard.entry(hive).or_default();
        map.retain(|_, key| normalize_key_path(&key.path).is_none_or(|p| !in_subtree(&p, &norm)));
        for key in replaced {
            map.insert(key.path.to_ascii_lowercase(), key);
        }
        Ok(())
    }
}

/// Reads and writes a game's registry keys in a Wine prefix (`user.reg` for
/// `HKCU`, `system.reg` for `HKLM`), preserving the rest of each file.
#[derive(Debug, Clone)]
pub struct WineRegistry {
    prefix: PathBuf,
}

impl WineRegistry {
    pub fn new(prefix: impl Into<PathBuf>) -> Self {
        Self { prefix: prefix.into() }
    }

    pub fn prefix(&self) -> &Path {
        &self.prefix
    }

    pub fn file_for(&self, hive: RegistryHive) -> PathBuf {
        self.prefix.join(hive.wine_file())
    }

    fn read_text(&self, hive: RegistryHive) -> Result<Option<String>, String> {
        let path = self.file_for(hive);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("reading {}: {e}", path.display())),
        };
        String::from_utf8(bytes).map(Some).map_err(|_| format!("{} is not UTF-8 text", path.display()))
    }
}

impl RegistryBackend for WineRegistry {
    fn wine_prefix(&self) -> Option<&Path> {
        Some(&self.prefix)
    }

    fn read_key(&self, hive: RegistryHive, path: &str) -> Result<Option<Vec<RegistryKey>>, String> {
        let norm = normalize_key_path(path).ok_or_else(|| format!("invalid registry key path '{path}'"))?;
        let Some(text) = self.read_text(hive)? else { return Ok(None) };
        if text.trim().is_empty() {
            return Ok(None);
        }
        check_wine_header(&text, &self.file_for(hive))?;
        let parsed = parse_file(&text);
        let mut map: BTreeMap<String, RegistryKey> = BTreeMap::new();
        for section in parsed.sections {
            let Some(header) = section.header_path.as_deref() else { continue };
            let Some(key_path) = normalize_key_path(header) else { continue };
            if !in_subtree(&key_path, &norm) {
                continue;
            }
            let values = parse_section_values(&section.raw);
            let entry = map.entry(key_path.to_ascii_lowercase()).or_insert_with(|| RegistryKey {
                path: if key_path.eq_ignore_ascii_case(&norm) { norm.clone() } else { key_path },
                values: Vec::new(),
            });
            for value in values {
                if let Some(pos) = entry.values.iter().position(|v| v.name.eq_ignore_ascii_case(&value.name)) {
                    entry.values[pos] = value;
                } else {
                    entry.values.push(value);
                }
            }
        }
        Ok(subtree_keys(&map, &norm))
    }

    fn write_key(&self, hive: RegistryHive, path: &str, keys: Option<&[RegistryKey]>) -> Result<(), String> {
        let norm = normalize_key_path(path).ok_or_else(|| format!("invalid registry key path '{path}'"))?;
        let file = self.file_for(hive);
        let existing = self.read_text(hive)?;
        let had_header = existing.as_deref().is_some_and(|text| !text.trim().is_empty());
        let parsed = match existing.as_deref().filter(|_| had_header) {
            Some(text) => {
                check_wine_header(text, &file)?;
                Some(parse_file(text))
            }
            None => None,
        };

        let mut replaced: Vec<RegistryKey> = Vec::new();
        if let Some(keys) = keys {
            let mut collected: BTreeMap<String, RegistryKey> = BTreeMap::new();
            collected.insert(norm.to_ascii_lowercase(), RegistryKey { path: norm.clone(), values: Vec::new() });
            for key in keys {
                let key_path = normalize_key_path(&key.path).ok_or_else(|| format!("invalid registry key path '{}'", key.path))?;
                if !in_subtree(&key_path, &norm) {
                    return Err(format!("registry key {key_path} is outside {norm}"));
                }
                collected.insert(key_path.to_ascii_lowercase(), RegistryKey { path: key_path, values: key.values.clone() });
            }
            replaced = collected.into_values().collect();
        }
        if !had_header && replaced.is_empty() {
            return Ok(());
        }

        let (prelude, sections) = match parsed {
            Some(parsed) => (parsed.prelude, parsed.sections),
            None => (String::new(), Vec::new()),
        };
        let mut out = String::new();
        if had_header {
            out.push_str(&prelude);
        } else {
            out.push_str("WINE REGISTRY Version 2\n");
            out.push_str(match hive {
                RegistryHive::CurrentUser => ";; All keys relative to \\\\User\\\\<current user>\n",
                RegistryHive::LocalMachine => ";; All keys relative to \\\\Registry\\\\Machine\n",
            });
            out.push('\n');
        }
        for section in sections {
            let keep = match section.header_path.as_deref().and_then(normalize_key_path) {
                Some(key_path) => !in_subtree(&key_path, &norm),
                None => true,
            };
            if !keep {
                continue;
            }
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&section.raw);
        }
        for key in &replaced {
            append_wine_section(&mut out, key);
        }
        if existing.as_deref() == Some(out.as_str()) {
            return Ok(());
        }
        super::manifest::write_bytes_atomic(&file, out.as_bytes()).map_err(|e| format!("writing {}: {e}", file.display()))
    }
}

fn check_wine_header(text: &str, file: &Path) -> Result<(), String> {
    let first = text.lines().next().unwrap_or("").trim_end_matches('\r');
    if first == "WINE REGISTRY Version 2" {
        Ok(())
    } else {
        Err(format!("{} is not a Wine registry file", file.display()))
    }
}

struct ParsedFile {
    prelude: String,
    sections: Vec<ParsedSection>,
}

struct ParsedSection {
    header_path: Option<String>,
    raw: String,
}

fn parse_file(text: &str) -> ParsedFile {
    let mut prelude = String::new();
    let mut sections: Vec<ParsedSection> = Vec::new();
    for line in text.split_inclusive('\n') {
        if line.starts_with('[') {
            let header_path = parse_section_header(line);
            sections.push(ParsedSection { header_path, raw: line.to_owned() });
        } else if let Some(last) = sections.last_mut() {
            last.raw.push_str(line);
        } else {
            prelude.push_str(line);
        }
    }
    ParsedFile { prelude, sections }
}

fn parse_section_header(line: &str) -> Option<String> {
    let rest = line.strip_prefix('[')?;
    let (path, consumed) = decode_escaped(rest, ']');
    rest[consumed..].starts_with(']').then_some(path)
}

fn parse_section_values(raw: &str) -> Vec<RegistryValue> {
    let mut values: Vec<RegistryValue> = Vec::new();
    let mut lines = raw.lines();
    let first = lines.next().unwrap_or("");
    if !first.starts_with('[') {
        return values;
    }
    while let Some(line) = lines.next() {
        let line = line.trim_end_matches('\r');
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') {
            continue;
        }
        if !trimmed.starts_with('"') && !trimmed.starts_with('@') {
            continue;
        }
        let mut logical = trimmed.to_owned();
        while logical.trim_end().ends_with('\\') {
            let Some(next) = lines.next() else { break };
            let cut = logical.trim_end().len() - 1;
            logical.truncate(cut);
            logical.push('\n');
            logical.push_str(next.trim_end_matches('\r'));
        }
        if let Some(value) = parse_value_line(&logical) {
            if let Some(pos) = values.iter().position(|v| v.name.eq_ignore_ascii_case(&value.name)) {
                values[pos] = value;
            } else {
                values.push(value);
            }
        }
    }
    values
}

fn parse_value_line(line: &str) -> Option<RegistryValue> {
    let line = line.trim_start();
    let (name, rest) = if let Some(rest) = line.strip_prefix('@') {
        (String::new(), rest)
    } else {
        let rest = line.strip_prefix('"')?;
        let (name, consumed) = decode_escaped(rest, '"');
        if !rest[consumed..].starts_with('"') {
            return None;
        }
        (name, &rest[consumed + 1..])
    };
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let data = if let Some(after) = rest.strip_prefix('"') {
        let (value, consumed) = decode_escaped(after, '"');
        if !after[consumed..].starts_with('"') {
            return None;
        }
        RegistryData::Sz(value)
    } else if let Some(after) = rest.strip_prefix("str:\"") {
        let (value, consumed) = decode_escaped(after, '"');
        if !after[consumed..].starts_with('"') {
            return None;
        }
        RegistryData::Sz(value)
    } else if let Some(after) = rest.strip_prefix("str(2):\"") {
        let (value, consumed) = decode_escaped(after, '"');
        if !after[consumed..].starts_with('"') {
            return None;
        }
        RegistryData::ExpandSz(value)
    } else if let Some(after) = rest.strip_prefix("str(7):\"") {
        let (value, consumed) = decode_escaped(after, '"');
        if !after[consumed..].starts_with('"') {
            return None;
        }
        let mut values: Vec<String> = value.split('\0').map(str::to_owned).collect();
        while values.last().is_some_and(String::is_empty) {
            values.pop();
        }
        RegistryData::MultiSz(values)
    } else if let Some(after) = rest.strip_prefix("dword:") {
        let digits: String = after.trim().chars().take_while(char::is_ascii_hexdigit).collect();
        RegistryData::Dword(u32::from_str_radix(&digits, 16).ok()?)
    } else if let Some(after) = rest.strip_prefix("hex:") {
        RegistryData::Binary(parse_hex_list(after)?)
    } else {
        let after = rest.strip_prefix("hex(")?;
        let close = after.find("):")?;
        let kind = u32::from_str_radix(&after[..close], 16).ok()?;
        let bytes = parse_hex_list(&after[close + 2..])?;
        match kind {
            3 => RegistryData::Binary(bytes),
            4 if bytes.len() == 4 => RegistryData::Dword(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
            11 if bytes.len() == 8 => {
                let mut raw = [0u8; 8];
                raw.copy_from_slice(&bytes);
                RegistryData::Qword(u64::from_le_bytes(raw))
            }
            _ => RegistryData::Other { kind, data: bytes },
        }
    };
    Some(RegistryValue { name, data })
}

fn parse_hex_list(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
            i += 1;
        }
        if start == i {
            return None;
        }
        let token = &input[start..i];
        if token.len() > 2 {
            return None;
        }
        out.push(u8::from_str_radix(token, 16).ok()?);
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] != b',' {
            return None;
        }
        i += 1;
    }
    Some(out)
}

fn hex_digit(byte: u8) -> Option<u32> {
    match byte {
        b'0'..=b'9' => Some(u32::from(byte - b'0')),
        b'a'..=b'f' => Some(u32::from(byte - b'a' + 10)),
        b'A'..=b'F' => Some(u32::from(byte - b'A' + 10)),
        _ => None,
    }
}

/// Reads up to four hex digits of a `\x` escape starting at `*i`.
fn read_hex_escape(input: &str, i: &mut usize) -> (u32, usize) {
    let bytes = input.as_bytes();
    let mut value = 0u32;
    let mut digits = 0;
    while digits < 4 && *i < bytes.len() {
        let Some(hex) = hex_digit(bytes[*i]) else { break };
        value = value * 16 + hex;
        *i += 1;
        digits += 1;
    }
    (value, digits)
}

/// Decodes a Wine registry escaped string the way `parse_strW` does, stopping
/// at `end`. Returns the decoded text and the number of bytes consumed before
/// `end` (or the whole input when `end` is missing).
fn decode_escaped(input: &str, end: char) -> (String, usize) {
    let mut out = String::new();
    let mut i = 0;
    while i < input.len() {
        let ch = input[i..].chars().next().unwrap();
        if ch == end {
            break;
        }
        if ch == '\\' {
            i += 1;
            if i >= input.len() {
                break;
            }
            let esc = input[i..].chars().next().unwrap();
            match esc {
                'a' => {
                    out.push('\u{7}');
                    i += 1;
                    continue;
                }
                'b' => {
                    out.push('\u{8}');
                    i += 1;
                    continue;
                }
                'e' => {
                    out.push('\u{1b}');
                    i += 1;
                    continue;
                }
                'f' => {
                    out.push('\u{c}');
                    i += 1;
                    continue;
                }
                'n' => {
                    out.push('\n');
                    i += 1;
                    continue;
                }
                'r' => {
                    out.push('\r');
                    i += 1;
                    continue;
                }
                't' => {
                    out.push('\t');
                    i += 1;
                    continue;
                }
                'v' => {
                    out.push('\u{b}');
                    i += 1;
                    continue;
                }
                'x' => {
                    i += 1;
                    let (value, digits) = read_hex_escape(input, &mut i);
                    if digits == 0 {
                        out.push('x');
                    } else if (0xd800..=0xdbff).contains(&value) {
                        // Wine escapes each UTF-16 code unit, so a non-BMP
                        // character arrives as a surrogate pair: join it.
                        if input.get(i..).is_some_and(|rest| rest.starts_with("\\x")) {
                            let mut j = i + 2;
                            let (low, low_digits) = read_hex_escape(input, &mut j);
                            if low_digits > 0 && (0xdc00..=0xdfff).contains(&low) {
                                i = j;
                                let code = 0x10000 + ((value - 0xd800) << 10) + (low - 0xdc00);
                                out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                                continue;
                            }
                        }
                        out.push('\u{fffd}');
                    } else {
                        out.push(char::from_u32(value).unwrap_or('\u{fffd}'));
                    }
                    continue;
                }
                '0'..='7' => {
                    let mut value = u32::from(esc as u8 - b'0');
                    i += 1;
                    let mut digits = 1;
                    while digits < 3 && i < input.len() && (b'0'..=b'7').contains(&input.as_bytes()[i]) {
                        value = value * 8 + u32::from(input.as_bytes()[i] - b'0');
                        i += 1;
                        digits += 1;
                    }
                    out.push(char::from_u32(value).unwrap_or('\u{fffd}'));
                    continue;
                }
                // An unrecognized escape is handled as a normal character.
                _ => {}
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, i)
}

/// Escapes UTF-16 code units like `dump_strW`, escaping `\\` and the two
/// `escape` characters.
fn escape_units(units: &[u16], escape: [char; 2]) -> String {
    const ESCAPES: &[u8; 32] = b".......abtnvfr.............e....";
    let e0 = escape[0] as u16;
    let e1 = escape[1] as u16;
    let mut out = String::new();
    for (i, &unit) in units.iter().enumerate() {
        if unit > 127 {
            let next_hex = units.get(i + 1).is_some_and(|next| *next < 128 && (*next as u8 as char).is_ascii_hexdigit());
            if next_hex {
                out.push_str(&format!("\\x{unit:04x}"));
            } else {
                out.push_str(&format!("\\x{unit:x}"));
            }
            continue;
        }
        if unit < 32 {
            let c = ESCAPES[unit as usize];
            if c != b'.' {
                out.push('\\');
                out.push(c as char);
            } else if units.get(i + 1).is_some_and(|next| (b'0' as u16..=b'7' as u16).contains(next)) {
                out.push_str(&format!("\\{unit:03o}"));
            } else {
                out.push_str(&format!("\\{unit:o}"));
            }
            continue;
        }
        if unit == u16::from(b'\\') || unit == e0 || unit == e1 {
            out.push('\\');
        }
        out.push(char::from_u32(u32::from(unit)).unwrap_or('\u{fffd}'));
    }
    out
}

fn escape_text(text: &str, quote: char) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    escape_units(&units, [quote, quote])
}

fn push_hex_value(out: &mut String, prefix_len: usize, data: &[u8]) {
    let mut count = prefix_len as i32;
    for (i, byte) in data.iter().enumerate() {
        out.push_str(&format!("{byte:02x}"));
        count += 2;
        if i + 1 < data.len() {
            out.push(',');
            count += 1;
            if count > 76 {
                out.push_str("\\\n  ");
                count = 2;
            }
        }
    }
    out.push('\n');
}

fn append_wine_section(out: &mut String, key: &RegistryKey) {
    if !out.is_empty() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push('\n');
    }
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    out.push('[');
    let path_units: Vec<u16> = key.path.encode_utf16().collect();
    out.push_str(&escape_units(&path_units, ['[', ']']));
    out.push_str(&format!("] {secs}\n"));
    for value in &key.values {
        if value.name.is_empty() {
            out.push_str("@=");
        } else {
            out.push('"');
            out.push_str(&escape_text(&value.name, '"'));
            out.push_str("\"=");
        }
        match &value.data {
            RegistryData::Sz(text) => {
                out.push('"');
                out.push_str(&escape_text(text, '"'));
                out.push_str("\"\n");
            }
            RegistryData::ExpandSz(text) => {
                out.push_str("str(2):\"");
                out.push_str(&escape_text(text, '"'));
                out.push_str("\"\n");
            }
            RegistryData::MultiSz(values) => {
                let mut units: Vec<u16> = Vec::new();
                for text in values {
                    units.extend(text.encode_utf16());
                    units.push(0);
                }
                units.push(0);
                let body = &units[..units.len().saturating_sub(1)];
                out.push_str("str(7):\"");
                out.push_str(&escape_units(body, ['"', '"']));
                out.push_str("\"\n");
            }
            RegistryData::Dword(value) => {
                out.push_str(&format!("dword:{value:08x}\n"));
            }
            RegistryData::Qword(value) => {
                let prefix = "hex(b):";
                out.push_str(prefix);
                push_hex_value(out, prefix.len(), &value.to_le_bytes());
            }
            RegistryData::Binary(bytes) => {
                let prefix = "hex:";
                out.push_str(prefix);
                push_hex_value(out, prefix.len(), bytes);
            }
            RegistryData::Other { kind, data } => {
                let prefix = format!("hex({kind:x}):");
                out.push_str(&prefix);
                push_hex_value(out, prefix.len(), data);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = concat!(
        "WINE REGISTRY Version 2\n",
        ";; All keys relative to \\\\User\\\\S-1-5-21\n",
        "#arch=win64\n",
        "\n",
        "[Software\\\\Valve\\\\Steam] 1700000000\n",
        "#time=1db0000000000000\n",
        "\"SteamPath\"=\"C:\\\\Program Files (x86)\\\\Steam\"\n",
        "\"AutoLoginUser\"=\"user\"\n",
        "\"RunningAppID\"=dword:0000002a\n",
        "\"Blob\"=hex:01,02,03,\\\n",
        "  04,05\n",
        "\"Expand\"=str(2):\"%USERPROFILE%\\\\Saves\"\n",
        "\"Multi\"=str(7):\"one\\0two\\0\"\n",
        "\"Qword\"=hex(b):01,00,00,00,00,00,00,00\n",
        "\"Other\"=hex(0):ff,ff\n",
        "\"Ctrl\"=\"line\\nnext\\tend\\x41\"\n",
        "\n",
        "[Software\\\\Valve\\\\Steam\\\\Apps] 1700000000\n",
        "\"480\"=dword:00000001\n",
        "\n",
        "[Unrelated\\\\Key]\n",
        "\"Keep\"=\"yes\"\n",
    );

    fn wine_fixture() -> (tempfile::TempDir, WineRegistry) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("user.reg"), FIXTURE).unwrap();
        let registry = WineRegistry::new(dir.path());
        (dir, registry)
    }

    fn value<'a>(keys: &'a [RegistryKey], name: &str) -> &'a RegistryValue {
        keys.iter().flat_map(|k| k.values.iter()).find(|v| v.name == name).unwrap_or_else(|| panic!("no value {name}"))
    }

    #[test]
    fn wine_read_parses_values_escapes_and_continuations() {
        let (_dir, registry) = wine_fixture();
        let keys = registry.read_key(RegistryHive::CurrentUser, "software\\valve\\steam").unwrap().expect("key found");
        assert_eq!(keys.len(), 2, "{keys:?}");
        assert_eq!(keys[0].path, "software\\valve\\steam");
        assert_eq!(value(&keys, "SteamPath").data, RegistryData::Sz(r"C:\Program Files (x86)\Steam".into()));
        assert_eq!(value(&keys, "AutoLoginUser").data, RegistryData::Sz("user".into()));
        assert_eq!(value(&keys, "RunningAppID").data, RegistryData::Dword(42));
        assert_eq!(value(&keys, "Blob").data, RegistryData::Binary(vec![1, 2, 3, 4, 5]));
        assert_eq!(value(&keys, "Expand").data, RegistryData::ExpandSz("%USERPROFILE%\\Saves".into()));
        assert_eq!(value(&keys, "Multi").data, RegistryData::MultiSz(vec!["one".into(), "two".into()]));
        assert_eq!(value(&keys, "Qword").data, RegistryData::Qword(1));
        assert_eq!(value(&keys, "Other").data, RegistryData::Other { kind: 0, data: vec![0xff, 0xff] });
        assert_eq!(value(&keys, "Ctrl").data, RegistryData::Sz("line\nnext\tendA".into()));

        let apps = registry.read_key(RegistryHive::CurrentUser, "SOFTWARE\\VALVE\\STEAM\\APPS").unwrap().expect("apps found");
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].path, "SOFTWARE\\VALVE\\STEAM\\APPS");
        assert_eq!(value(&apps, "480").data, RegistryData::Dword(1));

        let unrelated = registry.read_key(RegistryHive::CurrentUser, "Unrelated\\Key").unwrap().expect("unrelated found");
        assert_eq!(value(&unrelated, "Keep").data, RegistryData::Sz("yes".into()));
        assert_eq!(registry.read_key(RegistryHive::CurrentUser, "Nowhere").unwrap(), None);
        assert_eq!(registry.read_key(RegistryHive::LocalMachine, "Software").unwrap(), None);
    }

    #[test]
    fn wine_escapes_keep_non_bmp_characters() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("user.reg"), "WINE REGISTRY Version 2\n\n[Software\\\\Game] 1\n\"Pad\"=\"\\xd83c\\xdfae\"\n").unwrap();
        let registry = WineRegistry::new(dir.path());
        let keys = registry.read_key(RegistryHive::CurrentUser, "Software\\Game").unwrap().unwrap();
        assert_eq!(value(&keys, "Pad").data, RegistryData::Sz("\u{1f3ae}".into()));

        let name = "Pad \u{1f3ae}";
        let keys = vec![RegistryKey {
            path: "Software\\Game".into(),
            values: vec![RegistryValue { name: name.into(), data: RegistryData::Sz("\u{1f3ae}".into()) }],
        }];
        registry.write_key(RegistryHive::CurrentUser, "Software\\Game", Some(&keys)).unwrap();
        let reread = registry.read_key(RegistryHive::CurrentUser, "Software\\Game").unwrap().unwrap();
        assert_eq!(reread, keys);
        let text = fs::read_to_string(dir.path().join("user.reg")).unwrap();
        assert!(text.contains("\\xd83c\\xdfae"), "{text}");
    }

    #[test]
    fn wine_write_replaces_subtree_and_preserves_rest_of_the_file() {
        let (dir, registry) = wine_fixture();
        let mut keys = registry.read_key(RegistryHive::CurrentUser, "Software\\Valve\\Steam").unwrap().unwrap();
        let root = &mut keys.iter_mut().find(|k| k.path.eq_ignore_ascii_case("Software\\Valve\\Steam")).unwrap();
        root.values.retain(|v| v.name != "AutoLoginUser");
        root.values.push(RegistryValue { name: "New".into(), data: RegistryData::Dword(7) });
        registry.write_key(RegistryHive::CurrentUser, "Software\\Valve\\Steam", Some(&keys)).unwrap();

        let text = fs::read_to_string(dir.path().join("user.reg")).unwrap();
        assert!(text.contains("WINE REGISTRY Version 2"));
        assert!(text.contains("#arch=win64"));
        assert!(text.contains("[Unrelated\\\\Key]"), "{text}");
        assert!(text.contains("\"Keep\"=\"yes\""));
        assert!(!text.contains("AutoLoginUser"), "{text}");

        let reread = registry.read_key(RegistryHive::CurrentUser, "Software\\Valve\\Steam").unwrap().unwrap();
        assert_eq!(value(&reread, "New").data, RegistryData::Dword(7));
        assert!(reread.iter().flat_map(|k| &k.values).all(|v| v.name != "AutoLoginUser"));
        assert_eq!(value(&reread, "SteamPath").data, RegistryData::Sz(r"C:\Program Files (x86)\Steam".into()));
        assert_eq!(value(&reread, "Multi").data, RegistryData::MultiSz(vec!["one".into(), "two".into()]));
        assert_eq!(value(&reread, "Qword").data, RegistryData::Qword(1));
        assert_eq!(value(&reread, "Blob").data, RegistryData::Binary(vec![1, 2, 3, 4, 5]));

        // Deleting the subtree leaves the rest of the file alone.
        registry.write_key(RegistryHive::CurrentUser, "Software\\Valve\\Steam", None).unwrap();
        assert_eq!(registry.read_key(RegistryHive::CurrentUser, "Software\\Valve\\Steam").unwrap(), None);
        assert_eq!(registry.read_key(RegistryHive::CurrentUser, "Unrelated\\Key").unwrap().unwrap().len(), 1);
        let text = fs::read_to_string(dir.path().join("user.reg")).unwrap();
        assert!(text.contains("#arch=win64"));
        assert!(text.contains("[Unrelated\\\\Key]"));
    }

    #[test]
    fn wine_write_creates_a_missing_file_and_escapes_values() {
        let dir = tempfile::tempdir().unwrap();
        let registry = WineRegistry::new(dir.path());
        assert_eq!(registry.read_key(RegistryHive::LocalMachine, "Software\\Game").unwrap(), None);
        assert!(!dir.path().join("system.reg").exists());
        registry.write_key(RegistryHive::LocalMachine, "Software\\Game", None).unwrap();
        assert!(!dir.path().join("system.reg").exists(), "deleting a missing key writes nothing");

        let keys = vec![RegistryKey {
            path: "Software\\Game".into(),
            values: vec![
                RegistryValue { name: String::new(), data: RegistryData::Sz("default".into()) },
                RegistryValue { name: "Quote\"Name".into(), data: RegistryData::Sz("a\"b\\c\n".into()) },
                RegistryValue { name: "Flags".into(), data: RegistryData::ExpandSz("%APPDATA%\\Game".into()) },
                RegistryValue { name: "Many".into(), data: RegistryData::MultiSz(vec!["x".into(), "y".into()]) },
                RegistryValue { name: "Empty".into(), data: RegistryData::MultiSz(Vec::new()) },
                RegistryValue { name: "Count".into(), data: RegistryData::Dword(255) },
                RegistryValue { name: "Big".into(), data: RegistryData::Qword(0x0102030405060708) },
                RegistryValue { name: "Raw".into(), data: RegistryData::Binary((0..40).collect()) },
                RegistryValue { name: "Link".into(), data: RegistryData::Other { kind: 6, data: vec![0xde, 0xad] } },
            ],
        }];
        registry.write_key(RegistryHive::LocalMachine, "Software\\Game", Some(&keys)).unwrap();
        let file = dir.path().join("system.reg");
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("WINE REGISTRY Version 2\n"), "{text}");
        assert!(text.contains("[Software\\\\Game]"));
        assert!(text.contains("\"Quote\\\"Name\"="), "{text}");
        assert!(text.contains("\\\n  "), "long hex values wrap like Wine: {text}");
        let reread = registry.read_key(RegistryHive::LocalMachine, "Software\\Game").unwrap().unwrap();
        assert_eq!(reread.len(), 1);
        assert_eq!(reread[0].path, "Software\\Game");
        assert_eq!(reread[0].values, keys[0].values);
        assert_eq!(value(&reread, "").data, RegistryData::Sz("default".into()));
        assert_eq!(value(&reread, "Empty").data, RegistryData::MultiSz(Vec::new()));

        registry.write_key(RegistryHive::LocalMachine, "Software\\Game", None).unwrap();
        assert_eq!(registry.read_key(RegistryHive::LocalMachine, "Software\\Game").unwrap(), None);
        assert!(fs::read_to_string(&file).unwrap().starts_with("WINE REGISTRY Version 2\n"));
    }

    #[test]
    fn wine_refuses_invalid_files_and_outside_keys() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("user.reg");
        fs::write(&file, "not a registry\n").unwrap();
        let registry = WineRegistry::new(dir.path());
        assert!(registry.read_key(RegistryHive::CurrentUser, "Software").unwrap_err().contains("not a Wine registry"));
        let outside = vec![RegistryKey { path: "Software\\Other".into(), values: Vec::new() }];
        assert!(registry.write_key(RegistryHive::CurrentUser, "Software\\Game", Some(&outside)).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "not a registry\n");

        let (dir, registry) = wine_fixture();
        let before = fs::read_to_string(dir.path().join("user.reg")).unwrap();
        let bad = vec![RegistryKey { path: "Software\\Other".into(), values: Vec::new() }];
        assert!(registry.write_key(RegistryHive::CurrentUser, "Software\\Valve\\Steam", Some(&bad)).is_err());
        assert_eq!(fs::read_to_string(dir.path().join("user.reg")).unwrap(), before);
        let escaping = vec![RegistryKey { path: "Software\\Valve\\Steam\\..\\..\\Other".into(), values: Vec::new() }];
        assert!(registry.write_key(RegistryHive::CurrentUser, "Software\\Valve\\Steam", Some(&escaping)).is_err());
        assert_eq!(fs::read_to_string(dir.path().join("user.reg")).unwrap(), before);
        assert!(registry.write_key(RegistryHive::CurrentUser, "Software\\..\\Other", None).is_err());

        let file = dir.path().join("user.reg");
        fs::write(&file, [0xff, 0xfe]).unwrap();
        assert!(registry.read_key(RegistryHive::CurrentUser, "Software").is_err());
    }

    #[test]
    fn path_normalization_and_snapshot_helpers() {
        assert_eq!(normalize_key_path(" Software\\\\Valve//Steam "), Some("Software\\Valve\\Steam".into()));
        assert_eq!(normalize_key_path("Software\\..\\Windows"), None);
        assert_eq!(normalize_key_path(""), None);
        assert_eq!(normalize_key_path("\\\\"), None);
        assert_eq!(normalize_key_path("a\nb"), None);
        assert!(in_subtree("Software\\Game\\Child", "software\\game"));
        assert!(!in_subtree("Software\\GameTwo", "Software\\Game"));
        assert_eq!(RegistryHive::parse("hkey_current_user"), Some(RegistryHive::CurrentUser));
        assert_eq!(RegistryHive::parse("hklm"), Some(RegistryHive::LocalMachine));
        assert_eq!(RegistryHive::parse("hku"), None);
        assert_eq!(RegistryHive::CurrentUser.display_path("Software\\Game"), "HKEY_CURRENT_USER\\Software\\Game");

        let mut snapshot = RegistrySnapshot {
            hive: "hkcu".into(),
            path: "Software\\Game".into(),
            keys: vec![
                RegistryKey {
                    path: "Software\\Game\\Sub".into(),
                    values: vec![RegistryValue { name: "b".into(), data: RegistryData::Dword(1) }],
                },
                RegistryKey { path: "Software\\Game".into(), values: Vec::new() },
            ],
        };
        snapshot.normalize();
        assert_eq!(snapshot.hive, "HKCU");
        assert_eq!(snapshot.keys[0].path, "Software\\Game");
        assert_eq!(snapshot.keys[1].path, "Software\\Game\\Sub");
        let bytes = snapshot_bytes(&snapshot).unwrap();
        assert_eq!(snapshot_sha256(&snapshot).unwrap(), super::super::manifest::sha256_bytes(&bytes));
        let parsed: RegistrySnapshot = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed, snapshot);
    }

    #[test]
    fn memory_backend_reads_writes_and_deletes_subtrees() {
        let registry = MemoryRegistry::new();
        registry
            .upsert(
                RegistryHive::CurrentUser,
                RegistryKey {
                    path: "Software\\Game".into(),
                    values: vec![RegistryValue { name: "A".into(), data: RegistryData::Sz("one".into()) }],
                },
            )
            .unwrap();
        registry.upsert(RegistryHive::CurrentUser, RegistryKey { path: "Software\\Game\\Child".into(), values: Vec::new() }).unwrap();
        registry.upsert(RegistryHive::CurrentUser, RegistryKey { path: "Software\\Other".into(), values: Vec::new() }).unwrap();
        let keys = registry.read_key(RegistryHive::CurrentUser, "software\\game").unwrap().unwrap();
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0].path, "software\\game");
        assert_eq!(keys[0].values[0].data, RegistryData::Sz("one".into()));

        registry.write_key(RegistryHive::CurrentUser, "Software\\Game", None).unwrap();
        assert_eq!(registry.read_key(RegistryHive::CurrentUser, "Software\\Game").unwrap(), None);
        assert!(registry.read_key(RegistryHive::CurrentUser, "Software\\Other").unwrap().is_some());

        let outside = vec![RegistryKey { path: "Software\\Nope".into(), values: Vec::new() }];
        assert!(registry.write_key(RegistryHive::CurrentUser, "Software\\Game", Some(&outside)).is_err());
        assert_eq!(registry.read_key(RegistryHive::LocalMachine, "Software").unwrap(), None);
    }
}
