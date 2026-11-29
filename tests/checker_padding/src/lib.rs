//! The padding example of "Inside the checker": a struct before and after a field is added into the seven padding bits
//! that follow its `bool`. The checker accepts this as compatible (`unsized_struct_fields_in_padding` in
//! `wire_weaver_evolution`); the test here shows that real bytes agree with it.

use ww_api::prelude::*;
use ww_api::shrink_wrap::un::U7;

/// The struct as released.
pub mod v1 {
    use super::*;

    // --8<-- [start:v1]
    #[derive_shrink_wrap]
    pub struct Probe<'i> {
        pub enabled: bool,
        // 7 bits of padding follow `enabled`, before `gain` starts on a byte
        pub gain: u8, // spirit-level: allow(exact-units-quantity) a raw register value of the example
        pub label: &'i str,
    }
    // --8<-- [end:v1]
}

/// The same struct with `spare` in the padding.
pub mod v2 {
    use super::*;

    // --8<-- [start:v2]
    #[derive_shrink_wrap]
    pub struct Probe<'i> {
        pub enabled: bool,
        #[since = "w1.1"]
        pub spare: U7, // raw bits of the example, reads as 0 from old data
        pub gain: u8, // spirit-level: allow(exact-units-quantity) a raw register value of the example
        pub label: &'i str,
    }
    // --8<-- [end:v2]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write;

    fn hex(bytes: &[u8]) -> String {
        bytes
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn book_output_padding_bytes() {
        let old = v1::Probe {
            enabled: true,
            gain: 42,
            label: "ph",
        };
        let new = v2::Probe {
            enabled: true,
            spare: U7::new(0).unwrap(),
            gain: 42,
            label: "ph",
        };
        let mut buf = [0u8; 16];
        let old_bytes = old.to_ww_bytes(&mut buf).unwrap().to_vec();
        let mut buf = [0u8; 16];
        let new_bytes = new.to_ww_bytes(&mut buf).unwrap().to_vec();
        // the same bytes: the new field takes bits that were padding, written as zeros
        assert_eq!(old_bytes, new_bytes);
        // a new reader reads the old bytes, `spare` is zero
        let read = v2::Probe::from_ww_bytes(&old_bytes).unwrap();
        assert_eq!(read.spare.value(), 0);
        // an old reader skips the field when it is set
        let set = v2::Probe {
            spare: U7::new(0x55).unwrap(),
            ..new
        };
        let mut buf = [0u8; 16];
        let set_bytes = set.to_ww_bytes(&mut buf).unwrap().to_vec();
        let read = v1::Probe::from_ww_bytes(&set_bytes).unwrap();
        assert!(read.enabled && read.gain == 42 && read.label == "ph");

        let mut out = String::new();
        writeln!(out, "v1:               {}", hex(&old_bytes)).unwrap();
        writeln!(out, "v2, spare = 0:    {}", hex(&new_bytes)).unwrap();
        writeln!(out, "v2, spare = 0x55: {}", hex(&set_bytes)).unwrap();
        book_outputs::check("checker/padding_bytes.txt", &out);
    }
}
