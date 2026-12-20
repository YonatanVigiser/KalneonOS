use x86_64::VirtAddr;
use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::structures::paging::mapper::CleanUp;
use x86_64::structures::paging::page::PageRange;
use x86_64::structures::paging::{Mapper, OffsetPageTable, PageTable, PageTableFlags, PhysFrame, Translate};

use crate::memory::deallocate_frame;

use super::{FRAME_ALLOCATOR, HHDM_START, KERNEL_ADDRESS_SPACE, allocate_frame, hhdm_ptr};

#[derive(Debug)]
pub struct AddressSpace {
    l4_table_frame: PhysFrame,
    mapper: OffsetPageTable<'static>,
}

impl AddressSpace {
    pub fn new(l4_table_frame: PhysFrame) -> Self {
        let root = unsafe { &mut *hhdm_ptr::<PageTable>(l4_table_frame.start_address()) };
        let kernel_root = KERNEL_ADDRESS_SPACE.get().expect("Paging not initialized").root_page_table();
        for (new_l3_entry, kernel_l3_entry) in root.iter_mut().skip(256).zip(kernel_root.iter().skip(256)) {
            *new_l3_entry = kernel_l3_entry.clone();
        }
        let mapper = unsafe { OffsetPageTable::new(root, VirtAddr::new(HHDM_START)) };
        Self {
            l4_table_frame,
            mapper,
        }
    }

    pub fn root_page_table(&self) -> &PageTable {
        self.mapper.level_4_table()
    }

    pub fn allocate(&mut self, pages: PageRange, flags: PageTableFlags) {
        for page in pages {
            let frame = allocate_frame().expect("Frame allocation failed");
            unsafe { self.mapper.map_to(page, frame, flags, FRAME_ALLOCATOR.lock().as_mut().unwrap()); }
        }
    }

    pub fn write(&mut self, addr: VirtAddr, bytes: &[u8]) -> Option<()> {
        let phys_addr = self.mapper.translate_addr(addr)?;
        let dst = hhdm_ptr::<u8>(phys_addr);
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len()); }
        Some(())
    }

    pub fn read(&self, addr: VirtAddr, buf: &mut [u8]) -> Option<()> {
        let phys_addr = self.mapper.translate_addr(addr)?;
        let src = hhdm_ptr::<u8>(phys_addr);
        unsafe { core::ptr::copy_nonoverlapping(src, buf.as_mut_ptr(), buf.len()); }
        Some(())
    }

    pub unsafe fn activate(&self) {
        unsafe { Cr3::write(self.l4_table_frame, Cr3Flags::empty()); }
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        debug_assert_ne!(Cr3::read().0, self.l4_table_frame, "dropping the active address space");
        unsafe {
            self.mapper.clean_up(FRAME_ALLOCATOR.lock().as_mut().unwrap());
            deallocate_frame(self.l4_table_frame);
        }
    }
}
