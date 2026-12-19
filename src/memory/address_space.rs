use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::structures::paging::page_table::PageTableEntry;
use x86_64::structures::paging::{PageTable, PhysFrame};

use crate::memory::deallocate_frame;

use super::{KERNEL_ADDRESS_SPACE, allocate_frame, hhdm_ptr};

#[derive(Debug)]
pub struct AddressSpace {
    pub(super) upper_page_table: PhysFrame,
}

impl AddressSpace {
    pub fn new() -> Self {
        let upper_page_table = allocate_frame().expect("Frame allocation failed");
        let new_table = hhdm_ptr::<PageTable>(upper_page_table.start_address());
        let kernel_table = hhdm_ptr::<PageTable>(KERNEL_ADDRESS_SPACE.get().expect("paging not initialized").upper_page_table.start_address());
        unsafe {
            new_table.write(PageTable::new());
            for i in 256..512 {
                let kernel_entry = (&(*kernel_table))[i].clone();
                (&mut (*new_table))[i].set_addr(kernel_entry.addr(), kernel_entry.flags());
            }
        }
        Self {
            upper_page_table,
        }
    }

    pub fn upper_page_table(&self) -> PhysFrame {
        self.upper_page_table
    }

    pub unsafe fn activate(&self) {
        unsafe { Cr3::write(self.upper_page_table, Cr3Flags::empty()); }
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        debug_assert_ne!(Cr3::read().0, self.upper_page_table, "dropping the active address space");
        let upper_page_table = hhdm_ptr::<PageTable>(self.upper_page_table.start_address());
        unsafe {
            for entry in (*upper_page_table).iter().take(256) {
                free_subtree(entry, 3);
            }
            deallocate_frame(self.upper_page_table);
        }
    }
}

unsafe fn free_subtree(entry: &PageTableEntry, level: u8) {
    if entry.is_unused() {
        return;
    }
    let frame = entry.frame().expect("huge pages aren't supported");
    if level > 0 {
        let table = hhdm_ptr::<PageTable>(frame.start_address());
        for child in unsafe { (*table).iter() } {
            unsafe { free_subtree(child, level - 1) };
        }
    }
    unsafe { deallocate_frame(frame) };
}
