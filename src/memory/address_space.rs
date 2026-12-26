use alloc::collections::vec_deque::VecDeque;
use thiserror::Error;
use x86_64::structures::paging::frame::PhysFrameRange;
use x86_64::structures::paging::page_table::PageTableEntry;
use x86_64::{PhysAddr, VirtAddr};
use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::structures::paging::mapper::MapToError;
use x86_64::structures::paging::page::PageRange;
use x86_64::structures::paging::{Mapper, OffsetPageTable, Page, PageSize, PageTable, PageTableFlags, PhysFrame, Translate};

use crate::common::traits::Indexable;
use crate::memory::deallocate_frame;

use super::vmm::VirtualMemoryManager;
use super::{FRAME_ALLOCATOR, FrameSize, HHDM_START, KERNEL_ADDRESS_SPACE, allocate_frame, hhdm_ptr};

pub const KERNEL_PAGE_RANGE: PageRange = page_range(HHDM_START, 0xffff_ffff_ffff_f000);
pub const USER_PAGE_RANGE: PageRange = page_range(0x1000, 0x7fff_ffff_f000);

const fn page_range(start: u64, end: u64) -> PageRange {
    unsafe {
        PageRange {
            start: Page::from_start_address_unchecked(VirtAddr::new(start)),
            end: Page::from_start_address_unchecked(VirtAddr::new(end)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum AddressSpaceError {
    #[error("out of physical memory")]
    OutOfMemory,
    #[error("no free virtual range of {pages} pages")]
    OutOfAddressSpace { pages: usize },
    #[error("{0:?} is outside the managed range")]
    RangeOutOfBounds(PageRange),
    #[error("{0:?} is already in use")]
    RangeInUse(PageRange),
    #[error("address {0:#x} isn't mapped")]
    NotMapped(VirtAddr),
}

#[derive(Debug)]
pub struct AddressSpace {
    l4_table_frame: PhysFrame,
    managed_range: PageRange,
    vmm: VirtualMemoryManager,
    mapper: OffsetPageTable<'static>,
    is_kernel: bool,
}

impl AddressSpace {
    pub fn new_user(managed_range: PageRange) -> Result<Self, AddressSpaceError> {
        if managed_range.start < USER_PAGE_RANGE.start || managed_range.end > USER_PAGE_RANGE.end {
            return Err(AddressSpaceError::RangeOutOfBounds(managed_range));
        }
        let vmm = VirtualMemoryManager::new([managed_range].into());
        let l4_table_frame = allocate_frame().ok_or(AddressSpaceError::OutOfMemory)?;
        let root_ptr = hhdm_ptr::<PageTable>(l4_table_frame.start_address());
        let root = unsafe {
            root_ptr.write(PageTable::new());
            &mut *root_ptr
        };
        {
            let kernel_guard = KERNEL_ADDRESS_SPACE.lock();
            let kernel_root = kernel_guard.as_ref().unwrap().root_page_table();
            for (entry, kernel_entry) in root.iter_mut().zip(kernel_root.iter()).skip(256) {
                *entry = kernel_entry.clone();
            }
        }
        let mapper = unsafe { OffsetPageTable::new(root, VirtAddr::new(HHDM_START)) };
        Ok(Self { l4_table_frame, managed_range, vmm, mapper, is_kernel: false })
    }

    pub(super) unsafe fn new_kernel(l4_table_frame: PhysFrame, free_ranges: VecDeque<PageRange>) -> Self {
        let root = unsafe { &mut *hhdm_ptr::<PageTable>(l4_table_frame.start_address()) };
        let mapper = unsafe { OffsetPageTable::new(root, VirtAddr::new(HHDM_START)) };
        let vmm = VirtualMemoryManager::new(free_ranges);
        Self { l4_table_frame, managed_range: KERNEL_PAGE_RANGE, vmm, mapper, is_kernel: true }
    }

    pub fn allocate(&mut self, pages: usize, flags: PageTableFlags) -> Result<PageRange, AddressSpaceError> {
        let range = self.vmm.allocate_range(pages).ok_or(AddressSpaceError::OutOfAddressSpace { pages })?;
        self.map_new_frames(range, flags).inspect_err(|_| self.vmm.free(range))?;
        Ok(range)
    }

    pub fn allocate_at(&mut self, range: PageRange, flags: PageTableFlags) -> Result<(), AddressSpaceError> {
        if !self.in_managed_range(range) { return Err(AddressSpaceError::RangeOutOfBounds(range)); }
        self.vmm.reserve(range).ok_or(AddressSpaceError::RangeInUse(range))?;
        self.map_new_frames(range, flags).inspect_err(|_| self.vmm.free(range))
    }

    pub fn allocate_stack(&mut self, pages: usize, flags: PageTableFlags) -> Result<VirtAddr, AddressSpaceError> {
        let range = self.vmm.allocate_range(pages + 1).ok_or(AddressSpaceError::OutOfAddressSpace { pages: pages + 1 })?;
        self.map_new_frames(Page::range(range.start.next(), range.end), flags)
            .inspect_err(|_| self.vmm.free(range))?;
        Ok(range.end.start_address())
    }

    // Only flushes the current core, so the address space must not be active on another one.
    pub fn deallocate(&mut self, range: PageRange) -> Result<(), AddressSpaceError> {
        assert!(!self.is_kernel(), "kernel pages need a TLB shootdown");
        if range.is_empty() { return Ok(()); }
        for page in range {
            if !self.is_mapped(page.start_address()) {
                return Err(AddressSpaceError::NotMapped(page.start_address()));
            }
        }
        for page in range {
            let frame = self.unmap_page(page);
            unsafe { deallocate_frame(frame); }
        }
        self.vmm.free(range);
        Ok(())
    }

    pub(super) fn identity_map_frame(&mut self, frame: PhysFrame, flags: PageTableFlags) -> Result<(), AddressSpaceError>{
        let mut fa_guard = FRAME_ALLOCATOR.lock();
        let fa = fa_guard.as_mut().expect("Frame allocator not init");
        Ok(unsafe { self.mapper.identity_map(frame, flags, fa).map_err(|e| match e {
            MapToError::FrameAllocationFailed => AddressSpaceError::OutOfMemory,
            MapToError::PageAlreadyMapped(_) => AddressSpaceError::RangeInUse({
                let page = Page::containing_address(VirtAddr::new(frame.start_address().as_u64()));
                Page::range(page, page.next())
            }),
            MapToError::ParentEntryHugePage => panic!("huge page in a 4KiB mapping"),
        })?.flush(); })
    }

    pub fn map_phys(&mut self, frames: PhysFrameRange, flags: PageTableFlags) -> Result<PageRange, AddressSpaceError> {
        assert!(self.is_kernel(), "map_phys() called on a user address space");
        let pages = frames.len() as usize;
        let range = self.vmm.allocate_range(pages).ok_or(AddressSpaceError::OutOfAddressSpace { pages })?;
        for (page, frame) in range.zip(frames) {
            if let Err(err) = self.map_frame(page, frame, flags) {
                for mapped_page in Page::range(range.start, page) {
                    self.unmap_page(mapped_page);
                }
                self.vmm.free(range);
                return Err(err);
            }
        }
        Ok(range)
    }

    fn map_new_frames(&mut self, range: PageRange, flags: PageTableFlags) -> Result<(), AddressSpaceError> {
        for page in range {
            if let Err(err) = self.map_new_frame(page, flags) {
                for mapped_page in Page::range(range.start, page) {
                    let frame = self.unmap_page(mapped_page);
                    unsafe { deallocate_frame(frame); }
                }
                return Err(err);
            }
        }
        Ok(())
    }

    fn map_new_frame(&mut self, page: Page, flags: PageTableFlags) -> Result<(), AddressSpaceError> {
        let frame = allocate_frame().ok_or(AddressSpaceError::OutOfMemory)?;
        if !self.is_kernel() {
            // Don't leak old memory contents to user space
            unsafe { hhdm_ptr::<u8>(frame.start_address()).write_bytes(0, FrameSize::SIZE as usize); }
        }
        self.map_frame(page, frame, flags).inspect_err(|_| unsafe { deallocate_frame(frame) })
    }

    fn map_frame(&mut self, page: Page, frame: PhysFrame, mut flags: PageTableFlags) -> Result<(), AddressSpaceError> {
        flags.set(PageTableFlags::GLOBAL, self.is_kernel());
        let mut fa_guard = FRAME_ALLOCATOR.lock();
        let fa = fa_guard.as_mut().expect("Frame allocator not init");
        match unsafe { self.mapper.map_to(page, frame, flags, fa) } {
            Ok(flush) => { flush.flush(); Ok(()) },
            Err(MapToError::FrameAllocationFailed) => Err(AddressSpaceError::OutOfMemory),
            Err(MapToError::PageAlreadyMapped(_)) => panic!("{:?} is free in the VMM but already mapped", page), // Assumes map_frame is only called with a VMM allocated page!
            Err(MapToError::ParentEntryHugePage) => panic!("huge page in a 4KiB mapping"),
        }
    }

    fn unmap_page(&mut self, page: Page) -> PhysFrame {
        let (frame, flush) = self.mapper.unmap(page).expect("Unmap failed");
        flush.flush();
        frame
    }

    pub fn write(&mut self, mut addr: VirtAddr, mut bytes: &[u8]) -> Result<(), AddressSpaceError> {
        while !bytes.is_empty() {
            let dst = hhdm_ptr::<u8>(self.translate(addr).ok_or(AddressSpaceError::NotMapped(addr))?);
            let (chunk, rest) = bytes.split_at(bytes.len().min(bytes_left_in_page(addr)));
            unsafe { core::ptr::copy_nonoverlapping(chunk.as_ptr(), dst, chunk.len()); }
            addr += chunk.len() as u64;
            bytes = rest;
        }
        Ok(())
    }

    pub fn read(&self, mut addr: VirtAddr, mut buf: &mut [u8]) -> Result<(), AddressSpaceError> {
        while !buf.is_empty() {
            let src = hhdm_ptr::<u8>(self.translate(addr).ok_or(AddressSpaceError::NotMapped(addr))?);
            let len = buf.len().min(bytes_left_in_page(addr));
            let (chunk, rest) = buf.split_at_mut(len);
            unsafe { core::ptr::copy_nonoverlapping(src, chunk.as_mut_ptr(), len); }
            addr += len as u64;
            buf = rest;
        }
        Ok(())
    }

    fn translate(&self, addr: VirtAddr) -> Option<PhysAddr> {
        let page = Page::containing_address(addr);
        if page < self.managed_range.start || page >= self.managed_range.end {
            return None;
        }
        self.mapper.translate_addr(addr)
    }

    pub fn is_kernel(&self) -> bool {
        self.is_kernel
    }

    pub fn is_mapped(&self, addr: VirtAddr) -> bool {
        self.translate(addr).is_some()
    }

    pub fn in_managed_range(&self, range: PageRange) -> bool {
        range.start >= self.managed_range.start && range.end <= self.managed_range.end
    }

    pub fn managed_range(&self) -> PageRange {
        self.managed_range
    }

    pub fn root_page_table(&self) -> &PageTable {
        self.mapper.level_4_table()
    }

    pub unsafe fn activate(&self) {
        unsafe { Cr3::write(self.l4_table_frame, Cr3Flags::empty()); }
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        debug_assert_ne!(Cr3::read().0, self.l4_table_frame, "dropping the active address space");
        let first = usize::from(self.managed_range.start.p4_index());
        let last = usize::from(self.managed_range.end.p4_index());
        for entry in self.root_page_table().iter().take(last + 1).skip(first) {
            unsafe { free_subtree(entry, 3); }
        }
        unsafe { deallocate_frame(self.l4_table_frame); }
    }
}

/// Frees the frame an entry points to and everything below it. Level 0 is a mapped page.
unsafe fn free_subtree(entry: &PageTableEntry, level: u8) {
    if entry.is_unused() {
        return;
    }
    let frame = entry.frame().expect("huge pages aren't supported");
    if level > 0 {
        let table = unsafe { &*hhdm_ptr::<PageTable>(frame.start_address()) };
        for child in table.iter() {
            unsafe { free_subtree(child, level - 1); }
        }
    }
    unsafe { deallocate_frame(frame); }
}

fn bytes_left_in_page(addr: VirtAddr) -> usize {
    (FrameSize::SIZE - (addr - addr.align_down(FrameSize::SIZE))) as usize
}
