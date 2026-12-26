use x86_64::{registers::control::{Cr3, Cr3Flags}, structures::paging::{
    FrameAllocator, Mapper, Page, PageSize, PageTable, PageTableFlags as Flags, PhysFrame,
    Size1GiB,
    mapper::{MappedPageTable, PageTableFrameMapping},
    page::PageRange,
}};
use x86_64::{PhysAddr, VirtAddr};

use crate::memory::{FrameSize, HHDM_START, map::MemoryMap};

struct IdentityMapper;

unsafe impl PageTableFrameMapping for IdentityMapper {
    fn frame_to_pointer(&self, frame: PhysFrame) -> *mut PageTable {
        frame.start_address().as_u64() as *mut PageTable
    }
}

pub unsafe fn init(
    allocator: &mut dyn FrameAllocator<FrameSize>,
    mmap: &MemoryMap,
) -> PhysFrame {
    let l4_table_frame = allocator.allocate_frame().expect("Frame allocation failed");
    let mut root = unsafe { new_boot_table(l4_table_frame) };
    // Allocate the kernel high half L3 level, so user address space can copy them
    for entry in root.iter_mut().skip(256) {
        let frame = allocator.allocate_frame().expect("Frame allocation failed");
        unsafe { new_boot_table(frame) };
        entry.set_frame(frame, Flags::PRESENT | Flags::WRITABLE);
    }
    let mut mapper = unsafe { MappedPageTable::new(&mut root, IdentityMapper) };

    let max_phys_frame = mmap.entires().last().unwrap().range.end.start_address();
    let max_phys_aligned = max_phys_frame.as_u64().next_multiple_of(Size1GiB::SIZE);
    let hhdm_flags =
        Flags::PRESENT | Flags::GLOBAL | Flags::HUGE_PAGE | Flags::NO_EXECUTE | Flags::WRITABLE;
    for addr in (0..max_phys_aligned).step_by(Size1GiB::SIZE as usize) {
        let frame = PhysFrame::<Size1GiB>::from_start_address(PhysAddr::new(addr)).unwrap();
        let page = Page::<Size1GiB>::from_start_address(VirtAddr::new(addr + HHDM_START)).unwrap();
        unsafe {
            mapper
                .map_to(page, frame, hhdm_flags, allocator)
                .unwrap()
                .ignore();
        }
    }

    let vma_offset = crate::memory::vma_phys_offset();
    let vma_to_phys = |vma: VirtAddr| PhysAddr::new(vma.as_u64() - vma_offset);
    let rodata_flags = Flags::PRESENT | Flags::GLOBAL | Flags::NO_EXECUTE;
    let data_flags = rodata_flags | Flags::WRITABLE;
    let sections = [
        (crate::memory::kernel_code_range(), Flags::PRESENT | Flags::GLOBAL),
        (crate::memory::kernel_rodata_range(), rodata_flags),
        (crate::memory::kernel_data_range(), data_flags),
        (crate::memory::kernel_bss_range(), data_flags),
        (crate::memory::bsp_stack_range(), data_flags),
    ];

    for (range, flags) in sections {
        unsafe { map_section(&mut mapper, allocator, vma_to_phys, range, flags); }
    }

    unsafe { Cr3::write(l4_table_frame, Cr3Flags::empty()); }
    l4_table_frame
}

pub const MSR_PAT_ENTRY: u32 = 0x277;
pub const PAT_VALUE: u64 = 0x0007010600070106;

unsafe fn map_section(
    mapper: &mut impl Mapper<FrameSize>,
    allocator: &mut dyn FrameAllocator<FrameSize>,
    vma_to_phys: impl Fn(VirtAddr) -> PhysAddr,
    vma_range: PageRange<FrameSize>,
    flags: Flags,
) {
    for page in vma_range {
        let frame = PhysFrame::from_start_address(vma_to_phys(page.start_address()))
            .expect("map_section() was called with a bad vma_to_phys mapper function");
        unsafe {
            mapper
                .map_to(page, frame, flags, allocator)
                .unwrap()
                .ignore();
        }
    }
}

unsafe fn new_boot_table(frame: PhysFrame) -> &'static mut PageTable {
    let table = frame.start_address().as_u64() as *mut PageTable;
    unsafe {
        table.write(PageTable::new());
        &mut *table
    }
}
