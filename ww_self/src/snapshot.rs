//! Binary form of saved API snapshots (`ww api save`).
//!
//! A snapshot is stored in git as RON for people to read, with the SHA-256 of the shrink_wrap bytes it was made from
//! in its header ([HASH_PREFIX]). Whoever reads the snapshot (`ww_snapshots`, also at build time when it embeds one)
//! encodes the RON bundle with [encode], compares [sha256_hex] of the result with [saved_hash] and keeps the bytes
//! only, so the RON round trip is proven lossless at every read.

use crate::{
    ApiBundleOwned, ApiLevel, ApiLevelLocation, ApiLevelLocationOwned, ApiLevelOwned, FullVersion,
    FullVersionOwned, TypeLocation, TypeLocationOwned, VersionTriplet,
};
use anyhow::{Result, anyhow, bail};
use sha2::{Digest, Sha256};
use shrink_wrap::prelude::*;
use ww_version::WireVersion;

/// Start of the header line holding the hash, `// shrink_wrap sha256: <64 hex digits>`.
pub const HASH_PREFIX: &str = "// shrink_wrap sha256: ";

/// shrink_wrap bytes of a bundle.
pub fn encode(bundle: &ApiBundleOwned) -> Result<Vec<u8>> {
    bundle
        .to_ww_bytes_owned()
        .map_err(|e| anyhow!("encoding bundle: {e:?}"))
}

/// shrink_wrap bytes of a bundle as a writer of model `format` encoded it, for the hash of a snapshot saved in that
/// format. Before 0.8.0 the bundle had no `settings` and wrote its trailing fields even at their default; a bundle
/// read from such a file has `settings` at `None`.
pub fn encode_in_format(bundle: &ApiBundleOwned, format: &VersionTriplet) -> Result<Vec<u8>> {
    let triplet = |v: &VersionTriplet| (v.major.0, v.minor.0, v.patch.0);
    if triplet(format) >= triplet(&FIRST_ELIDING_FORMAT) {
        return encode(bundle);
    }
    if bundle.settings.as_ref().is_some_and(|s| !s.is_empty()) {
        bail!("a bundle of model format before 0.8.0 has no settings groups");
    }
    if bundle.detail.is_some() {
        bail!("a bundle of model format before 0.8.0 has no common-error detail type");
    }
    if bundle.short_name.is_some() {
        bail!("a bundle of model format before 0.8.0 has no short name");
    }
    if bundle.bus.is_some() {
        bail!("a bundle of model format before 0.8.0 has no bus API");
    }
    ApiBundleV0_7Owned {
        magic: bundle.magic,
        ww_self_version: bundle.ww_self_version,
        root: bundle.root.clone(),
        types: bundle.types.clone(),
        traits: bundle.traits.clone(),
        ext_crates: bundle.ext_crates.clone(),
        root_omitted: bundle.root_omitted.clone(),
        wire: bundle.wire,
        ext_wire: bundle.ext_wire.clone(),
    }
    .to_ww_bytes_owned()
    .map_err(|e| anyhow!("encoding bundle in model format 0.7.0: {e:?}"))
}

/// The first model format whose [ApiBundle](crate::ApiBundle) leaves its trailing defaults off (`elide_defaults`).
const FIRST_ELIDING_FORMAT: VersionTriplet = VersionTriplet::new(0, 8, 0);

/// [ApiBundle](crate::ApiBundle) as model formats up to 0.7.0 wrote it: without `settings` (EVO-87), every field
/// written. Frozen: only [encode_in_format] uses it.
#[derive_shrink_wrap(owned(feature = "std"))]
struct ApiBundleV0_7<'i> {
    magic: u32,
    ww_self_version: VersionTriplet,
    root: ApiLevel<'i>,
    types: RefVec<'i, TypeLocation<'i>>,
    traits: RefVec<'i, ApiLevelLocation<'i>>,
    ext_crates: RefVec<'i, FullVersion<'i>>,
    #[default = None]
    root_omitted: Option<RefVec<'i, UNib32>>,
    #[default = None]
    wire: Option<WireVersion>,
    #[default = None]
    ext_wire: Option<RefVec<'i, Option<WireVersion>>>,
}

/// Bundle from [encode]d bytes.
pub fn decode(bytes: &[u8]) -> Result<ApiBundleOwned> {
    ApiBundleOwned::from_ww_bytes_owned(bytes).map_err(|e| anyhow!("decoding bundle: {e:?}"))
}

/// Lower case hex SHA-256 of [encode]d bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The header line of a snapshot with the hash of `bytes`, with a trailing newline.
pub fn hash_line(bytes: &[u8]) -> String {
    format!("{HASH_PREFIX}{}\n", sha256_hex(bytes))
}

/// Hash saved in the header of a snapshot's RON text, if it has one.
pub fn saved_hash(ron: &str) -> Option<&str> {
    ron.lines()
        .take_while(|line| line.starts_with("//"))
        .find_map(|line| line.strip_prefix(HASH_PREFIX))
        .map(str::trim)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_line_is_found_in_header() {
        let line = hash_line(b"abc");
        assert_eq!(
            line,
            "// shrink_wrap sha256: ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n"
        );
        let ron = format!("// x 0.1.0\n{line}(magic: 1)");
        assert_eq!(
            saved_hash(&ron),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert_eq!(saved_hash("// x\n(magic: 1)"), None);
    }

    /// Model format 0.8.0 leaves trailing fields at their default off (EVO-87): a bundle without settings groups is
    /// the bytes of 0.7.0, which had no such field, and decodes as it was. An empty list is written in 0.8.0 only;
    /// groups have no 0.7.0 form.
    #[test]
    fn a_bundle_encodes_in_the_format_it_was_saved_in() {
        let v0_7 = VersionTriplet::new(0, 7, 0);
        let mut bundle = crate::fuzz_series::bundle();
        let current = encode(&bundle).unwrap();
        assert_eq!(encode_in_format(&bundle, &v0_7).unwrap(), current);
        assert_eq!(encode_in_format(&bundle, &crate::VERSION).unwrap(), current);
        assert_eq!(
            format!("{:?}", decode(&current).unwrap()),
            format!("{bundle:?}")
        );

        bundle.settings = Some(vec![]);
        assert_ne!(encode(&bundle).unwrap(), current);
        assert_eq!(encode_in_format(&bundle, &v0_7).unwrap(), current);
        let def = bundle
            .types
            .iter()
            .find_map(|t| match t {
                crate::TypeLocationOwned::InLine {
                    ty: crate::TypeOwned::Struct(def),
                    ..
                } => Some(def),
                _ => None,
            })
            .expect("the fuzz bundle has structs");
        let group = crate::SettingsGroupOwned {
            def: def.clone(),
            retired: vec![],
            defaults: vec![],
        };
        bundle.settings = Some(vec![group]);
        assert!(encode_in_format(&bundle, &v0_7).is_err());
    }
}
