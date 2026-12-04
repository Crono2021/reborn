//! «Renombrador multimedia»: local movie / TV episode renaming that follows
//! tinyMediaManager 3.1.18 with Palantir's settings. Independent of the
//! upload features: it only reads metadata providers and renames files.

pub mod commands;
pub mod fsops;
pub mod history;
pub mod jmte;
pub mod lang;
pub mod mediainfo;
#[cfg(test)]
mod mock_tests;
pub mod naming;
pub mod parse;
pub mod providers;
pub mod session;

pub(crate) use reborn_media::cached_regex;
