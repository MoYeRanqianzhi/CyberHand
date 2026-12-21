//! The journal is authoritative. A running editor can additionally reuse
//! complete native tool turns, whose arguments, results and provider
//! continuation blocks are deliberately absent from the durable receipts.
use super::{Client, History, Host, Session};
use anyhow::Result;
use cyberhand_model_api::{Exchange, Tool};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

/// Share one bounded, process-local prefix between successive requests in
/// the same editor. It owns no control channels, device handles or recordings.
/// Drop or replace it when the user switches conversations.
#[derive(Clone, Default)]
pub struct Conversation(Arc<Mutex<Option<Prefix>>>);

#[derive(Default)]
pub(super) struct Prefix {
    scope: [u8; 32],
    journal: [u8; 32],
    turns: BTreeMap<u64, Exchange>,
    bytes: usize,
}

impl Prefix {
    // Count both the serialized text and a per-turn allowance. A long
    // series of tiny notifications must still have a finite bound.
    const LIMIT: usize = 8 << 20;

    // Offsets alone cannot identify a receipt after an equal-length edit
    // or a restored backup. Hash the already projected records, including
    // the checkpoint and voice checksums. This needs no extra file reads.
    pub(super) fn journal(log: &Session) -> [u8; 32] {
        let mut hash = Sha256::new();
        serde_json::to_writer(
            &mut hash,
            &(
                log.next_id(),
                log.archived_goal(),
                &log.compaction,
                &log.history,
            ),
        )
        .expect("journal entries contain only JSON values");
        hash.finalize().into()
    }

    fn size(turn: &Exchange) -> usize {
        turn.byte_len() + 256 + 128 * turn.output_count()
    }

    pub(super) fn remember(&mut self, id: u64, turn: &Exchange) {
        let size = Self::size(turn);
        // Preserve the oldest prefix when space runs out. The journal
        // can still reconstruct a sanitized record for any later gap.
        if self.bytes + size <= Self::LIMIT {
            self.turns.insert(id, turn.clone());
            self.bytes += size;
        }
    }

    pub(super) fn compact(&mut self, first: u64) {
        self.turns.retain(|&id, turn| {
            if id >= first {
                return true;
            }
            self.bytes -= Self::size(turn);
            false
        });
    }
}

impl Conversation {
    // Between requests the same journal lease protects the projection.
    // Keep native turns only if they describe the exact previous state.
    pub(super) fn compacted(&self, previous: [u8; 32], log: &Session, first: u64) {
        if let Some(prefix) = self.0.lock().unwrap().as_mut()
            && prefix.journal == previous
        {
            prefix.compact(first);
            prefix.journal = Prefix::journal(log);
        }
    }

    // Bind the volatile continuation to the exact session, model route,
    // account and prompt. Neither credentials nor the digest go to disk.
    // A process writing the journal between requests invalidates this copy.
    fn begin(&self, scope: [u8; 32], log: &Session, history: &mut History) -> Prefix {
        let saved = self.0.lock().unwrap().take();
        let prefix = saved
            .filter(|p| p.scope == scope && p.journal == Prefix::journal(log))
            .unwrap_or_else(|| Prefix {
                scope,
                ..Prefix::default()
            });
        for record in &mut history.records {
            record.replay = prefix.turns.get(&record.id).cloned();
        }
        prefix
    }
}

impl Host {
    pub(super) fn resume_prefix(
        &mut self,
        client: &Client,
        instructions: &str,
        tools: &[Tool],
        history: &mut History,
    ) -> Result<()> {
        let Some(shared) = self
            .interaction
            .as_ref()
            .and_then(|ui| ui.conversation.as_ref())
        else {
            return Ok(());
        };
        let mut hash = Sha256::new();
        serde_json::to_writer(
            &mut hash,
            &(
                self.log.log_path().as_os_str().as_encoded_bytes(),
                &self.profile,
                client.api(),
                client.model(),
                client.endpoint().as_str(),
                client.effort(),
                self.env.native_search(&self.profile),
                instructions,
                tools,
            ),
        )?;
        for (name, value) in &client.headers(&self.log.id)? {
            hash.update(name.as_str().as_bytes());
            hash.update([0]);
            hash.update(value.as_bytes());
            hash.update([0]);
        }
        self.prefix = Some(shared.begin(hash.finalize().into(), &self.log, history));
        Ok(())
    }

    // Save only after the terminal event, including any interruption and
    // job cleanup receipts. Never hold a mutex while awaiting a tool.
    pub(super) fn publish_prefix(&mut self) {
        if let Some(mut prefix) = self.prefix.take()
            && let Some(shared) = self
                .interaction
                .as_ref()
                .and_then(|ui| ui.conversation.as_ref())
        {
            prefix.journal = Prefix::journal(&self.log);
            *shared.0.lock().unwrap() = Some(prefix);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_turns_keep_the_oldest_prefix_and_free_archived_space() -> Result<()> {
        let mut prefix = Prefix::default();
        // Sharing the same immutable allocation here makes the limit
        // deterministic without allocating a full conversation in a test.
        let exchange = Exchange::new(Default::default(), String::new(), vec!["x".repeat(65536)])?;
        let size = Prefix::size(&exchange);
        let capacity = Prefix::LIMIT / size;
        for n in 0..=capacity {
            prefix.remember(n as u64, &exchange);
        }
        assert_eq!(prefix.bytes, size * capacity);
        assert_eq!(prefix.turns.len(), capacity);
        assert!(prefix.turns.contains_key(&0));
        assert!(!prefix.turns.contains_key(&(capacity as u64)));
        prefix.compact(2);
        assert_eq!(prefix.bytes, size * (capacity - 2));
        assert!(!prefix.turns.contains_key(&1));
        assert!(prefix.turns.contains_key(&2));
        prefix.remember(capacity as u64 + 1, &exchange);
        assert_eq!(prefix.bytes, size * (capacity - 1));
        prefix.compact(u64::MAX);
        assert!(prefix.turns.is_empty());
        assert_eq!(prefix.bytes, 0);
        Ok(())
    }
}
