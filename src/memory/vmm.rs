use crate::common::traits::Indexable;
use alloc::collections::VecDeque;
use x86_64::structures::paging::page::{Page, PageRange};

#[derive(Debug)]
pub struct VirtualMemoryManager {
    free_ranges: VecDeque<PageRange>,
}

impl VirtualMemoryManager {
    pub fn new(free_ranges: VecDeque<PageRange>) -> Self {
        Self { free_ranges }
    }

    pub fn allocate_range(&mut self, size: usize) -> Option<PageRange> {
        let index = self
            .free_ranges
            .iter()
            .position(|range| range.len() >= size as u64)?;
        let range = &mut self.free_ranges[index];
        let prev = range.start;
        range.start = prev.next_nth(size);
        if range.is_empty() {
            self.free_ranges.remove(index);
        }
        Some(Page::range(prev, prev.next_nth(size)))
    }

    pub fn free(&mut self, range: PageRange) {
        assert!(!range.is_empty(), "Trying to free empty page range!");
        let next = self.free_ranges.partition_point(|free| free.start < range.start);
        let touches_prev = next > 0 && {
            let prev_range = self.free_ranges[next - 1];
            assert!(prev_range.end <= range.start, "Trying to free a page range that was already (partially) free!");
            prev_range.end == range.start
        };
        let touches_next = self.free_ranges.get(next).is_some_and(|next_range| {
            assert!(range.end <= next_range.start, "Trying to free a page range that was already (partially) free!");
            range.end == next_range.start
        });
        match (touches_prev, touches_next) {
            (true, true) => {
                self.free_ranges[next - 1].end = self.free_ranges[next].end;
                self.free_ranges.remove(next);
            },
            (true, false) => self.free_ranges[next - 1].end = range.end,
            (false, true) => self.free_ranges[next].start = range.start,
            (false, false) => self.free_ranges.insert(next, range),
        }
    }

    pub fn reserve(&mut self, range: PageRange) -> Option<()> {
        if range.is_empty() {
            return None;
        }
        let index = self
            .free_ranges
            .iter()
            .position(|free| free.start <= range.start && range.end <= free.end)?;
        let free = self.free_ranges[index];
        let before = Page::range(free.start, range.start);
        let after = Page::range(range.end, free.end);
        match (before.is_empty(), after.is_empty()) {
            (true, true) => { self.free_ranges.remove(index); },
            (true, false) => self.free_ranges[index] = after,
            (false, true) => self.free_ranges[index] = before,
            (false, false) => {
                self.free_ranges[index] = before;
                self.free_ranges.insert(index + 1, after);
            },
        }
        Some(())
    }
}
