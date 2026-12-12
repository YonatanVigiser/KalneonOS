use acpi::platform::ProcessorInfo;
use spin::Once;
use core::sync::atomic::Ordering;

use boot::BootInfo;

use self::cpu::{BSP_CPU_LOCAL, CpuLocal};
use self::gdt::ist_stacks::IstStacks;

mod boot;
pub mod cpu;
pub mod context;
mod gdt;
pub mod idt;
mod smp;
mod trap;

pub static BOOT_INFO: Once<BootInfo> = Once::new();

pub fn init_boot(boot_magic: u32, boot_info_ptr: u32) -> &'static BootInfo {
    BOOT_INFO.call_once(|| boot::load_boot_info(boot_magic, boot_info_ptr))
}

pub fn init_cpu(cpu_local: *mut CpuLocal) {
    unsafe { cpu::init(); }
    unsafe { gdt::load(&*cpu_local) };
    unsafe { idt::load() };
    unsafe { cpu::install(cpu_local) };
}

pub fn init_bsp_cpu() {
    let bsp_cpu_local = &raw mut BSP_CPU_LOCAL;
    unsafe { IstStacks::bsp().install_to(bsp_cpu_local); }
    init_cpu(bsp_cpu_local);
}

pub fn init_smp(processor_info: &ProcessorInfo) {
    log::info!("Starting SMP...");
    unsafe { smp::start(processor_info) };
}

pub unsafe fn halt_smp() {
    if cores_count() > 1 {
        unsafe { smp::halt(); }
    }
}

pub fn cores_count() -> usize {
    smp::ACTIVE_PROCESSORS_COUNTER.load(Ordering::Relaxed)
}
