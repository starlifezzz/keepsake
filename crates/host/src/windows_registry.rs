//! The `RegistryBackend` backed by the running Windows machine's registry.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use keepsake_saves::engine::registry::{normalize_key_path, RegistryBackend, RegistryData, RegistryHive, RegistryKey, RegistryValue};
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyW, RegDeleteKeyW, RegDeleteTreeW, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryInfoKeyW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_BINARY, REG_DWORD, REG_EXPAND_SZ, REG_MULTI_SZ, REG_QWORD,
    REG_SZ,
};

/// Reads and writes keys of the running machine's registry (`HKCU`/`HKLM`).
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsRegistry;

impl WindowsRegistry {
    pub fn new() -> Self {
        Self
    }
}

impl RegistryBackend for WindowsRegistry {
    fn read_key(&self, hive: RegistryHive, path: &str) -> Result<Option<Vec<RegistryKey>>, String> {
        let norm = normalize_key_path(path).ok_or_else(|| format!("invalid registry key path '{path}'"))?;
        let Some(key) = open_key(hive, &norm)? else { return Ok(None) };
        let mut keys = Vec::new();
        collect_into(hive, &norm, key, &mut keys)?;
        Ok(Some(keys))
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
        clear_subtree(hive, &norm)?;
        if keys.is_none() {
            return delete_key(hive, &norm);
        }
        create_key(hive, &norm)?;
        for key in &replaced {
            let handle = create_key(hive, &key.path)?;
            let result = write_values(handle.0, hive, &key.path, &key.values);
            drop(handle);
            result?;
        }
        Ok(())
    }
}

fn in_subtree(path: &str, root: &str) -> bool {
    if path.eq_ignore_ascii_case(root) {
        return true;
    }
    path.len() > root.len() && path.as_bytes()[root.len()] == b'\\' && path[..root.len()].eq_ignore_ascii_case(root)
}

fn root(hive: RegistryHive) -> HKEY {
    match hive {
        RegistryHive::CurrentUser => HKEY_CURRENT_USER,
        RegistryHive::LocalMachine => HKEY_LOCAL_MACHINE,
    }
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

/// An open key handle closed on drop.
struct Open(HKEY);

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: the handle came from `RegOpenKeyExW` or `RegCreateKeyW` and is closed once.
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn open_key(hive: RegistryHive, path: &str) -> Result<Option<Open>, String> {
    let name = wide(path);
    let mut handle: HKEY = std::ptr::null_mut();
    // SAFETY: `name` is NUL-terminated and `handle` is a valid out pointer.
    let status = unsafe { RegOpenKeyExW(root(hive), name.as_ptr(), 0, KEY_READ, &mut handle) };
    match status {
        ERROR_SUCCESS if !handle.is_null() => Ok(Some(Open(handle))),
        ERROR_SUCCESS => Err(format!("opening {}: no key handle", hive.display_path(path))),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
        code => Err(format!("opening {}: Windows error {code}", hive.display_path(path))),
    }
}

fn create_key(hive: RegistryHive, path: &str) -> Result<Open, String> {
    let name = wide(path);
    let mut handle: HKEY = std::ptr::null_mut();
    // SAFETY: `name` is NUL-terminated and `handle` is a valid out pointer.
    let status = unsafe { RegCreateKeyW(root(hive), name.as_ptr(), &mut handle) };
    if status != ERROR_SUCCESS || handle.is_null() {
        return Err(format!("creating {}: Windows error {status}", hive.display_path(path)));
    }
    Ok(Open(handle))
}

/// Deletes `path` together with its subkeys and values, ignoring a missing
/// key.
fn clear_subtree(hive: RegistryHive, path: &str) -> Result<(), String> {
    let name = wide(path);
    // SAFETY: `name` is NUL-terminated; the hive root is a predefined key.
    let status = unsafe { RegDeleteTreeW(root(hive), name.as_ptr()) };
    if status != ERROR_SUCCESS && status != ERROR_FILE_NOT_FOUND && status != ERROR_PATH_NOT_FOUND {
        return Err(format!("clearing {}: Windows error {status}", hive.display_path(path)));
    }
    Ok(())
}

/// Deletes `path` itself after its subkeys were cleared, ignoring a missing
/// key.
fn delete_key(hive: RegistryHive, path: &str) -> Result<(), String> {
    let name = wide(path);
    // SAFETY: `name` is NUL-terminated; the hive root is a predefined key.
    let status = unsafe { RegDeleteKeyW(root(hive), name.as_ptr()) };
    if status != ERROR_SUCCESS && status != ERROR_FILE_NOT_FOUND && status != ERROR_PATH_NOT_FOUND {
        return Err(format!("deleting {}: Windows error {status}", hive.display_path(path)));
    }
    Ok(())
}

fn collect_into(hive: RegistryHive, path: &str, key: Open, out: &mut Vec<RegistryKey>) -> Result<(), String> {
    let (value_count, max_name, max_data, subkey_count, max_subkey) = key_info(key.0, hive, path)?;
    let mut name_buf = vec![0u16; (max_name as usize + 1).max(1)];
    let mut data_buf = vec![0u8; (max_data as usize).max(1)];
    let mut values = Vec::new();
    for index in 0..value_count {
        let mut name_len = name_buf.len() as u32;
        let mut data_len = data_buf.len() as u32;
        let mut kind: u32 = 0;
        // SAFETY: the buffers are sized from `RegQueryInfoKeyW` and the
        // lengths match their capacities.
        let status = unsafe {
            RegEnumValueW(
                key.0,
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                std::ptr::null(),
                &mut kind,
                data_buf.as_mut_ptr(),
                &mut data_len,
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status != ERROR_SUCCESS {
            return Err(format!("reading values of {}: Windows error {status}", hive.display_path(path)));
        }
        let name = String::from_utf16_lossy(&name_buf[..(name_len as usize).min(name_buf.len())]);
        let bytes = &data_buf[..(data_len as usize).min(data_buf.len())];
        values.push(RegistryValue { name, data: decode_data(kind, bytes) });
    }
    out.push(RegistryKey { path: path.to_string(), values });

    let mut sub_name = vec![0u16; (max_subkey as usize + 1).max(1)];
    for index in 0..subkey_count {
        let mut len = sub_name.len() as u32;
        // SAFETY: the buffer is sized from `RegQueryInfoKeyW`; optional
        // pointers are null.
        let status = unsafe {
            RegEnumKeyExW(
                key.0,
                index,
                sub_name.as_mut_ptr(),
                &mut len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status != ERROR_SUCCESS {
            return Err(format!("listing subkeys of {}: Windows error {status}", hive.display_path(path)));
        }
        let child = String::from_utf16_lossy(&sub_name[..(len as usize).min(sub_name.len())]);
        let child_path = format!("{path}\\{child}");
        if let Some(child_key) = open_key(hive, &child_path)? {
            collect_into(hive, &child_path, child_key, out)?;
        }
    }
    Ok(())
}

fn key_info(handle: HKEY, hive: RegistryHive, path: &str) -> Result<(u32, u32, u32, u32, u32), String> {
    let mut values = 0u32;
    let mut max_name = 0u32;
    let mut max_data = 0u32;
    let mut subkeys = 0u32;
    let mut max_subkey = 0u32;
    // SAFETY: all optional pointers are null and the out pointers are valid.
    let status = unsafe {
        RegQueryInfoKeyW(
            handle,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
            &mut subkeys,
            &mut max_subkey,
            std::ptr::null_mut(),
            &mut values,
            &mut max_name,
            &mut max_data,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(format!("reading {}: Windows error {status}", hive.display_path(path)));
    }
    Ok((values, max_name, max_data, subkeys, max_subkey))
}

fn write_values(handle: HKEY, hive: RegistryHive, path: &str, values: &[RegistryValue]) -> Result<(), String> {
    for value in values {
        let name = wide(&value.name);
        let (kind, data) = encode_data(&value.data);
        let pointer = if data.is_empty() { std::ptr::null() } else { data.as_ptr() };
        // SAFETY: `name` is NUL-terminated; `data` stays alive for the call
        // and holds `data.len()` bytes.
        let status = unsafe { RegSetValueExW(handle, name.as_ptr(), 0, kind, pointer, data.len() as u32) };
        if status != ERROR_SUCCESS {
            return Err(format!("writing value '{}' of {}: Windows error {status}", value.name, hive.display_path(path)));
        }
    }
    Ok(())
}

fn decode_data(kind: u32, bytes: &[u8]) -> RegistryData {
    match kind {
        REG_SZ => RegistryData::Sz(decode_string(bytes)),
        REG_EXPAND_SZ => RegistryData::ExpandSz(decode_string(bytes)),
        REG_MULTI_SZ => RegistryData::MultiSz(decode_multi(bytes)),
        REG_DWORD if bytes.len() == 4 => RegistryData::Dword(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
        REG_QWORD if bytes.len() == 8 => {
            let mut raw = [0u8; 8];
            raw.copy_from_slice(bytes);
            RegistryData::Qword(u64::from_le_bytes(raw))
        }
        REG_BINARY => RegistryData::Binary(bytes.to_vec()),
        other => RegistryData::Other { kind: other, data: bytes.to_vec() },
    }
}

fn encode_data(data: &RegistryData) -> (u32, Vec<u8>) {
    match data {
        RegistryData::Sz(text) => (REG_SZ, encode_string(text)),
        RegistryData::ExpandSz(text) => (REG_EXPAND_SZ, encode_string(text)),
        RegistryData::MultiSz(lines) => {
            let mut units: Vec<u16> = Vec::new();
            for line in lines {
                units.extend(line.encode_utf16());
                units.push(0);
            }
            units.push(0);
            (REG_MULTI_SZ, units_to_bytes(&units))
        }
        RegistryData::Dword(number) => (REG_DWORD, number.to_le_bytes().to_vec()),
        RegistryData::Qword(number) => (REG_QWORD, number.to_le_bytes().to_vec()),
        RegistryData::Binary(bytes) => (REG_BINARY, bytes.clone()),
        RegistryData::Other { kind, data } => (*kind, data.clone()),
    }
}

fn encode_string(text: &str) -> Vec<u8> {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    units.push(0);
    units_to_bytes(&units)
}

fn units_to_bytes(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.len() * 2);
    for unit in units {
        out.extend(unit.to_le_bytes());
    }
    out
}

fn decode_units(bytes: &[u8]) -> Vec<u16> {
    bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect()
}

fn decode_string(bytes: &[u8]) -> String {
    let mut units = decode_units(bytes);
    while units.last() == Some(&0) {
        units.pop();
    }
    String::from_utf16_lossy(&units)
}

fn decode_multi(bytes: &[u8]) -> Vec<String> {
    let units = decode_units(bytes);
    let mut out: Vec<String> = units.split(|unit| *unit == 0).map(String::from_utf16_lossy).collect();
    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Cleanup(String);

    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = WindowsRegistry::new().write_key(RegistryHive::CurrentUser, &self.0, None);
        }
    }

    fn unique_base() -> String {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        format!("Software\\KeepsakeRegistryTest{}_{}", std::process::id(), nanos)
    }

    fn value_at<'a>(keys: &'a [RegistryKey], path: &str, name: &str) -> Option<&'a RegistryData> {
        keys.iter()
            .find(|key| key.path.eq_ignore_ascii_case(path))
            .and_then(|key| key.values.iter().find(|value| value.name == name))
            .map(|value| &value.data)
    }

    #[test]
    fn reads_and_writes_values_and_subkeys() {
        let backend = WindowsRegistry::new();
        let base = unique_base();
        let _cleanup = Cleanup(base.clone());
        let root_path = format!("{base}\\Root");
        assert_eq!(backend.read_key(RegistryHive::CurrentUser, &root_path).unwrap(), None);

        let expected: Vec<RegistryValue> = vec![
            RegistryValue { name: String::new(), data: RegistryData::Sz("default".into()) },
            RegistryValue { name: "Text".into(), data: RegistryData::Sz("hello".into()) },
            RegistryValue { name: "Expanded".into(), data: RegistryData::ExpandSz("%TEMP%\\save".into()) },
            RegistryValue { name: "Lines".into(), data: RegistryData::MultiSz(vec!["one".into(), "two".into()]) },
            RegistryValue { name: "EmptyLines".into(), data: RegistryData::MultiSz(Vec::new()) },
            RegistryValue { name: "Number".into(), data: RegistryData::Dword(42) },
            RegistryValue { name: "Big".into(), data: RegistryData::Qword(0x0102_0304_0506_0708) },
            RegistryValue { name: "Blob".into(), data: RegistryData::Binary(vec![0, 1, 2, 255]) },
            RegistryValue { name: "Custom".into(), data: RegistryData::Other { kind: 13, data: vec![9, 8, 7] } },
        ];
        let child_path = format!("{root_path}\\Child\\Grand");
        let keys = vec![
            RegistryKey { path: root_path.clone(), values: expected.clone() },
            RegistryKey {
                path: child_path.clone(),
                values: vec![RegistryValue { name: "Deep".into(), data: RegistryData::Sz("grand".into()) }],
            },
        ];
        backend.write_key(RegistryHive::CurrentUser, &root_path, Some(&keys)).unwrap();

        let read = backend.read_key(RegistryHive::CurrentUser, &root_path).unwrap().expect("written key");
        let mut paths: Vec<String> = read.iter().map(|key| key.path.to_ascii_lowercase()).collect();
        paths.sort();
        assert_eq!(
            paths,
            vec![root_path.to_ascii_lowercase(), format!("{root_path}\\child").to_ascii_lowercase(), child_path.to_ascii_lowercase()],
            "keys: {read:?}"
        );
        let mut seen: BTreeMap<String, RegistryData> = BTreeMap::new();
        for value in &read.iter().find(|key| key.path.eq_ignore_ascii_case(&root_path)).unwrap().values {
            seen.insert(value.name.clone(), value.data.clone());
        }
        for value in &expected {
            assert_eq!(seen.get(&value.name), Some(&value.data), "value {value:?}");
        }
        assert_eq!(value_at(&read, &child_path, "Deep"), Some(&RegistryData::Sz("grand".into())));
        assert!(value_at(&read, &root_path, "missing").is_none());

        // Replacing the subtree drops old values and subkeys.
        let replacement = vec![RegistryKey {
            path: root_path.clone(),
            values: vec![RegistryValue { name: "Only".into(), data: RegistryData::Dword(7) }],
        }];
        backend.write_key(RegistryHive::CurrentUser, &root_path, Some(&replacement)).unwrap();
        let read = backend.read_key(RegistryHive::CurrentUser, &root_path).unwrap().expect("replaced key");
        assert_eq!(read.len(), 1, "{read:?}");
        assert_eq!(value_at(&read, &root_path, "Only"), Some(&RegistryData::Dword(7)));
        assert!(value_at(&read, &root_path, "Text").is_none());

        // Keys outside the subtree are rejected without touching the key.
        let outside = vec![RegistryKey { path: format!("{base}\\Other"), values: Vec::new() }];
        assert!(backend.write_key(RegistryHive::CurrentUser, &root_path, Some(&outside)).is_err());
        assert!(backend.read_key(RegistryHive::CurrentUser, &root_path).unwrap().is_some());

        // `None` deletes the key and its subkeys.
        backend.write_key(RegistryHive::CurrentUser, &root_path, None).unwrap();
        assert_eq!(backend.read_key(RegistryHive::CurrentUser, &root_path).unwrap(), None);
        // Deleting a missing key is not an error.
        backend.write_key(RegistryHive::CurrentUser, &root_path, None).unwrap();
    }
}
