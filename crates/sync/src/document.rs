//! One open text document. Only peers with the same initial content share a
//! Yrs history. A newly opened, untouched checkpoint may join a running history.
use crate::{EditPayload, LiveEdit};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{ops::Range, sync::{Arc, Mutex}};
use yrs::{
    Any, Assoc, Doc, GetString, IndexedSequence, Observable, Out, ReadTxn, StateVector,
    StickyIndex, Text, TextRef, Transact, UndoManager, Update, types::Delta,
    updates::{decoder::Decode, encoder::Encode},
};

pub const MAX_DOCUMENT_BYTES: usize = 32 * 1024 * 1024;
const CONTENT: &str = "content";
const SEED: u64 = 1;

#[cfg(test)]
mod tests;

/// Byte offsets in the displayed document, in selection direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchors {
    anchor: Vec<u8>,
    head: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Operation {
    /// State vectors request only missing operations, even following reconnection.
    Sync { vector: Vec<u8>, checkpoint: [u8; 32], pristine: bool },
    Update(Vec<u8>),
    /// The recipient opened an already saved version of this live session.
    Join { expected: [u8; 32], update: Vec<u8> },
    Cursor,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMessage {
    pub session: u64,
    pub cursor: Option<Anchors>,
    pub operation: Operation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replacement {
    pub range: Range<usize>,
    pub insert: String,
}

#[derive(Default)]
pub struct Received {
    pub edits: Vec<Replacement>,
    pub reply: Option<Operation>,
    pub cursor: Option<Anchors>,
    pub session: u64,
    pub joined: bool,
}

pub struct LiveDocument {
    doc: Doc,
    text: TextRef,
    undo: UndoManager,
    /// Yrs reports each transaction synchronously on commit.
    edits: Arc<Mutex<Vec<Replacement>>>,
    seed: [u8; 32],
    checkpoint: [u8; 32],
    pristine: bool,
    sequence: u64,
}

impl LiveDocument {
    pub fn new(initial: &str) -> Result<Self> {
        ensure!(initial.len() <= MAX_DOCUMENT_BYTES, "Live file exceeds 32 MiB");
        let seed = *blake3::hash(initial.as_bytes()).as_bytes();
        // Initial bytes have the same operation IDs on each machine. Actual
        // typing always uses a fresh per-open client ID, including after restart.
        let base = Doc::with_client_id(SEED);
        let text = base.get_or_insert_text(CONTENT);
        text.insert(&mut base.transact_mut(), 0, initial);
        let data = base.transact().encode_state_as_update_v1(&StateVector::default());
        Self::from_update(seed, seed, &data, true)
    }

    fn from_update(seed: [u8; 32], checkpoint: [u8; 32], data: &[u8], pristine: bool) -> Result<Self> {
        let doc = Doc::new();
        let text = doc.get_or_insert_text(CONTENT);
        doc.transact_mut().apply_update(Update::decode_v1(data)?)?;
        ensure!(text.len(&doc.transact()) as usize <= MAX_DOCUMENT_BYTES, "Live file exceeds 32 MiB");
        let mut undo = UndoManager::new();
        undo.expand_scope(&doc, &text);
        let edits = Arc::new(Mutex::new(Vec::new()));
        let captured = edits.clone();
        text.observe("edits", move |txn, event| {
            let mut index = 0;
            let mut edits = captured.lock().unwrap();
            for delta in event.delta(txn) {
                match delta {
                    Delta::Retain(n, _) => index += *n as usize,
                    Delta::Deleted(n) => edits.push(Replacement {
                        range: index..index + *n as usize,
                        insert: String::new(),
                    }),
                    Delta::Inserted(Out::Any(Any::String(s)), _) => {
                        edits.push(Replacement { range: index..index, insert: s.to_string() });
                        index += s.len();
                    }
                    Delta::Inserted(_, _) => {}
                }
            }
        });
        Ok(Self { doc, text, undo, edits, seed, checkpoint, pristine, sequence: 0 })
    }

    pub fn value(&self) -> String {
        self.text.get_string(&self.doc.transact())
    }

    pub fn saved(&mut self, hash: [u8; 32]) {
        self.checkpoint = hash;
    }

    pub fn anchors(&self, selection: Selection) -> Option<Anchors> {
        let txn = self.doc.transact();
        let at = |index: usize| {
            let n = u32::try_from(index).ok()?;
            if n > self.text.len(&txn) { return None; }
            self.text.sticky_index(&txn, n, Assoc::Before).map(|i| i.encode_v1())
        };
        Some(Anchors { anchor: at(selection.anchor)?, head: at(selection.head)? })
    }

    pub fn resolve(&self, anchors: &Anchors) -> Option<Selection> {
        let txn = self.doc.transact();
        let position = |bytes: &[u8]| {
            let index = StickyIndex::decode_v1(bytes).ok()?.get_offset(&txn)?.index;
            (index <= self.text.len(&txn)).then_some(index as usize)
        };
        Some(Selection { anchor: position(&anchors.anchor)?, head: position(&anchors.head)? })
    }

    pub fn sync(&self) -> Operation {
        Operation::Sync {
            vector: self.doc.transact().state_vector().encode_v1(),
            checkpoint: self.checkpoint,
            pristine: self.pristine,
        }
    }

    pub fn frame(&mut self, project: &str, path: &str, operation: Operation, selection: Selection) -> LiveEdit {
        self.sequence += 1;
        LiveEdit {
            project: project.to_owned(),
            path: path.to_owned(),
            revision: self.sequence,
            base_hash: self.seed,
            payload: EditPayload::Shared(SessionMessage {
                session: self.doc.client_id().get(),
                cursor: self.anchors(selection),
                operation,
            }),
        }
    }

    /// Apply the editor's ordered byte-range edits as a single local transaction.
    pub fn edit(&mut self, edits: &[Replacement]) -> Result<Operation> {
        let mut len = self.text.len(&self.doc.transact()) as usize;
        for edit in edits {
            ensure!(edit.range.start <= edit.range.end && edit.range.end <= len, "Editor changed during input");
            len = len - edit.range.len() + edit.insert.len();
            ensure!(len <= MAX_DOCUMENT_BYTES, "Live file exceeds 32 MiB");
        }
        let data = {
            let mut txn = self.doc.transact_mut();
            for edit in edits {
                let at = edit.range.start as u32;
                if !edit.range.is_empty() {
                    self.text.remove_range(&mut txn, at, edit.range.len() as u32);
                }
                if !edit.insert.is_empty() {
                    self.text.insert(&mut txn, at, &edit.insert);
                }
            }
            txn.encode_update_v1()
        };
        self.edits.lock().unwrap().clear();
        self.pristine = false;
        Ok(Operation::Update(data))
    }

    /// Undo tracks only local transactions. Receiving another author's edit
    /// never makes it the next thing Ctrl+Z removes.
    pub fn history(&mut self, redo: bool) -> Option<(Vec<Replacement>, Operation)> {
        let before = self.doc.transact().state_vector();
        let changed = if redo { self.undo.redo_blocking() } else { self.undo.undo_blocking() };
        if !changed { return None; }
        let delta = self.doc.transact().encode_diff_v1(&before);
        let edits = std::mem::take(&mut *self.edits.lock().unwrap());
        Some((edits, Operation::Update(delta)))
    }

    pub fn receive(&mut self, edit: &LiveEdit) -> Result<Received> {
        let EditPayload::Shared(message) = &edit.payload else {
            anyhow::bail!("This peer needs to update Duplex for live editing");
        };
        let mut received = Received { session: message.session, ..Default::default() };
        if self.seed != edit.base_hash {
            match &message.operation {
                Operation::Sync { checkpoint, pristine: true, .. } if *checkpoint == self.checkpoint => {
                    let update = self.doc.transact().encode_state_as_update_v1(&StateVector::default());
                    received.reply = Some(Operation::Join { expected: *checkpoint, update });
                }
                Operation::Join { expected, update } if self.pristine && *expected == self.checkpoint => {
                    let next = Self::from_update(edit.base_hash, *expected, update, false)?;
                    let old = self.value();
                    let new = next.value();
                    if old != new {
                        received.edits.push(Replacement { range: 0..old.len(), insert: new });
                    }
                    *self = next;
                    received.joined = true;
                    received.reply = Some(self.sync());
                    received.cursor = message.cursor.clone();
                }
                Operation::Sync { checkpoint, .. } if self.pristine && *checkpoint == self.checkpoint => {
                    received.reply = Some(self.sync());
                }
                Operation::Cursor => {}
                _ => anyhow::bail!("Different file versions. Sync the saved file before joining live edits."),
            }
            return Ok(received);
        }

        received.cursor = message.cursor.clone();
        match &message.operation {
            Operation::Sync { vector, .. } => {
                let vector = StateVector::decode_v1(vector)?;
                let update = self.doc.transact().encode_diff_v1(&vector);
                received.reply = Some(Operation::Update(update));
            }
            Operation::Update(bytes) => {
                let update = Update::decode_v1(bytes).context("Malformed live edit")?;
                self.doc.transact_mut_with("remote").apply_update(update)?;
                received.edits = std::mem::take(&mut *self.edits.lock().unwrap());
                self.pristine &= received.edits.is_empty();
                let pending = self.doc.transact().store().pending_update().is_some();
                if pending {
                    received.reply = Some(self.sync());
                }
            }
            Operation::Cursor | Operation::Join { .. } => {}
        }
        Ok(received)
    }
}
