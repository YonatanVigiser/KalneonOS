#![no_std]
#![no_main]
#![feature(alloc_error_handler)]
#![feature(local_waker)]
#![feature(abi_x86_interrupt)]
#![feature(unsafe_cell_access)]
#![feature(trait_alias)]
#![feature(sync_unsafe_cell)]
#![feature(never_type)]
#![feature(ascii_char)]

pub mod drivers;
pub mod interrupt;
pub mod memory;
pub mod arch;
pub mod platform;
pub mod task;
pub mod time;
pub mod common;
pub mod dev;
extern crate alloc;

#[unsafe(link_section = ".multiboot")]
#[used]
static MULTIBOOT_HEADER: [u8; include_bytes!(concat!(env!("OUT_DIR"), "/multiboot_header.bin"))
    .len()] = *include_bytes!(concat!(env!("OUT_DIR"), "/multiboot_header.bin"));

#[unsafe(no_mangle)]
#[inline(never)]
pub extern "C" fn main(boot_magic: u32, boot_info_ptr: u32) -> ! {
    interrupt::disable();
    arch::init_bsp_cpu();
    memory::heap::init();
    common::log::init_logger();
    log::info!("Heap was initilized");
    let boot_info = arch::init_boot(boot_magic, boot_info_ptr);
    memory::init(&boot_info.mmap, boot_info.modules.iter().map(|m| m.frames()));
    let acpi = platform::acpi::init_platform_info(boot_info.rsdt_addr, boot_info.rsdt_revision);
    drivers::init_stage1();
    interrupt::init_global(&acpi.interrupt_model);
    interrupt::init_local();
    let processor_info = acpi.processor_info.as_ref().expect("No processor info!");
    arch::init_smp(processor_info);
    task::executor::Executor::init(arch::cores_count());
    LOGGER.auto_flush.store(false, Ordering::Release);
    EXECUTOR.get().unwrap().spawn(Task::new(LOGGER.log_task()).with_name("Log task"));
    drivers::init_stage2();
    ap_main();
}

// This is called from init_smp, and all cores should enter this when they are fully initilized
pub fn ap_main() -> ! {
    interrupt::enable();
    log::info!("Hello from core {}", current_cpu().logical_id);
    let executor = EXECUTOR.wait();
    let timer_listner = local_controller().timer_slot().listen();
    executor.spawn_in(Task::new(expire_timers(timer_listner)).pin().with_name("Timers Waker"), current_cpu().logical_id);
    executor.run()
}

use core::fmt::Write;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    interrupt::disable();
    static PANICKING: AtomicBool = AtomicBool::new(false);
    if PANICKING.swap(true, Ordering::AcqRel) { halt_loop() }
    unsafe { arch::halt_smp(); }
    if let Some(mut tty) = drivers::panic_log_sink() {
        let _ = writeln!(tty, "{info}");
        if let Some(genesis) = LOGGER.genesis_receiver.get() {
            let _ = writeln!(tty, "--- log replay ---");
            let mut cursor = genesis.clone();
            while let Some(record) = cursor.recv() {
                let _ = tty.write_str(&record);
            }
        }
    }
    halt_loop()
}

use crate::task::Task;

use self::arch::cpu::current_cpu;
use self::common::log::LOGGER;
use self::interrupt::local_controller;
use self::task::executor::EXECUTOR;
use self::time::timer::expire_timers;

pub fn halt_loop() -> ! {
    interrupt::disable();
    loop {
        x86_64::instructions::hlt();
    }
}

#[alloc_error_handler]
fn alloc_error_handler(layout: alloc::alloc::Layout) -> ! {
    panic!("Heap allocation failed: {:?}", layout)
}
