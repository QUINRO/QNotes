//! Single background writer.
//!
//! The interface thread never touches the disk: it hands page and document snapshots to this thread, which
//! owns the only write connection. Work that piles up is merged (the newest snapshot of a page wins) and
//! committed in one transaction. Every submission gets a generation number; [`Writer::flush`] is a barrier
//! that returns only after everything submitted before it is durable, and reports the first error since the
//! last flush. There is no "discard" path and no fallback direct write, so a close or quit can never race a
//! half-finished save.

use crate::{
    Result, Store,
    error::Error,
    store::{delete_doc_tx, write_doc_tx, write_kv_tx, write_page_tx},
};
use qn_core::model::{Document, Page};
use serde_json::Value;
use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread::JoinHandle,
};

enum Cmd {
    Page { doc: String, ord: usize, page: Page, generation: u64 },
    Doc { doc: Box<Document>, ord: usize, generation: u64 },
    DeleteDoc { id: String, generation: u64 },
    Kv { key: String, value: Value, generation: u64 },
    Barrier { ack: Sender<Option<String>> },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Page(String, String),
    Doc(String),
    Delete(String),
    Kv(String),
}

impl Cmd {
    fn key(&self) -> Option<Key> {
        Some(match self {
            Self::Page { doc, page, .. } => Key::Page(doc.clone(), page.id.clone()),
            Self::Doc { doc, .. } => Key::Doc(doc.id.clone()),
            Self::DeleteDoc { id, .. } => Key::Delete(id.clone()),
            Self::Kv { key, .. } => Key::Kv(key.clone()),
            Self::Barrier { .. } => return None,
        })
    }

    fn generation(&self) -> u64 {
        match self {
            Self::Page { generation, .. }
            | Self::Doc { generation, .. }
            | Self::DeleteDoc { generation, .. }
            | Self::Kv { generation, .. } => *generation,
            Self::Barrier { .. } => 0,
        }
    }
}

#[derive(Debug)]
pub struct Completion {
    /// Highest generation committed (or failed) by this batch.
    pub generation: u64,
    pub result: std::result::Result<(), String>,
}

pub struct Writer {
    sender: Option<Sender<Cmd>>,
    completions: Receiver<Completion>,
    worker: Option<JoinHandle<()>>,
    generation: Arc<AtomicU64>,
}

impl Writer {
    pub fn spawn(mut store: Store) -> Self {
        let (sender, receiver) = channel::<Cmd>();
        let (report, completions) = channel();
        let worker = std::thread::Builder::new()
            .name("qn-store-writer".into())
            .spawn(move || {
                let mut last_error: Option<String> = None;
                while let Ok(first) = receiver.recv() {
                    let mut batch = vec![first];
                    while let Ok(next) = receiver.try_recv() {
                        batch.push(next);
                    }
                    let mut segment = Vec::new();
                    for cmd in batch {
                        match cmd {
                            Cmd::Barrier { ack } => {
                                run_segment(&mut store, std::mem::take(&mut segment), &report, &mut last_error);
                                let _ = ack.send(last_error.take());
                            }
                            other => segment.push(other),
                        }
                    }
                    run_segment(&mut store, segment, &report, &mut last_error);
                }
            })
            .expect("spawn the writer thread");
        Self { sender: Some(sender), completions, worker: Some(worker), generation: Arc::new(AtomicU64::new(0)) }
    }

    fn next(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn send(&self, cmd: Cmd) -> Result<()> {
        self.sender.as_ref().ok_or(Error::Closed)?.send(cmd).map_err(|_| Error::Closed)
    }

    /// Queues one page. Returns the generation number of this submission.
    pub fn save_page(&self, doc_id: &str, ord: usize, page: Page) -> Result<u64> {
        let generation = self.next();
        self.send(Cmd::Page { doc: doc_id.to_owned(), ord, page, generation })?;
        Ok(generation)
    }

    pub fn save_doc(&self, doc: Document, ord: usize) -> Result<u64> {
        let generation = self.next();
        self.send(Cmd::Doc { doc: Box::new(doc), ord, generation })?;
        Ok(generation)
    }

    pub fn delete_doc(&self, id: &str) -> Result<u64> {
        let generation = self.next();
        self.send(Cmd::DeleteDoc { id: id.to_owned(), generation })?;
        Ok(generation)
    }

    pub fn set_kv(&self, key: &str, value: Value) -> Result<u64> {
        let generation = self.next();
        self.send(Cmd::Kv { key: key.to_owned(), value, generation })?;
        Ok(generation)
    }

    /// Barrier: returns after everything submitted so far is committed. `Err` carries the first failure since
    /// the previous flush.
    pub fn flush(&self) -> Result<()> {
        let (ack, wait) = channel();
        self.send(Cmd::Barrier { ack })?;
        match wait.recv().map_err(|_| Error::Closed)? {
            None => Ok(()),
            Some(message) => Err(Error::Corrupt(message)),
        }
    }

    /// Non-blocking: the next finished batch, if any.
    pub fn poll(&self) -> Option<Completion> {
        self.completions.try_recv().ok()
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run_segment(store: &mut Store, segment: Vec<Cmd>, report: &Sender<Completion>, last_error: &mut Option<String>) {
    if segment.is_empty() {
        return;
    }
    let generation = segment.iter().map(Cmd::generation).max().unwrap_or(0);
    // Keep only the newest command per key, preserving order.
    let mut seen = HashSet::new();
    let mut keep: Vec<Cmd> = segment
        .into_iter()
        .rev()
        .filter(|cmd| cmd.key().is_none_or(|key| seen.insert(key)))
        .collect();
    keep.reverse();
    let result = store.batch(|c| {
        for cmd in &keep {
            match cmd {
                Cmd::Page { doc, ord, page, .. } => write_page_tx(c, doc, *ord, page)?,
                Cmd::Doc { doc, ord, .. } => write_doc_tx(c, doc, *ord)?,
                Cmd::DeleteDoc { id, .. } => delete_doc_tx(c, id)?,
                Cmd::Kv { key, value, .. } => write_kv_tx(c, key, value)?,
                Cmd::Barrier { .. } => {}
            }
        }
        Ok(())
    });
    let result = result.map_err(|e| e.to_string());
    if let Err(message) = &result {
        last_error.get_or_insert_with(|| message.clone());
    }
    let _ = report.send(Completion { generation, result });
}
