//! What GamePause launched, on disk, so a restarted GamePause recognises its
//! own servers instead of starting a second copy. It holds process ids,
//! creation times and executable paths; never a command line.
use super::Member;
use crate::custom_engine::ProgramToClose;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const FILE: &str = "managed-servers.json";
const VERSION: u32 = 1;
const MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    /// Missing between the intent and the created process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<Member>,
    #[serde(default)]
    pub members: Vec<Member>,
    /// The launcher, created suspended, was seen running.
    #[serde(default)]
    pub resumed: bool,
    /// The server answered its API, so only the API may take its GPU memory.
    #[serde(default)]
    pub answered: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u32,
    #[serde(default)]
    servers: BTreeMap<String, Record>,
    /// Programs already closed for a server that has not started since.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    tried: BTreeMap<String, Vec<ProgramToClose>>,
}

#[derive(Default)]
pub(super) struct Records {
    path: Option<PathBuf>,
    stored: Stored,
    damaged: bool,
}
impl Records {
    pub fn open(folder: &Path) -> Self {
        let path = folder.join(FILE);
        let read = read(&path);
        Self {
            damaged: read.is_err(),
            stored: Stored {
                version: VERSION,
                ..read.unwrap_or_default()
            },
            path: Some(path),
        }
    }
    pub fn damaged(&self) -> bool {
        self.damaged
    }
    fn save(&self) -> Result<()> {
        match &self.path {
            Some(path) if !self.damaged => crate::config::write_json(path, &self.stored),
            _ => bail!("The record of started servers is not available"),
        }
    }
    pub fn get(&self, id: &str) -> Option<&Record> {
        self.stored.servers.get(id)
    }
    /// Whether a recorded server runs this executable.
    pub fn runs(&self, path: &str) -> bool {
        self.stored
            .servers
            .values()
            .flat_map(|record| &record.members)
            .any(|member| crate::discovery::same_path(&member.path, path))
    }
    /// Kept in memory only when it also reached the disk.
    pub fn put(&mut self, id: &str, record: Record) -> Result<()> {
        let old = self.stored.servers.insert(id.to_owned(), record);
        let saved = self.save();
        if saved.is_err() {
            match old {
                Some(old) => self.stored.servers.insert(id.to_owned(), old),
                None => self.stored.servers.remove(id),
            };
        }
        saved
    }
    /// The launch is gone. A failed write is harmless: the identity on disk
    /// can never match a living process again.
    pub fn remove(&mut self, id: &str) {
        if self.stored.servers.remove(id).is_some() {
            let _ = self.save();
        }
    }
    pub fn tried(&self, id: &str, program: &ProgramToClose) -> bool {
        self.stored
            .tried
            .get(id)
            .is_some_and(|tried| tried.contains(program))
    }
    pub fn mark_tried(&mut self, id: &str, program: &ProgramToClose) -> Result<()> {
        self.stored
            .tried
            .entry(id.to_owned())
            .or_default()
            .push(program.clone());
        self.save()
    }
    /// Each entry gets another turn once the server started or once the
    /// entry itself was edited; `current` lists the entries that stay used.
    pub fn keep_tried(&mut self, id: &str, current: &[ProgramToClose]) {
        let Some(tried) = self.stored.tried.get_mut(id) else {
            return;
        };
        let before = tried.len();
        tried.retain(|program| current.contains(program));
        let changed = tried.len() != before;
        if tried.is_empty() {
            self.stored.tried.remove(id);
        }
        if changed {
            let _ = self.save();
        }
    }
}

/// An absent file means nothing was launched; anything else unreadable is an
/// error, because a launched server may still be running.
fn read(path: &Path) -> Result<Stored> {
    match std::fs::metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Stored::default());
        }
        Err(error) => return Err(error.into()),
        Ok(metadata) if metadata.len() > MAX_BYTES => bail!("The record is too large"),
        Ok(_) => {}
    }
    let stored: Stored = serde_json::from_slice(&std::fs::read(path)?)?;
    if stored.version != VERSION {
        bail!("The record has an unknown version");
    }
    Ok(stored)
}
