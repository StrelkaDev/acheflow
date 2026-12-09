use super::{EventKey, FeedState, HISTORY, JournalRow, SEEN, SHARED_CHAT_BATCH, SharedChatRecord};
use crate::access::registry::{Error, Result, hexadecimal, persist_bytes};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::PathBuf,
};

const VERSION: u32 = 1;
const COMPACT_AFTER: u64 = 4 * 1024 * 1024;
const MAX_FILE: u64 = 32 * 1024 * 1024;
const MAX_BATCH: usize = 512 * 1024;

pub(super) fn chat_unavailable() -> Error {
    Error(503, "Shared chat history is unavailable.")
}

pub(super) struct Journal {
    path: PathBuf,
    epoch: String,
    checkpoint_end: u64,
    end: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    version: u32,
    workspace: String,
    epoch: String,
    cursor: u64,
    keys: VecDeque<EventKey>,
    records: Vec<SharedChatRecord>,
}

impl Checkpoint {
    fn restore(self) -> Result<FeedState> {
        if self.version != VERSION
            || self.workspace.is_empty()
            || self.workspace.len() > 128
            || !hexadecimal(&self.epoch, 32)
            || self.records.len() > HISTORY
            || self.keys.len() > SEEN
            || self.records.last().map_or(0, |row| row.cursor) != self.cursor
            || !self
                .records
                .windows(2)
                .all(|pair| pair[0].cursor.checked_add(1) == Some(pair[1].cursor))
        {
            return Err(chat_unavailable());
        }
        let seen = self
            .keys
            .iter()
            .cloned()
            .collect::<std::collections::HashSet<_>>();
        if self.keys.len() != seen.len() {
            return Err(chat_unavailable());
        }
        let mut state = FeedState {
            workspace: self.workspace,
            epoch: self.epoch,
            cursor: self.cursor,
            seen,
            order: self.keys,
            ..FeedState::default()
        };
        for record in self.records {
            state.retain_record(record);
        }
        Ok(state)
    }
}

impl Journal {
    pub(super) fn open(path: PathBuf) -> Result<(Self, FeedState)> {
        let mut journal = Self {
            path,
            epoch: String::new(),
            checkpoint_end: 0,
            end: 0,
        };
        match fs::symlink_metadata(&journal.path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok((journal, FeedState::default()));
            }
            Ok(metadata) if private_file(&metadata) && metadata.len() <= MAX_FILE => {}
            _ => return Err(chat_unavailable()),
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&journal.path)
            .map_err(|_| chat_unavailable())?;
        let mut reader = BufReader::new(&file);
        let mut line = Vec::new();
        let header_len = read_line(&mut reader, &mut line)?;
        if !line.ends_with(b"\n") {
            return Err(chat_unavailable());
        }
        let mut state = serde_json::from_slice::<Checkpoint>(&line)
            .map_err(|_| chat_unavailable())?
            .restore()?;
        journal.epoch = state.epoch.clone();
        journal.checkpoint_end = header_len;
        journal.end = header_len;
        loop {
            let len = read_line(&mut reader, &mut line)?;
            if len == 0 {
                break;
            }
            if !line.ends_with(b"\n") {
                // Acknowledged frames end with a newline.
                truncate(&file, journal.end)?;
                break;
            }
            if line.len() > MAX_BATCH {
                return Err(chat_unavailable());
            }
            let rows: Vec<JournalRow> =
                serde_json::from_slice(&line).map_err(|_| chat_unavailable())?;
            if rows.is_empty()
                || rows.len() > SHARED_CHAT_BATCH
                || !rows.iter().enumerate().all(|(offset, row)| {
                    state.cursor.checked_add(offset as u64 + 1) == Some(row.record.cursor)
                })
            {
                return Err(chat_unavailable());
            }
            state.apply(rows);
            journal.end += len;
        }
        Ok((journal, state))
    }

    pub(super) fn commit(&mut self, state: &FeedState, rows: &[JournalRow]) -> Result<()> {
        let line = json_line(rows)?;
        if line.len() > MAX_BATCH {
            return Err(chat_unavailable());
        }
        if self.epoch != state.epoch {
            return self.checkpoint(state, &line);
        }
        if self.end - self.checkpoint_end >= COMPACT_AFTER {
            self.checkpoint(state, &[])?;
        }
        if self.end + line.len() as u64 > MAX_FILE {
            return Err(chat_unavailable());
        }
        let mut file = OpenOptions::new()
            .append(true)
            .open(&self.path)
            .map_err(|_| chat_unavailable())?;
        if file.metadata().map_err(|_| chat_unavailable())?.len() != self.end {
            return Err(chat_unavailable());
        }
        if file
            .write_all(&line)
            .and_then(|_| file.sync_data())
            .is_err()
        {
            truncate(&file, self.end)?;
            return Err(chat_unavailable());
        }
        self.end += line.len() as u64;
        Ok(())
    }

    fn checkpoint(&mut self, state: &FeedState, first_batch: &[u8]) -> Result<()> {
        let mut line = json_line(&Checkpoint {
            version: VERSION,
            workspace: state.workspace.clone(),
            epoch: state.epoch.clone(),
            cursor: state.cursor,
            keys: state.order.clone(),
            records: state
                .records
                .iter()
                .map(|(record, _)| record.clone())
                .collect(),
        })?;
        let header_end = line.len() as u64;
        if header_end > MAX_FILE - COMPACT_AFTER {
            return Err(chat_unavailable());
        }
        line.extend_from_slice(first_batch);
        persist_bytes(&self.path, &line).map_err(|_| chat_unavailable())?;
        self.epoch.clone_from(&state.epoch);
        self.end = line.len() as u64;
        self.checkpoint_end = header_end;
        Ok(())
    }
}

fn json_line(value: &(impl Serialize + ?Sized)) -> Result<Vec<u8>> {
    let mut line = serde_json::to_vec(value).map_err(|_| chat_unavailable())?;
    line.push(b'\n');
    Ok(line)
}

fn read_line(reader: &mut impl BufRead, line: &mut Vec<u8>) -> Result<u64> {
    line.clear();
    reader
        .read_until(b'\n', line)
        .map(|size| size as u64)
        .map_err(|_| chat_unavailable())
}

fn truncate(file: &File, len: u64) -> Result<()> {
    file.set_len(len)
        .and_then(|_| file.sync_data())
        .map_err(|_| chat_unavailable())
}

fn private_file(metadata: &fs::Metadata) -> bool {
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o077 == 0
    }
    #[cfg(not(unix))]
    true
}
