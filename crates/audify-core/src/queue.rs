use crate::{QueueEntry, Track};

/// An ordered queue whose entries have identity independent of the underlying track.
/// This prevents duplicate tracks from becoming ambiguous during edits and playback.
#[derive(Clone, Debug, Default)]
pub struct PlaybackQueue {
    entries: Vec<QueueEntry>,
    current_index: Option<usize>,
    next_occurrence_id: u64,
}

impl PlaybackQueue {
    pub fn entries(&self) -> &[QueueEntry] {
        &self.entries
    }

    pub fn next_entry(&self) -> Option<&QueueEntry> {
        match self.current_index {
            Some(index) => self.entries.get(index + 1),
            None => self.entries.first(),
        }
    }

    pub fn current(&self) -> Option<&QueueEntry> {
        self.current_index.and_then(|index| self.entries.get(index))
    }

    pub fn append(&mut self, track: Track) -> u64 {
        let occurrence_id = self.allocate_occurrence_id();
        self.entries.push(QueueEntry {
            occurrence_id,
            track,
        });
        occurrence_id
    }

    /// Inserts immediately after the current item, or at the front if nothing is selected.
    pub fn insert_next(&mut self, track: Track) -> u64 {
        let occurrence_id = self.allocate_occurrence_id();
        let index = self.current_index.map_or(0, |current| current + 1);
        self.entries.insert(
            index,
            QueueEntry {
                occurrence_id,
                track,
            },
        );
        occurrence_id
    }

    pub fn select(&mut self, occurrence_id: u64) -> bool {
        let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.occurrence_id == occurrence_id)
        else {
            return false;
        };
        self.current_index = Some(index);
        true
    }

    /// Advances to the next entry. With no current entry, selects the queue's first item.
    pub fn advance(&mut self) -> Option<&QueueEntry> {
        let next_index = match self.current_index {
            Some(index) if index + 1 < self.entries.len() => index + 1,
            Some(_) => return None,
            None if !self.entries.is_empty() => 0,
            None => return None,
        };
        self.current_index = Some(next_index);
        self.current()
    }

    /// Removes by queue occurrence, not by track ID. Removing the current entry clears selection.
    pub fn remove(&mut self, occurrence_id: u64) -> Option<QueueEntry> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.occurrence_id == occurrence_id)?;
        let removed = self.entries.remove(index);
        self.current_index = match self.current_index {
            Some(current) if current == index => None,
            Some(current) if current > index => Some(current - 1),
            other => other,
        };
        Some(removed)
    }

    fn allocate_occurrence_id(&mut self) -> u64 {
        self.next_occurrence_id = self.next_occurrence_id.saturating_add(1);
        self.next_occurrence_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TrackId;

    fn track(id: &str, title: &str) -> Track {
        Track {
            id: TrackId(id.into()),
            title: title.into(),
            artist: "Test Artist".into(),
            album: None,
            duration_ms: None,
        }
    }

    #[test]
    fn duplicate_tracks_receive_distinct_occurrence_ids() {
        let mut queue = PlaybackQueue::default();
        let first = queue.append(track("provider:one", "One"));
        let second = queue.append(track("provider:one", "One"));
        assert_ne!(first, second);
        assert_eq!(queue.entries().len(), 2);
    }

    #[test]
    fn insert_next_places_item_after_current() {
        let mut queue = PlaybackQueue::default();
        let first = queue.append(track("a", "A"));
        let last = queue.append(track("c", "C"));
        assert!(queue.select(first));
        let inserted = queue.insert_next(track("b", "B"));

        assert_eq!(
            queue
                .entries()
                .iter()
                .map(|e| e.occurrence_id)
                .collect::<Vec<_>>(),
            vec![first, inserted, last]
        );
        assert_eq!(
            queue.current().map(|entry| entry.occurrence_id),
            Some(first)
        );
    }

    #[test]
    fn removing_an_item_before_current_preserves_current_identity() {
        let mut queue = PlaybackQueue::default();
        let first = queue.append(track("a", "A"));
        let second = queue.append(track("b", "B"));
        assert!(queue.select(second));
        assert!(queue.remove(first).is_some());
        assert_eq!(
            queue.current().map(|entry| entry.occurrence_id),
            Some(second)
        );
    }

    #[test]
    fn advance_selects_first_then_next_and_stops_at_end() {
        let mut queue = PlaybackQueue::default();
        let first = queue.append(track("a", "A"));
        let second = queue.append(track("b", "B"));
        assert_eq!(
            queue.advance().map(|entry| entry.occurrence_id),
            Some(first)
        );
        assert_eq!(
            queue.advance().map(|entry| entry.occurrence_id),
            Some(second)
        );
        assert!(queue.advance().is_none());
    }
}
