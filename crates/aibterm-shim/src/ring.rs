//! Fixed-capacity, drop-oldest byte ring buffer with monotonic sequence tracking.

use std::collections::VecDeque;

/// Bounded byte ring buffer that evicts the oldest bytes on overflow so PTY
/// draining never blocks.
#[derive(Debug, Clone)]
pub struct RingBuffer {
    buf: VecDeque<u8>,
    capacity: usize,
    next_seq: u64,
    dropped_bytes: u64,
}

impl RingBuffer {
    /// Creates a new ring buffer capped at `capacity.max(1)` bytes.
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            buf: VecDeque::new(),
            capacity: cap,
            next_seq: 0,
            dropped_bytes: 0,
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Monotonic byte offset of the next byte to be pushed (total bytes pushed).
    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// Monotonic byte offset of the oldest byte currently retained.
    pub fn base_seq(&self) -> u64 {
        self.next_seq.saturating_sub(self.buf.len() as u64)
    }

    /// Total number of bytes evicted due to capacity overflow.
    pub fn dropped_bytes(&self) -> u64 {
        self.dropped_bytes
    }

    /// Appends `data`, evicting oldest bytes if needed.
    ///
    /// If `data.len() >= capacity`, only the trailing `capacity` bytes are kept
    /// and both existing contents and the skipped prefix of `data` are counted
    /// in `dropped_bytes`.
    pub fn push(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        if data.len() >= self.capacity {
            let skip = data.len() - self.capacity;
            let evicted = (self.buf.len() as u64).saturating_add(skip as u64);
            self.dropped_bytes = self.dropped_bytes.saturating_add(evicted);
            self.next_seq = self.next_seq.saturating_add(data.len() as u64);
            self.buf.clear();
            self.buf.extend(&data[skip..]);
            return;
        }

        let needed = (self.buf.len() + data.len()).saturating_sub(self.capacity);
        if needed > 0 {
            self.buf.drain(..needed);
            self.dropped_bytes = self.dropped_bytes.saturating_add(needed as u64);
        }
        self.buf.extend(data);
        self.next_seq = self.next_seq.saturating_add(data.len() as u64);
    }

    /// Reads unread bytes starting at `last_seq`.
    ///
    /// Returns `(start_seq, data, gap_bytes)`:
    /// - If `last_seq < base_seq`, returns `(base_seq, all_retained, base_seq - last_seq)`.
    /// - If `last_seq >= next_seq`, returns `(next_seq, vec![], 0)`.
    /// - Otherwise returns `(last_seq, bytes_from_last_seq, 0)`.
    pub fn read_since(&self, last_seq: u64) -> (u64, Vec<u8>, u64) {
        let base = self.base_seq();
        if last_seq >= self.next_seq {
            return (self.next_seq, Vec::new(), 0);
        }
        let (start_seq, gap) = if last_seq < base {
            (base, base - last_seq)
        } else {
            (last_seq, 0)
        };
        let offset = (start_seq - base) as usize;
        let mut out = Vec::with_capacity(self.buf.len().saturating_sub(offset));
        let (first, second) = self.buf.as_slices();
        if offset < first.len() {
            out.extend_from_slice(&first[offset..]);
            out.extend_from_slice(second);
        } else {
            let s_off = offset - first.len();
            out.extend_from_slice(&second[s_off..]);
        }
        (start_seq, out, gap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_wraparound_and_gap_tracking() {
        let mut r = RingBuffer::new(10);
        assert_eq!(r.base_seq(), 0);
        assert_eq!(r.next_seq(), 0);
        assert_eq!(r.dropped_bytes(), 0);
        assert_eq!(r.read_since(0), (0, Vec::new(), 0));

        r.push(b"abcdef");
        assert_eq!(r.len(), 6);
        assert_eq!(r.base_seq(), 0);
        assert_eq!(r.next_seq(), 6);
        assert_eq!(r.read_since(0), (0, b"abcdef".to_vec(), 0));
        assert_eq!(r.read_since(4), (4, b"ef".to_vec(), 0));
        assert_eq!(r.read_since(6), (6, Vec::new(), 0));
        assert_eq!(r.read_since(99), (6, Vec::new(), 0));

        // Wrap around by 2 bytes.
        r.push(b"ghijkl");
        assert_eq!(r.len(), 10);
        assert_eq!(r.base_seq(), 2);
        assert_eq!(r.next_seq(), 12);
        assert_eq!(r.dropped_bytes(), 2);
        assert_eq!(r.read_since(0), (2, b"cdefghijkl".to_vec(), 2));
        assert_eq!(r.read_since(2), (2, b"cdefghijkl".to_vec(), 0));
        assert_eq!(r.read_since(5), (5, b"fghijkl".to_vec(), 0));

        // Oversized single push (> capacity).
        r.push(b"0123456789ABCDE");
        assert_eq!(r.len(), 10);
        assert_eq!(r.base_seq(), 17);
        assert_eq!(r.next_seq(), 27);
        assert_eq!(r.dropped_bytes(), 17);
        assert_eq!(r.read_since(10), (17, b"56789ABCDE".to_vec(), 7));
        assert_eq!(r.read_since(20), (20, b"89ABCDE".to_vec(), 0));

        // Exact capacity push.
        r.push(b"ZZZZZZZZZZ");
        assert_eq!(r.len(), 10);
        assert_eq!(r.base_seq(), 27);
        assert_eq!(r.next_seq(), 37);
        assert_eq!(r.dropped_bytes(), 27);
        assert_eq!(r.read_since(27), (27, b"ZZZZZZZZZZ".to_vec(), 0));

        // Zero capacity clamps to 1.
        let mut tiny = RingBuffer::new(0);
        assert_eq!(tiny.capacity(), 1);
        tiny.push(b"xy");
        assert_eq!(tiny.read_since(0), (1, b"y".to_vec(), 1));
    }
}
