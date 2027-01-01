//! Which conversations the semantic index covers (fork).
//!
//! The embedding cache holds a limited number of passages. Of a larger
//! history the index covers the newest conversations, whole ones, whose
//! passages fit [`CacheLimits::corpus`]; the older ones are embedded neither
//! in the background nor by a search of the list. The set follows from the
//! conversations alone, not from what is cached, so every start chooses the
//! same one, and a new conversation displaces the oldest.
//!
//! The passages of the set are *protected* in the cache
//! ([`EmbeddingCache::protect`]): what other searches embed (the tool output
//! of one conversation) evicts only its own kind, and has the rest of the
//! cache for that.
//!
//! [`CacheLimits::corpus`]: crate::semantic::types::CacheLimits::corpus
//! [`EmbeddingCache::protect`]: crate::semantic::types::EmbeddingCache::protect

use crate::agent::service::agent_route_semantic_conversation;
use crate::history::Conversation;
use crate::semantic::cache::embedding_cache_key;
use crate::semantic::chunk::build_chunks_with_sources;
use crate::semantic::matrix::EmbeddingKey;
use crate::semantic::types::{ChunkConfig, SemanticChunkSource};
use std::borrow::Borrow;
use std::collections::HashSet;
use std::sync::Arc;

/// See the module documentation.
pub struct Coverage {
    /// By index in the conversations it was made of.
    covered: Vec<bool>,
    /// The covered passages, dialogue and overviews.
    pub keys: Arc<HashSet<EmbeddingKey>>,
    /// Conversations with dialogue that are not covered.
    pub uncovered: usize,
}

impl Coverage {
    /// What an index of at most `limit` distinct passages covers of
    /// `conversations`, the whole history in any order. The text of the
    /// conversations after the last one that fits is not read.
    pub fn of<C: Borrow<Conversation>>(conversations: &[C], limit: usize) -> Self {
        let mut newest_first: Vec<usize> = (0..conversations.len())
            .filter(|&index| !conversations[index].borrow().semantic_turns.is_empty())
            .collect();
        newest_first.sort_by(|&a, &b| {
            let (a, b) = (conversations[a].borrow(), conversations[b].borrow());
            b.timestamp
                .cmp(&a.timestamp)
                .then_with(|| a.path.cmp(&b.path))
        });
        let mut covered = vec![false; conversations.len()];
        let mut keys = HashSet::new();
        let mut uncovered = 0;
        let mut full = false;
        for index in newest_first {
            if full {
                uncovered += 1;
                continue;
            }
            let mut own = passage_keys(conversations[index].borrow());
            let size = own.len();
            own.retain(|key| !keys.contains(key));
            if keys.len() + own.len() > limit {
                uncovered += 1;
                // One that would not even fit alone leaves the room to others.
                full = size <= limit;
                continue;
            }
            covered[index] = true;
            keys.extend(own);
        }
        Self {
            covered,
            keys: Arc::new(keys),
            uncovered,
        }
    }

    /// Whether the conversation at `index` is covered.
    pub fn covers(&self, index: usize) -> bool {
        self.covered.get(index).copied().unwrap_or(false)
    }
}

/// The distinct passages the index has of a conversation.
fn passage_keys(conversation: &Conversation) -> HashSet<EmbeddingKey> {
    let route = agent_route_semantic_conversation(conversation);
    let sources = std::iter::once((0, SemanticChunkSource::VisibleDialogue, conversation)).chain(
        route
            .as_ref()
            .map(|route| (0, SemanticChunkSource::AgentRoute, route)),
    );
    build_chunks_with_sources(sources, ChunkConfig::default())
        .iter()
        .map(|chunk| embedding_cache_key(&chunk.text))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::test_fixtures::SemanticConversationFixture;
    use chrono::{Duration, Local};

    /// `texts` are passages of their own (long enough not to be joined).
    fn conversation(age: i64, texts: &[&str]) -> Conversation {
        let turns = texts
            .iter()
            .map(|text| format!("{text} {}", "x".repeat(2_000)));
        let mut conversation =
            SemanticConversationFixture::new(format!("/p/{age}.jsonl"), turns).build();
        conversation.timestamp = Local::now() - Duration::hours(age);
        conversation.semantic_route_text = "the same overview".into();
        conversation
    }

    fn covered(conversations: &[Conversation], limit: usize) -> (Vec<usize>, usize) {
        let coverage = Coverage::of(conversations, limit);
        assert!(coverage.keys.len() <= limit);
        let indices = (0..conversations.len()).filter(|&index| coverage.covers(index));
        (indices.collect(), coverage.uncovered)
    }

    #[test]
    fn the_newest_whole_conversations_are_covered_in_any_order() {
        let history = [
            conversation(3, &["d"]),
            conversation(0, &["a", "b"]),
            conversation(2, &["c", "c2", "c3"]),
            conversation(1, &["a"]),
            conversation(9, &[]),
        ];
        // a, b and the overview they share; the one with "a" again adds none.
        assert_eq!(covered(&history, 3), (vec![1, 3], 2));
        // The next one does not fit whole, and the older one does not take
        // its place.
        assert_eq!(covered(&history, 5), (vec![1, 3], 2));
        assert_eq!(covered(&history, 6), (vec![1, 2, 3], 1));
        assert_eq!(covered(&history, 7), (vec![0, 1, 2, 3], 0));
    }

    #[test]
    fn a_conversation_larger_than_the_index_does_not_keep_the_others_out() {
        let history = [
            conversation(0, &["1", "2", "3", "4"]),
            conversation(1, &["a"]),
        ];
        assert_eq!(covered(&history, 3), (vec![1], 1));
    }
}
