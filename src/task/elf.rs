use elf::abi::PT_LOAD;
use elf::endian::AnyEndian;
use elf::{ElfBytes, ParseError};
use thiserror::Error;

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
    SegmentOutOfRange(u64),
    #[error("out of memory")]
    OutOfMemory,
}

pub fn load(image: &[u8]) -> Result<UserTask, LoadError> {
    let elf = ElfBytes::<AnyEndian>::minimal_parse(image)?;
    for segment in elf.segments().ok_or(LoadError::NoLoadableSegments)?.iter().filter(|s| s.p_type == PT_LOAD) {
        let data = elf.segment_data(&segment)?;
    }
    Ok(UserTask { ctx: UserContext::new(code_entry, stack_top), address_space: AddressSpace::new(allocate_frame().expect("Frame allocation failed")) })
}
