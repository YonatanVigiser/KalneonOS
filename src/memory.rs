pub mod heap;
pub mod map;
pub mod frame_allocator;
pub mod vmm;
pub mod paging;
pub mod address_space;

use map::MemoryMap;
use x86_64::structures::paging::FrameDeallocator;
use x86_64::structures::paging::{
    FrameAllocator, Page, PageSize, PageTableFlags, PhysFrame, Size1GiB,
    Size4KiB, frame::PhysFrameRange, page::PageRange,
};
use x86_64::{PhysAddr, VirtAddr};
pub type FrameSize = Size4KiB;

const HHDM_START: u64 = 0xffff_8000_0000_0000;

unsafe extern "C" {
    static __phys_start: u8;
    static __phys_end: u8;

    static __text_start: u8;
    static __text_end: u8;
    static __rodata_start: u8;
    static __rodata_end: u8;

    static __data_start: u8;
    static __data_end: u8;

    static mut __bss_start: u8;
    static __bss_end: u8;

    static __bsp_stack_buttom: u8;
    static __bsp_stack_top: u8;

    static __vma_start: u8;
    static __vma_end: u8;
}

fn kernel_phys_range() -> PhysFrameRange {
    let start_addr = &raw const __phys_start as u64;
    let end_addr = &raw const __phys_end as u64;
    PhysFrame::range(
        PhysFrame::containing_address(PhysAddr::new(start_addr)),
        PhysFrame::containing_address(PhysAddr::new(end_addr)),
    )
}

fn kernel_range() -> PageRange<FrameSize> {
    let start_addr = &raw const __vma_start as u64;
    let end_addr = &raw const __vma_end as u64;
    Page::range(
        Page::from_start_address(VirtAddr::new(start_addr)).unwrap(),
        Page::containing_address(VirtAddr::new(end_addr - 1)).next(),
    )
}

fn kernel_code_range() -> PageRange<FrameSize> {
    let start_addr = &raw const __text_start as u64;
    let end_addr = &raw const __text_end as u64;
    Page::range(
        Page::from_start_address(VirtAddr::new(start_addr)).unwrap(),
        Page::containing_address(VirtAddr::new(end_addr - 1)).next(),
    )
}

fn kernel_rodata_range() -> PageRange<FrameSize> {
    let start_addr = &raw const __rodata_start as u64;
    let end_addr = &raw const __rodata_end as u64;
    Page::range(
        Page::from_start_address(VirtAddr::new(start_addr)).unwrap(),
        Page::containing_address(VirtAddr::new(end_addr - 1)).next(),
    )
}

fn kernel_data_range() -> PageRange<FrameSize> {
    let start_addr = &raw const __data_start as u64;
    let end_addr = &raw const __data_end as u64;
    Page::range(
        Page::from_start_address(VirtAddr::new(start_addr)).unwrap(),
        Page::containing_address(VirtAddr::new(end_addr - 1)).next(),
    )
}

fn kernel_bss_range() -> PageRange<FrameSize> {
    let start_addr = &raw const __bss_start as u64;
    let end_addr = &raw const __bss_end as u64;
    Page::range(
        Page::from_start_address(VirtAddr::new(start_addr)).unwrap(),
        Page::containing_address(VirtAddr::new(end_addr - 1)).next(),
    )
}

/// Returns the byte offset between VMA and frame_allocator addresses for kernel sections.
fn vma_phys_offset() -> u64 {
    &raw const __vma_start as u64
}

pub fn bsp_stack_range() -> PageRange<FrameSize> {
    let start_addr = &raw const __bsp_stack_buttom as u64;
    let end_addr = &raw const __bsp_stack_top as u64;
    Page::range(
        Page::from_start_address(VirtAddr::new(start_addr)).unwrap(),
        Page::containing_address(VirtAddr::new(end_addr - 1)).next(),
    )
}

fn hhdm_range(mmap: &MemoryMap) -> PageRange {
    let max_phys_frame = mmap.entires().last().unwrap().range.end.start_address();
    let max_phys_aligned = max_phys_frame.as_u64().next_multiple_of(Size1GiB::SIZE);
    let virt_end_addr = VirtAddr::new(max_phys_aligned + HHDM_START);
    Page::range(
        Page::from_start_address(VirtAddr::new(HHDM_START)).unwrap(),
        Page::containing_address(virt_end_addr),
    )
}

pub fn map_frame(frame: PhysFrame, flags: PageTableFlags) -> Result<Page, AddressSpaceError> {
    map_phys_range(PhysFrame::range(frame, frame.next()), flags).map(|p| p.start)
}

pub fn map_phys_range(frames: PhysFrameRange, flags: PageTableFlags) -> Result<PageRange, AddressSpaceError> {
    KERNEL_ADDRESS_SPACE.lock().as_mut().expect("Memory not init").map_phys(frames, flags)
}

pub fn identity_map_frame(frame: PhysFrame, flags: PageTableFlags) -> Result<(), AddressSpaceError> {
    KERNEL_ADDRESS_SPACE.lock().as_mut().expect("Memory not init").identity_map_frame(frame, flags)
}

pub const MMIO_FLAGS: PageTableFlags = PageTableFlags::PRESENT
    .union(PageTableFlags::GLOBAL)
    .union(PageTableFlags::WRITABLE)
    .union(PageTableFlags::NO_EXECUTE)
    .union(PageTableFlags::NO_CACHE)
    .union(PageTableFlags::WRITE_THROUGH);

pub fn map_mmio_range(mmio_frames: PhysFrameRange) -> Result<PageRange, AddressSpaceError> {
    map_phys_range(mmio_frames, MMIO_FLAGS)
}

pub fn map_ptr(ptr: usize, size: usize, flags: PageTableFlags) -> Result<usize, AddressSpaceError> {
    let ptr = ptr as u64;
    let size = size as u64;
    let offset = ptr % FrameSize::SIZE;
    let phys_start_frame = PhysFrame::containing_address(PhysAddr::new(ptr));
    let phys_end_frame = PhysFrame::containing_address(PhysAddr::new(ptr + size - 1));
    let range = PhysFrame::range(phys_start_frame, phys_end_frame.next());
    map_phys_range(range, flags)
        .map(|range| range.start.start_address().as_u64() as usize + offset as usize)
}

pub fn map_mmio_ptr(ptr: usize, size: usize) -> Result<usize, AddressSpaceError> {
    map_ptr(ptr, size, MMIO_FLAGS)
}

pub fn allocate(pages: usize, flags: PageTableFlags) -> Result<PageRange, AddressSpaceError> {
    KERNEL_ADDRESS_SPACE.lock().as_mut().expect("Memory not init").allocate(pages, flags)
}

pub const KERNEL_STACK_FLAGS: PageTableFlags = PageTableFlags::PRESENT
    .union(PageTableFlags::GLOBAL)
    .union(PageTableFlags::WRITABLE)
    .union(PageTableFlags::NO_EXECUTE);

pub fn allocate_stack(pages: usize) -> Result<VirtAddr, AddressSpaceError> {
    KERNEL_ADDRESS_SPACE.lock().as_mut().expect("Memory not init").allocate_stack(pages, KERNEL_STACK_FLAGS)
}

pub static FRAME_ALLOCATOR: InterruptSafeMutex<Option<frame_allocator::BitmapAllocator>> = InterruptSafeMutex::new(None);
pub static KERNEL_ADDRESS_SPACE: InterruptSafeMutex<Option<AddressSpace>> = InterruptSafeMutex::new(None);

pub fn allocate_frame() -> Option<PhysFrame<FrameSize>> {
    FRAME_ALLOCATOR.lock().as_mut()?.allocate_frame()
}

pub fn allocate_frame_below(limit: PhysFrame) -> Option<PhysFrame<FrameSize>> {
    FRAME_ALLOCATOR.lock().as_mut()?.allocate_frame_below(limit)
}

pub fn allocate_frame_in(range: PhysFrameRange) -> Option<PhysFrame<FrameSize>> {
    FRAME_ALLOCATOR.lock().as_mut()?.allocate_frame_in(range)
}

pub unsafe fn deallocate_frame(frame: PhysFrame) {
    unsafe { FRAME_ALLOCATOR.lock().as_mut().expect("Frame allocator not initilized").deallocate_frame(frame); }
}

/// The kernel reaches physical memory through the HHDM.
pub fn hhdm_ptr<T>(addr: PhysAddr) -> *mut T {
    (addr.as_u64() + HHDM_START) as *mut T
}

pub fn init(mmap: &MemoryMap, reserved: impl Iterator<Item = PhysFrameRange>) {
    let mut allocator = frame_allocator::BitmapAllocator::from_memory_map(mmap, reserved);
    log::info!("Frame allocator was initilized");
    let l4_table_frame = unsafe { paging::init(&mut allocator, mmap) };
    let mut free_ranges = alloc::collections::VecDeque::new();
    free_ranges.push_back(Page::range(hhdm_range(mmap).end, kernel_range().start));
    free_ranges.push_back(Page::range(
        kernel_range().end,
        Page::containing_address(VirtAddr::new_truncate(u64::MAX)),
    ));
    *FRAME_ALLOCATOR.lock() = Some(allocator);
    *KERNEL_ADDRESS_SPACE.lock() = unsafe { Some(AddressSpace::new_kernel(l4_table_frame, free_ranges)) };
    log::info!("Paging was initilized");
}

#[derive(Debug, Clone, Copy, Ord, PartialOrd, Eq, PartialEq)]
pub enum MemoryType {
    Usable,
    ApciReclaimable,
    MMIO,
    NVM,
    Reserved,
    Defective,
    Other,
}

use crate::common::mutex::interrupt_safe_mutex::InterruptSafeMutex;
use crate::common::traits::Indexable;

use self::address_space::{AddressSpace, AddressSpaceError};

impl<S: PageSize> Indexable for PhysFrame<S> {
    fn as_index(&self) -> usize {
        (self.start_address().as_u64() / S::SIZE) as usize
    }

    fn from_index(index: usize) -> Self {
        PhysFrame::from_start_address(PhysAddr::new(index as u64 * S::SIZE)).unwrap()
    }
}

impl<S: PageSize> Indexable for Page<S> {
    fn as_index(&self) -> usize {
        (self.start_address().as_u64() / S::SIZE) as usize
    }

    fn from_index(index: usize) -> Self {
        Page::from_start_address(VirtAddr::new(index as u64 * S::SIZE)).unwrap()
    }
}
