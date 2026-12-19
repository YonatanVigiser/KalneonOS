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

pub mod ist_stacks {
    use x86_64::VirtAddr;
    use x86_64::structures::paging::PageSize;

    use crate::arch::cpu::CpuLocal;
    use crate::memory::{FrameSize, allocate_stack};

    pub const NMI_IST_INDEX: u16 = 0;
    pub const DOUBLE_FAULT_IST_INDEX: u16 = 1;
    pub const MACHINE_CHECK_IST_INDEX: u16 = 2;
    const IST_COUNT: usize = 3;
    const IST_STACK_PAGES: usize = 4;
    const IST_STACK_SIZE: usize = IST_STACK_PAGES * FrameSize::SIZE as usize;

    pub struct IstStacks([VirtAddr; IST_COUNT]);

    impl IstStacks {
        pub fn allocate() -> Self {
            Self(core::array::from_fn(|_| allocate_stack(IST_STACK_PAGES).expect("IST stack allocation failed")))
        }
        pub fn bsp() -> Self {
            Self(core::array::from_fn(|i| unsafe { stack_top(&raw mut BSP_IST_STACKS[i]) }))
        }
        pub unsafe fn install_to(&self, cpu_local: *mut CpuLocal) {
            let tss = unsafe { &mut *(*cpu_local).tss.get() };
            for (i, top) in self.0.iter().enumerate() {
                tss.interrupt_stack_table[i] = *top;
            }
        }
    }

    #[allow(unused)]
    struct IstStack([u8; IST_STACK_SIZE]);
    static mut BSP_IST_STACKS: [IstStack; IST_COUNT] = [const { IstStack([0; IST_STACK_SIZE]) }; IST_COUNT];

    fn stack_top(stack: *mut IstStack) -> VirtAddr {
        VirtAddr::from_ptr(stack) + IST_STACK_SIZE as u64
    }
}
