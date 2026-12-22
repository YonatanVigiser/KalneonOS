use elf::abi::{EM_X86_64, ET_EXEC, PF_W, PF_X, PT_LOAD};
use elf::endian::AnyEndian;
use elf::{ElfBytes, ParseError};
use thiserror::Error;
use x86_64::VirtAddr;
use x86_64::structures::paging::{Mapper, Page, PageTableFlags};
use x86_64::structures::paging::page::PageRange;

use crate::arch::context::UserContext;
use crate::memory::address_space::AddressSpace;
use crate::memory::allocate_frame;

use super::user::UserTask;

#[derive(Debug, Error)]
pub enum LoadError {
    #[error("malformed ELF: {0}")]
    Parse(#[from] ParseError),
    #[error("unsupported machine type {0:#x}")]
    UnsupportedMachine(u16),
    #[error("unsupported ELF type {0:#x}")]
    UnsupportedType(u16),
    #[error("no loadable segments")]
    NoLoadableSegments,
    #[error("segment at {0:#x} is outside user space")]
    SegmentOutOfRange(VirtAddr),
    #[error("invalid virtual address {0:#x}")]
    InvalidVirtAddr(u64),
    #[error("out of memory")]
    OutOfMemory,
}

const SUPPORTED_EMS: [u16; 1] = [EM_X86_64];

pub fn load(image: &[u8]) -> Result<UserTask, LoadError> {
    let elf = ElfBytes::<AnyEndian>::minimal_parse(image)?;
    if elf.ehdr.e_type != ET_EXEC { return Err(LoadError::UnsupportedType(elf.ehdr.e_type)); }
    let _ = VirtAddr::try_new(elf.ehdr.e_entry).map_err(|a| LoadError::InvalidVirtAddr(a.0))?;
    if !SUPPORTED_EMS.contains(&elf.ehdr.e_machine) { return Err(LoadError::UnsupportedMachine(elf.ehdr.e_machine)); }
    let address_space = AddressSpace::new(allocate_frame().ok_or(LoadError::OutOfMemory)?);
    for segment in elf.segments().ok_or(LoadError::NoLoadableSegments)?.iter().filter(|s| s.p_type == PT_LOAD) {
        let data = elf.segment_data(&segment)?;
        let raw_flags = segment.p_flags & 0x8;
        let flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        flags.set(PageTableFlags::WRITABLE, (raw_flags & PF_W) != 0);
        flags.set(PageTableFlags::NO_EXECUTE, (raw_flags & PF_X) == 0);
        let start = Page::containing_address(VirtAddr::try_new(segment.p_vaddr).map_err(|_| LoadError::InvalidVirtAddr(segment.p_vaddr))?);
        let end = Page::containing_address(VirtAddr::try_new(segment.p_vaddr + segment.p_memsz).map_err(|_| LoadError::InvalidVirtAddr(segment.p_vaddr + segment.p_memsz))?);
        if address_space.mapper().translate_page(end).is_ok() { return Err(LoadError::SegmentOutOfRange(start.start_address())); }
        let pages = PageRange { start, end };
        address_space.allocate(pages, flags);
        address_space.write(start.start_address(), data);
    }
    Ok(UserTask { ctx: UserContext::new(VirtAddr::new_unsafe(elf.ehdr.e_entry), stack_top), address_space })
}
