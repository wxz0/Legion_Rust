//! Quota-bounded private key-value storage for plugins.
//!
//! Storage is isolated per plugin ID under `%LOCALAPPDATA%\LegionRust\plugins\storage\<id>.json`
//! and cannot mutate host security metadata (`enabled`, `approved_permissions`, `approved_roots`,
//! or `approved_registry_hints`).

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use mlua::{Lua, Table, Value as LuaValue};
use serde_json::{Map, Number, Value as JsonValue};
use thiserror::Error;

pub const MAX_STORAGE_BYTES: usize = 16 * 1024;
pub const MAX_STORAGE_KEYS: usize = 64;
pub const MAX_STORAGE_KEY_LEN: usize = 64;
pub const MAX_STORAGE_DEPTH: usize = 4;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("invalid storage key")]
    InvalidKey,
    #[error("storage value exceeds maximum depth or contains unsupported type")]
    InvalidValue,
    #[error("storage key limit ({MAX_STORAGE_KEYS}) exceeded")]
    TooManyKeys,
    #[error("storage quota ({MAX_STORAGE_BYTES} bytes) exceeded")]
    QuotaExceeded,
    #[error("storage serialization failed: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PluginStorage {
    entries: BTreeMap<String, JsonValue>,
    dirty: bool,
}

impl PluginStorage {
    pub fn from_entries(entries: BTreeMap<String, JsonValue>) -> Result<Self, StorageError> {
        if entries.len() > MAX_STORAGE_KEYS {
            return Err(StorageError::TooManyKeys);
        }
        for (key, value) in &entries {
            validate_key(key)?;
            validate_json_depth(value, 0)?;
        }
        let encoded = serde_json::to_vec(&entries)?;
        if encoded.len() > MAX_STORAGE_BYTES {
            return Err(StorageError::QuotaExceeded);
        }
        Ok(Self {
            entries,
            dirty: false,
        })
    }

    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, StorageError> {
        if bytes.len() > MAX_STORAGE_BYTES {
            return Err(StorageError::QuotaExceeded);
        }
        let entries: BTreeMap<String, JsonValue> = serde_json::from_slice(bytes)?;
        Self::from_entries(entries)
    }

    pub fn to_json_bytes(&self) -> Result<Vec<u8>, StorageError> {
        let encoded = serde_json::to_vec(&self.entries)?;
        if encoded.len() > MAX_STORAGE_BYTES {
            return Err(StorageError::QuotaExceeded);
        }
        Ok(encoded)
    }

    pub fn entries(&self) -> &BTreeMap<String, JsonValue> {
        &self.entries
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        self.entries.get(key)
    }

    pub fn keys(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    pub fn set(&mut self, key: String, value: JsonValue) -> Result<(), StorageError> {
        validate_key(&key)?;
        validate_json_depth(&value, 0)?;
        if !self.entries.contains_key(&key) && self.entries.len() >= MAX_STORAGE_KEYS {
            return Err(StorageError::TooManyKeys);
        }
        if self.entries.get(&key) == Some(&value) {
            return Ok(());
        }
        let mut candidate = self.entries.clone();
        candidate.insert(key, value);
        let encoded = serde_json::to_vec(&candidate)?;
        if encoded.len() > MAX_STORAGE_BYTES {
            return Err(StorageError::QuotaExceeded);
        }
        self.entries = candidate;
        self.dirty = true;
        Ok(())
    }

    pub fn delete(&mut self, key: &str) -> bool {
        if self.entries.remove(key).is_some() {
            self.dirty = true;
            true
        } else {
            false
        }
    }
}

pub fn validate_key(key: &str) -> Result<(), StorageError> {
    if key.is_empty()
        || key.len() > MAX_STORAGE_KEY_LEN
        || !key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
    {
        return Err(StorageError::InvalidKey);
    }
    Ok(())
}

fn validate_json_depth(value: &JsonValue, depth: usize) -> Result<(), StorageError> {
    if depth > MAX_STORAGE_DEPTH {
        return Err(StorageError::InvalidValue);
    }
    match value {
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {
            Ok(())
        }
        JsonValue::Array(items) => {
            if depth == MAX_STORAGE_DEPTH {
                return Err(StorageError::InvalidValue);
            }
            for item in items {
                validate_json_depth(item, depth + 1)?;
            }
            Ok(())
        }
        JsonValue::Object(map) => {
            if depth == MAX_STORAGE_DEPTH {
                return Err(StorageError::InvalidValue);
            }
            for (k, v) in map {
                if k.len() > MAX_STORAGE_KEY_LEN || k.chars().any(char::is_control) {
                    return Err(StorageError::InvalidKey);
                }
                validate_json_depth(v, depth + 1)?;
            }
            Ok(())
        }
    }
}

pub fn install_lua_storage(
    lua: &Lua,
    storage: Arc<Mutex<PluginStorage>>,
    writable: Arc<AtomicBool>,
) -> mlua::Result<Table> {
    let table = lua.create_table()?;

    let get_store = Arc::clone(&storage);
    table.set(
        "get",
        lua.create_function(move |lua, key: String| {
            let guard = get_store
                .lock()
                .map_err(|_| mlua::Error::runtime("plugin storage lock poisoned"))?;
            match guard.get(&key) {
                Some(value) => json_to_lua(lua, value),
                None => Ok(LuaValue::Nil),
            }
        })?,
    )?;

    let keys_store = Arc::clone(&storage);
    table.set(
        "keys",
        lua.create_function(move |lua, ()| {
            let guard = keys_store
                .lock()
                .map_err(|_| mlua::Error::runtime("plugin storage lock poisoned"))?;
            let out = lua.create_table()?;
            for (index, key) in guard.keys().into_iter().enumerate() {
                out.set(index + 1, key)?;
            }
            Ok(out)
        })?,
    )?;

    let set_store = Arc::clone(&storage);
    let set_writable = Arc::clone(&writable);
    table.set(
        "set",
        lua.create_function(move |_, (key, value): (String, LuaValue)| {
            if !set_writable.load(Ordering::Relaxed) {
                return Err(mlua::Error::runtime(
                    "legion.storage.set is not permitted in a read-only hook",
                ));
            }
            let mut guard = set_store
                .lock()
                .map_err(|_| mlua::Error::runtime("plugin storage lock poisoned"))?;
            if matches!(value, LuaValue::Nil) {
                guard.delete(&key);
                return Ok(true);
            }
            let json = lua_to_json(value, 0, MAX_STORAGE_DEPTH)?;
            guard
                .set(key, json)
                .map_err(|err| mlua::Error::runtime(err.to_string()))?;
            Ok(true)
        })?,
    )?;

    let delete_store = Arc::clone(&storage);
    let delete_writable = Arc::clone(&writable);
    table.set(
        "delete",
        lua.create_function(move |_, key: String| {
            if !delete_writable.load(Ordering::Relaxed) {
                return Err(mlua::Error::runtime(
                    "legion.storage.delete is not permitted in a read-only hook",
                ));
            }
            let mut guard = delete_store
                .lock()
                .map_err(|_| mlua::Error::runtime("plugin storage lock poisoned"))?;
            Ok(guard.delete(&key))
        })?,
    )?;

    Ok(table)
}

pub fn json_to_lua(lua: &Lua, value: &JsonValue) -> mlua::Result<LuaValue> {
    match value {
        JsonValue::Null => Ok(LuaValue::Nil),
        JsonValue::Bool(flag) => Ok(LuaValue::Boolean(*flag)),
        JsonValue::Number(num) => {
            if let Some(int) = num.as_i64() {
                Ok(LuaValue::Integer(int))
            } else if let Some(float) = num.as_f64() {
                Ok(LuaValue::Number(float))
            } else {
                Ok(LuaValue::Nil)
            }
        }
        JsonValue::String(text) => Ok(LuaValue::String(lua.create_string(text)?)),
        JsonValue::Array(items) => {
            let table = lua.create_table()?;
            for (idx, item) in items.iter().enumerate() {
                table.set(idx + 1, json_to_lua(lua, item)?)?;
            }
            Ok(LuaValue::Table(table))
        }
        JsonValue::Object(map) => {
            let table = lua.create_table()?;
            for (k, v) in map {
                table.set(k.as_str(), json_to_lua(lua, v)?)?;
            }
            Ok(LuaValue::Table(table))
        }
    }
}

pub fn lua_to_json(value: LuaValue, depth: usize, max_depth: usize) -> mlua::Result<JsonValue> {
    if depth > max_depth {
        return Err(mlua::Error::runtime("value exceeds maximum nesting depth"));
    }
    match value {
        LuaValue::Nil => Ok(JsonValue::Null),
        LuaValue::Boolean(flag) => Ok(JsonValue::Bool(flag)),
        LuaValue::Integer(int) => Ok(JsonValue::Number(Number::from(int))),
        LuaValue::Number(num) => Number::from_f64(num)
            .map(JsonValue::Number)
            .ok_or_else(|| mlua::Error::runtime("non-finite number is not supported")),
        LuaValue::String(text) => Ok(JsonValue::String(text.to_str()?.to_owned())),
        LuaValue::Table(table) => {
            if depth == max_depth {
                return Err(mlua::Error::runtime("table exceeds maximum nesting depth"));
            }
            // Decide array vs object: pure sequential 1..=N integer keys become JSON array.
            let mut pairs = Vec::new();
            let mut is_array = true;
            let mut count = 0usize;
            for pair in table.pairs::<LuaValue, LuaValue>() {
                let (k, v) = pair?;
                count += 1;
                if !matches!(k, LuaValue::Integer(i) if i >= 1) {
                    is_array = false;
                }
                pairs.push((k, v));
            }
            if count == 0 {
                return Ok(JsonValue::Array(Vec::new()));
            }
            if is_array {
                let mut indexed = Vec::with_capacity(count);
                for (k, v) in &pairs {
                    if let LuaValue::Integer(i) = *k {
                        indexed.push((i as usize, v.clone()));
                    }
                }
                indexed.sort_by_key(|(i, _)| *i);
                let sequential = indexed
                    .iter()
                    .enumerate()
                    .all(|(idx, (key, _))| *key == idx + 1);
                if sequential {
                    let mut out = Vec::with_capacity(indexed.len());
                    for (_, v) in indexed {
                        out.push(lua_to_json(v, depth + 1, max_depth)?);
                    }
                    return Ok(JsonValue::Array(out));
                }
            }
            let mut map = Map::new();
            for (k, v) in pairs {
                let key = match k {
                    LuaValue::String(s) => s.to_str()?.to_owned(),
                    LuaValue::Integer(i) => i.to_string(),
                    _ => {
                        return Err(mlua::Error::runtime(
                            "storage table keys must be strings or sequential integers",
                        ));
                    }
                };
                map.insert(key, lua_to_json(v, depth + 1, max_depth)?);
            }
            Ok(JsonValue::Object(map))
        }
        _ => Err(mlua::Error::runtime(
            "unsupported Lua value type for storage",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_quota_key_count_and_depth_limits() {
        let mut storage = PluginStorage::default();
        storage
            .set("mode".into(), serde_json::json!("quiet"))
            .unwrap();
        assert!(storage.is_dirty());
        assert_eq!(storage.get("mode"), Some(&serde_json::json!("quiet")));
        storage.clear_dirty();

        // Setting the exact same value keeps dirty=false.
        storage
            .set("mode".into(), serde_json::json!("quiet"))
            .unwrap();
        assert!(!storage.is_dirty());

        // Reject invalid key.
        assert!(matches!(
            storage.set("bad/key".into(), serde_json::json!(1)),
            Err(StorageError::InvalidKey)
        ));

        // Reject overly deep value (depth > 4).
        let deep = serde_json::json!([[[[[1]]]]]);
        assert!(matches!(
            storage.set("deep".into(), deep),
            Err(StorageError::InvalidValue)
        ));

        // Reject oversize payload (> 16 KiB).
        let huge = serde_json::json!("x".repeat(MAX_STORAGE_BYTES));
        assert!(matches!(
            storage.set("huge".into(), huge),
            Err(StorageError::QuotaExceeded)
        ));

        // Reject > 64 keys.
        let mut full = PluginStorage::default();
        for i in 0..MAX_STORAGE_KEYS {
            full.set(format!("k{i}"), serde_json::json!(i)).unwrap();
        }
        assert!(matches!(
            full.set("overflow".into(), serde_json::json!(1)),
            Err(StorageError::TooManyKeys)
        ));
    }

    #[test]
    fn lua_storage_blocks_writes_when_read_only() {
        let lua = Lua::new();
        let storage = Arc::new(Mutex::new(PluginStorage::default()));
        let writable = Arc::new(AtomicBool::new(false));
        let api = install_lua_storage(&lua, Arc::clone(&storage), Arc::clone(&writable)).unwrap();
        lua.globals().set("storage", api).unwrap();

        let err = lua.load(r#"storage.set("foo", "bar")"#).exec().unwrap_err();
        assert!(err.to_string().contains("read-only"));

        writable.store(true, Ordering::Relaxed);
        lua.load(
            r#"
            storage.set("name", "demo")
            storage.set("dirs", { "D:\\Games", "E:\\Library" })
        "#,
        )
        .exec()
        .unwrap();
        assert_eq!(
            storage.lock().unwrap().get("name"),
            Some(&serde_json::json!("demo"))
        );
        let roundtrip: String = lua.load(r#"return storage.get("dirs")[2]"#).eval().unwrap();
        assert_eq!(roundtrip, r"E:\Library");

        writable.store(false, Ordering::Relaxed);
        assert!(lua.load(r#"storage.delete("name")"#).exec().is_err());
    }
}
