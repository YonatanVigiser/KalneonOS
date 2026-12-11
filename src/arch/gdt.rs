use x86_64::PrivilegeLevel::*;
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
