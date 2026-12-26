use elf::abi::{EM_X86_64, ET_EXEC, PF_W, PF_X, PT_LOAD};
use elf::endian::AnyEndian;
use elf::{ElfBytes, ParseError};
use thiserror::Error;
use x86_64::VirtAddr;
use x86_64::structures::paging::{Page, PageTableFlags};

use crate::arch::context::UserContext;
use crate::memory::address_space::{AddressSpace, AddressSpaceError, USER_PAGE_RANGE};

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
    #[error("address space error {0}")]
    AddressSpaceError(#[from] AddressSpaceError),
    #[error("invalid segment size {0:?}")]
    InvalidSegmentSize(u64),
}

const SUPPORTED_EMS: [u16; 1] = [EM_X86_64];
const STACK_PAGES_SIZE: usize = 10;

pub fn load(image: &[u8]) -> Result<UserTask, LoadError> {
    let elf = ElfBytes::<AnyEndian>::minimal_parse(image)?;
    if elf.ehdr.e_type != ET_EXEC { return Err(LoadError::UnsupportedType(elf.ehdr.e_type)); }
    let _ = VirtAddr::try_new(elf.ehdr.e_entry).map_err(|a| LoadError::InvalidVirtAddr(a.0))?;
    if !SUPPORTED_EMS.contains(&elf.ehdr.e_machine) { return Err(LoadError::UnsupportedMachine(elf.ehdr.e_machine)); }
    let mut address_space = AddressSpace::new_user(USER_PAGE_RANGE)?;
    for segment in elf.segments().ok_or(LoadError::NoLoadableSegments)?.iter().filter(|s| s.p_type == PT_LOAD) {
        if segment.p_memsz == 0 { continue; }
        let data = elf.segment_data(&segment)?;
        if data.len() as u64 > segment.p_memsz { return Err(LoadError::InvalidSegmentSize(segment.p_memsz)); }
        let mut flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        flags.set(PageTableFlags::WRITABLE, (segment.p_flags & PF_W) != 0);
        flags.set(PageTableFlags::NO_EXECUTE, (segment.p_flags & PF_X) == 0);
        let start = VirtAddr::try_new(segment.p_vaddr).map_err(|a| LoadError::InvalidVirtAddr(a.0))?;
        let last = segment.p_vaddr.checked_add(segment.p_memsz - 1)
            .and_then(|addr| VirtAddr::try_new(addr).ok())
            .ok_or(LoadError::InvalidVirtAddr(segment.p_vaddr))?;
        let first_page = Page::containing_address(start);
        let last_page = Page::containing_address(last);
        if first_page < address_space.managed_range().start || last_page >= address_space.managed_range().end {
            return Err(LoadError::SegmentOutOfRange(start));
        }
        let range = Page::range(first_page, last_page + 1);
        address_space.allocate_at(range, flags)?;
        address_space.write(start, data).expect("Segment was just mapped");
    }
    let stack_flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
    let stack_top = address_space.allocate_stack(STACK_PAGES_SIZE, stack_flags)?;
    Ok(UserTask { ctx: UserContext::new(VirtAddr::new_truncate(elf.ehdr.e_entry), stack_top), address_space })
}
