//! The stack frames of an ELF's functions, from its `.stack_sizes` section.

use std::collections::{HashMap, HashSet};

use object::{Object, ObjectSection, ObjectSymbol};

/// Frames reported for each bracket.
const LARGEST: usize = 3;

/// Bytes of the stack frame of each function and its name, by the address of its first instruction.
pub struct Frames(HashMap<u64, (u64, String)>);

impl Frames {
    /// Reads the ELF at `path`.
    ///
    /// # Errors
    ///
    /// When it can't be read or has no `.stack_sizes`: it was built without `-Z emit-stack-sizes`.
    pub fn read(path: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let data = std::fs::read(path)?;
        let file = object::File::parse(&*data)?;
        let section = file
            .section_by_name(".stack_sizes")
            .ok_or("no .stack_sizes, build it with `-Z emit-stack-sizes`")?;
        let by_address = parse(section.data()?).ok_or("a broken .stack_sizes")?;
        let named = file.symbols().filter_map(|symbol| {
            // bit 0 of an address says that the function is Thumb code
            let name = symbol.name().ok()?;
            // `$t` and the like mark kinds of code, at the address of a function too
            if name.starts_with('$') {
                return None;
            }
            let address = symbol.address() & !1;
            let name = crate::short(&format!("{:#}", rustc_demangle::demangle(name)));
            Some((address, (*by_address.get(&address)?, name)))
        });
        Ok(Self(named.collect()))
    }

    /// The largest frames of the functions that begin at one of `addresses`, with their names.
    pub fn largest(&self, addresses: &HashSet<u64>) -> Vec<&(u64, String)> {
        let mut frames: Vec<_> = addresses.iter().filter_map(|at| self.0.get(at)).collect();
        frames.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        frames.truncate(LARGEST);
        frames
    }
}

/// Frames by address: a 32-bit address and a LEB128 size for each function.
fn parse(mut bytes: &[u8]) -> Option<HashMap<u64, u64>> {
    let mut frames = HashMap::new();
    while let Some((address, rest)) = bytes.split_first_chunk::<4>() {
        let len = rest.iter().position(|byte| byte & 0x80 == 0)? + 1;
        let (size, rest) = rest.split_at_checked(len)?;
        let size = size
            .iter()
            .rev()
            .fold(0, |size, byte| size << 7 | u64::from(byte & 0x7f));
        frames.insert(u64::from(u32::from_le_bytes(*address) & !1), size);
        bytes = rest;
    }
    bytes.is_empty().then_some(frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_of_one_and_of_two_bytes() {
        let section = [0x01, 0x10, 0, 0, 0x28, 0x41, 0x20, 0, 0, 0x98, 0x05];
        let frames = parse(&section).unwrap();
        assert_eq!(frames.get(&0x1000), Some(&40));
        assert_eq!(frames.get(&0x2040), Some(&664));
    }

    #[test]
    fn a_cut_section_is_refused() {
        assert!(parse(&[0x01, 0x10, 0, 0]).is_none());
        assert!(parse(&[0x01, 0x10]).is_none());
    }
}
