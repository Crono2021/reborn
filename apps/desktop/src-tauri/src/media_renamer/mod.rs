//! «Renombrador multimedia»: local movie / TV episode renaming that follows
//! tinyMediaManager 3.1.18 with Palantir's settings. Independent of the
//! upload features: it only reads metadata providers and renames files.

pub mod commands;
pub mod fsops;
pub mod jmte;
pub mod lang;
pub mod mediainfo;
#[cfg(test)]
mod mock_tests;
pub mod naming;
pub mod parse;
pub mod providers;
pub mod session;

use regex::Regex;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// Compiles `pattern` once per process. tmm builds many patterns from data
/// (stop words, show names); caching keeps folder scans fast. Patterns
/// built from user data are escaped by the callers, so a failure here is a
/// programming error.
pub(crate) fn cached_regex(pattern: &str) -> Regex {
    static CACHE: LazyLock<Mutex<HashMap<String, Regex>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() > 4096 {
        cache.clear();
    }
    cache
        .entry(pattern.to_string())
        .or_insert_with(|| Regex::new(pattern).expect("valid regex"))
        .clone()
}
