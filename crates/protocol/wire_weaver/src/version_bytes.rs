//! [FullVersionBytes]: a crate's name and version read without their texts, for a firmware short of flash.

use shrink_wrap::prelude::*;

use crate::ww_version::FullVersion;

/// A [FullVersion] with the name of its crate as bytes, on the wire the same.
///
/// Nothing checks that the texts are UTF-8, which takes 400 bytes of flash on a Cortex-M0+, and the pre-release and build
/// texts are stepped over. For what compares names or passes over them, not for what shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct FullVersionBytes<'i> {
    /// [FullVersion::crate_id]
    pub crate_id: &'i [u8],
    /// Major, minor and patch of [FullVersion::version]
    pub version: [u32; 3],
}

impl<'i> DeserializeShrinkWrap<'i> for FullVersionBytes<'i> {
    const ELEMENT_SIZE: ElementSize = <FullVersion<'i> as DeserializeShrinkWrap<'i>>::ELEMENT_SIZE;

    fn des_shrink_wrap<'di>(rd: &'di mut BufReader<'i>) -> Result<Self, ShrinkWrapError> {
        // in the order of the fields of FullVersion and Version
        let crate_id = rd.read_bytes()?;
        let version = [rd.read_unib32()?, rd.read_unib32()?, rd.read_unib32()?];
        let has_build = rd.read_bool()?;
        if rd.read_bool()? {
            rd.read_bytes()?;
        }
        if has_build {
            rd.read_bytes()?;
        }
        Ok(Self { crate_id, version })
    }
}

/// Without the texts that were stepped over.
impl SerializeShrinkWrap for FullVersionBytes<'_> {
    const ELEMENT_SIZE: ElementSize = <FullVersion<'static> as SerializeShrinkWrap>::ELEMENT_SIZE;

    fn ser_shrink_wrap(&self, wr: &mut BufWriter<'_>) -> Result<(), ShrinkWrapError> {
        wr.write_bytes(self.crate_id)?;
        for number in self.version {
            wr.write_unib32(number)?;
        }
        // neither a build nor a pre-release text
        wr.write_bool(false)?;
        wr.write_bool(false)
    }
}

/// A text as its bytes, on the wire the same as a `&str`: for what passes over it, see [FullVersionBytes].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct StrBytes<'i>(pub &'i [u8]);

impl<'i> DeserializeShrinkWrap<'i> for StrBytes<'i> {
    const ELEMENT_SIZE: ElementSize = <&'i str as DeserializeShrinkWrap<'i>>::ELEMENT_SIZE;

    fn des_shrink_wrap<'di>(rd: &'di mut BufReader<'i>) -> Result<Self, ShrinkWrapError> {
        rd.read_bytes().map(Self)
    }
}

impl SerializeShrinkWrap for StrBytes<'_> {
    const ELEMENT_SIZE: ElementSize = <&'static str as SerializeShrinkWrap>::ELEMENT_SIZE;

    fn ser_shrink_wrap(&self, wr: &mut BufWriter<'_>) -> Result<(), ShrinkWrapError> {
        wr.write_bytes(self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ww_version::Version;

    /// Between other fields, so that a bit too many or too few shows.
    #[test]
    fn it_reads_and_writes_what_a_full_version_does() {
        for (pre, build) in [
            (None, None),
            (Some("rc.1"), None),
            (None, Some("zstd.1")),
            (Some("a"), Some("b")),
        ] {
            for (name, major) in [("", 0), ("ww_dfu", 7), ("a_longer_crate_name", 70_000)] {
                let full = FullVersion {
                    crate_id: name,
                    version: Version {
                        pre,
                        build,
                        ..Version::new(major, 3, 12)
                    },
                };
                let mut buf = [0; 96];
                let mut wr = BufWriter::new(&mut buf);
                wr.write_bool(true).unwrap();
                wr.write(&full).unwrap();
                wr.write(&"Stage").unwrap();
                wr.write_unib32(1234).unwrap();
                let bytes = wr.finish_and_take().unwrap();

                let mut rd = BufReader::new(bytes);
                assert!(rd.read_bool().unwrap());
                let read: FullVersionBytes = rd.read().unwrap();
                assert_eq!(read.crate_id, name.as_bytes());
                assert_eq!(read.version, [major, 3, 12]);
                assert_eq!(rd.read::<StrBytes>().unwrap(), StrBytes(b"Stage"));
                assert_eq!(rd.read_unib32().unwrap(), 1234);

                let (mut one, mut other) = ([0; 96], [0; 96]);
                let plain = FullVersion::new(name, Version::new(major, 3, 12));
                assert_eq!(
                    read.to_ww_bytes(&mut one).unwrap(),
                    plain.to_ww_bytes(&mut other).unwrap()
                );
            }
        }
    }

    /// Cut anywhere, it fails where the full version does.
    #[test]
    fn a_cut_version_is_refused_as_a_full_version_is() {
        let full = FullVersion {
            crate_id: "ww_dfu",
            version: Version {
                pre: Some("rc.1"),
                build: Some("x"),
                ..Version::new(1, 2, 3)
            },
        };
        let mut buf = [0; 64];
        let bytes = full.to_ww_bytes(&mut buf).unwrap();
        for len in 0..=bytes.len() {
            let cut = &bytes[..len];
            assert_eq!(
                FullVersionBytes::from_ww_bytes(cut).is_ok(),
                FullVersion::from_ww_bytes(cut).is_ok(),
                "cut to {len}"
            );
        }
    }
}
