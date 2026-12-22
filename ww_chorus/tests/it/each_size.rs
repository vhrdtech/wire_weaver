//! Which types a `WriteEach` can carry: those whose every value takes the same bytes.

use wire_weaver::prelude::*;
use ww_chorus::each_size;

#[derive_shrink_wrap(borrowed, sized)]
struct Gains {
    p: u16,
    enabled: bool,
}

#[derive_shrink_wrap(borrowed)]
struct Evolvable {
    p: u16,
}

/// 13 bytes in every value, but 14 in its `MAX_SIZE`: that knows only that `digit` ends at a nibble, not that it ends the
/// first byte, and counts 4 bits of padding before `count`.
#[derive_shrink_wrap(borrowed, sized)]
struct Padded {
    on: bool,
    digit: Nibble,
    count: u64,
    volts: f32,
}

#[test]
fn a_fixed_size_is_what_each_value_takes() {
    assert_eq!(each_size::<bool>(), 1);
    assert_eq!(each_size::<i16>(), 2);
    assert_eq!(each_size::<f32>(), 4);
    assert_eq!(each_size::<Gains>(), 3);
    let gains = Gains {
        p: 7,
        enabled: true,
    };
    let bytes = gains.to_ww_bytes(&mut [0; 8]).map(<[u8]>::len);
    assert_eq!(bytes, Ok(usize::from(each_size::<Gains>())));
}

#[test]
fn a_type_that_can_grow_or_vary_has_none() {
    assert_eq!(each_size::<Evolvable>(), 0);
    assert_eq!(each_size::<Option<u16>>(), 0);
    assert_eq!(each_size::<UNib32>(), 0);
    assert_eq!(each_size::<Padded>(), 0);
}
