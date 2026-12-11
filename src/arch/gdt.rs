use x86_64::{PrivilegeLevel::*, VirtAddr};
use x86_64::instructions::interrupts::without_interrupts;
use x86_64::instructions::segmentation::*;
use x86_64::instructions::tables::load_tss;
use x86_64::structures::gdt::{Descriptor, SegmentSelector};

use super::cpu::CpuLocal;

pub const KERNEL_CODE_SELECTOR: SegmentSelector = SegmentSelector::new(1, Ring0);
pub const KERNEL_DATA_SELECTOR: SegmentSelector = SegmentSelector::new(2, Ring0);
pub const USER_DATA_SELECTOR:   SegmentSelector = SegmentSelector::new(3, Ring3);
pub const USER_CODE_SELECTOR:   SegmentSelector = SegmentSelector::new(4, Ring3);
const TSS_SELECTOR:             SegmentSelector = SegmentSelector::new(5, Ring0);

pub const NMI_IST_INDEX: u16 = 0;
pub const DOUBLE_FAULT_IST_INDEX: u16 = 1;
pub const MACHINE_CHECK_IST_INDEX: u16 = 2;
pub const IST_STACK_SIZE: usize = 4 * 4096;

pub unsafe fn load(cpu_local: &'static CpuLocal) {
    let gdt = unsafe { &mut *cpu_local.gdt.get() };
    let selectors = [
        gdt.append(Descriptor::kernel_code_segment()),
        gdt.append(Descriptor::kernel_data_segment()),
        gdt.append(Descriptor::user_data_segment()),
        gdt.append(Descriptor::user_code_segment()),
        gdt.append(unsafe { Descriptor::tss_segment_unchecked(cpu_local.tss.get()) }),
    ];
    debug_assert_eq!(selectors, [KERNEL_CODE_SELECTOR, KERNEL_DATA_SELECTOR, USER_DATA_SELECTOR, USER_CODE_SELECTOR, TSS_SELECTOR]);
    without_interrupts(|| unsafe {
        gdt.load_unsafe();
        CS::set_reg(KERNEL_CODE_SELECTOR);
        SS::set_reg(KERNEL_DATA_SELECTOR);
        DS::set_reg(KERNEL_DATA_SELECTOR);
        ES::set_reg(KERNEL_DATA_SELECTOR);
        FS::set_reg(KERNEL_DATA_SELECTOR);
        GS::set_reg(KERNEL_DATA_SELECTOR);
        load_tss(TSS_SELECTOR);
    });
}

pub struct IstStacks {
    pub nmi: VirtAddr,
    pub double_fault: VirtAddr,
    pub machine_check: VirtAddr,
}

/// Must be set before any #NMI, #DF or #MC
pub(super) unsafe fn set_ist_stacks(cpu_local: *mut CpuLocal, stacks: IstStacks) {
    let tss = unsafe { &mut *(*cpu_local).tss.get() };
    tss.interrupt_stack_table[NMI_IST_INDEX as usize] = stacks.nmi;
    tss.interrupt_stack_table[DOUBLE_FAULT_IST_INDEX as usize] = stacks.double_fault;
    tss.interrupt_stack_table[MACHINE_CHECK_IST_INDEX as usize] = stacks.machine_check;
}
