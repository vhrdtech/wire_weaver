//! EVO-104: a `Verbatim<T>` keeps the bytes its writer wrote, whatever version of `T` the reader has.
#![cfg(feature = "std")]

use ww_api::prelude::*;

/// The types as the older writer has them.
mod v1 {
    use super::*;

    #[derive_shrink_wrap(owned, derive(Debug, Clone, PartialEq))]
    pub struct Change<'i> {
        pub what: &'i str,
        pub urgent: bool,
    }

    #[derive_shrink_wrap(owned, derive(Debug, Clone, PartialEq))]
    pub struct Logged<'i> {
        pub seq: u32,
        pub change: Change<'i>,
        pub hash: [u8; 4],
    }

    #[derive_shrink_wrap(owned, derive(Debug, Clone, PartialEq))]
    pub struct Page<'i> {
        pub changes: RefVec<'i, Logged<'i>>,
        pub more: bool,
    }
}

/// The types as the newer reader has them: `Change` grew, and the log keeps each change as written.
mod v2 {
    use super::*;

    // --8<-- [start:verbatim]
    #[derive_shrink_wrap(owned, derive(Debug, Clone, PartialEq))]
    pub struct Change<'i> {
        pub what: &'i str,
        pub urgent: bool,
        #[default = 7]
        pub priority: u8,
    }

    /// A change as its writer wrote it.
    pub type ChangeBytes<'i> = Verbatim<'i, Change<'i>>;
    /// The owned [`ChangeBytes`].
    pub type ChangeBytesOwned = VerbatimOwned<ChangeOwned>;

    #[derive_shrink_wrap(owned, derive(Debug, Clone, PartialEq))]
    pub struct Logged<'i> {
        pub seq: u32,
        pub change: ChangeBytes<'i>,
        /// Of the change's bytes.
        pub hash: [u8; 4],
    }
    // --8<-- [end:verbatim]

    #[derive_shrink_wrap(owned, derive(Debug, Clone, PartialEq))]
    pub struct Page<'i> {
        pub changes: RefVec<'i, Logged<'i>>,
        pub more: bool,
    }

    /// `Logged` with the change decoded, as a reader without `Verbatim` has it.
    #[derive_shrink_wrap(owned, derive(Debug, Clone, PartialEq))]
    pub struct Decoded<'i> {
        pub seq: u32,
        pub change: Change<'i>,
        pub hash: [u8; 4],
    }
}

fn old_change(what: &str) -> v1::ChangeOwned {
    v1::ChangeOwned {
        what: what.into(),
        urgent: true,
    }
}

fn old_page() -> v1::PageOwned {
    let logged = |seq, what| v1::LoggedOwned {
        seq,
        change: old_change(what),
        hash: [seq as u8; 4],
    };
    v1::PageOwned {
        changes: vec![logged(1, "volume"), logged(2, ""), logged(3, "name")],
        more: true,
    }
}

#[test]
fn newer_reader_keeps_an_older_writers_bytes() {
    let written = old_page().to_ww_bytes_owned().unwrap();

    let owned = v2::PageOwned::from_ww_bytes_owned(&written).unwrap();
    assert_eq!(owned.to_ww_bytes_owned().unwrap(), written);

    let borrowed = v2::Page::from_ww_bytes(&written).unwrap();
    let mut buf = [0u8; 128];
    assert_eq!(borrowed.to_ww_bytes(&mut buf).unwrap(), written);

    for (logged, old) in owned.changes.iter().zip(&old_page().changes) {
        let bytes = old.change.to_ww_bytes_owned().unwrap();
        assert_eq!(logged.change.bytes(), bytes, "what the hash covers");
        let read = logged.change.read().unwrap();
        assert_eq!(read.what, old.change.what);
        assert_eq!(read.priority, 7, "the appended field has its default");
        assert_ne!(
            read.to_ww_bytes_owned().unwrap(),
            bytes,
            "encoded again, the change has other bytes"
        );
    }
}

#[test]
fn older_reader_keeps_a_newer_writers_bytes() {
    let change = v2::ChangeOwned {
        what: "volume".into(),
        urgent: false,
        priority: 3,
    };
    let bytes = change.to_ww_bytes_owned().unwrap();
    let held = VerbatimOwned::<v1::ChangeOwned>::from_ww_bytes_owned(&bytes).unwrap();
    assert_eq!(held.read().unwrap().what, "volume");
    assert_eq!(held.to_ww_bytes_owned().unwrap(), bytes);
}

#[test]
fn same_wire_shape_as_the_value() {
    let change = v2::ChangeOwned {
        what: "gain".into(),
        urgent: true,
        priority: 1,
    };
    let decoded = v2::DecodedOwned {
        seq: 9,
        change: change.clone(),
        hash: [1, 2, 3, 4],
    };
    let verbatim = v2::LoggedOwned {
        seq: 9,
        change: v2::ChangeBytesOwned::encode(&change).unwrap(),
        hash: [1, 2, 3, 4],
    };
    let bytes = verbatim.to_ww_bytes_owned().unwrap();
    assert_eq!(bytes, decoded.to_ww_bytes_owned().unwrap());
    assert_eq!(
        v2::DecodedOwned::from_ww_bytes_owned(&bytes).unwrap(),
        decoded
    );

    let change = v2::Change {
        what: "gain",
        urgent: true,
        priority: 1,
    };
    let mut change_buf = [0u8; 32];
    let borrowed = v2::Logged {
        seq: 9,
        change: v2::ChangeBytes::encode(&change, &mut change_buf).unwrap(),
        hash: [1, 2, 3, 4],
    };
    let mut buf = [0u8; 64];
    assert_eq!(borrowed.to_ww_bytes(&mut buf).unwrap(), bytes);
    assert_eq!(borrowed.change.read().unwrap(), change);
}

#[test]
fn bytes_that_are_no_value_are_kept_and_fail_to_read() {
    let held = v2::ChangeBytesOwned::from_bytes(vec![0xff]);
    assert!(held.read().is_err());
    assert_eq!(held.to_ww_bytes_owned().unwrap(), [0xff]);
    assert_eq!(held.into_bytes(), [0xff]);
}
