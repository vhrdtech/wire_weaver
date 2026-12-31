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

/// 13 bytes in every value: `on`, 3 bits of padding and `digit` fill the first one.
#[derive_shrink_wrap(borrowed, sized)]
struct Padded {
    on: bool,
    digit: Nibble,
    count: u64,
    volts: f32,
}

/// The padding after each bool takes a byte more than the 18 bits of the fields.
#[derive_shrink_wrap(borrowed, sized)]
struct Scattered {
    a: bool,
    b: u8,
    c: bool,
    d: u8,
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
    assert_eq!(each_size::<Padded>(), 13);
    let padded = Padded {
        on: true,
        digit: Nibble::zero(),
        count: u64::MAX,
        volts: 1.0,
    };
    let bytes = padded.to_ww_bytes(&mut [0; 16]).map(<[u8]>::len);
    assert_eq!(bytes, Ok(13));
}

#[test]
fn a_type_that_can_grow_or_vary_has_none() {
    assert_eq!(each_size::<Evolvable>(), 0);
    assert_eq!(each_size::<Option<u16>>(), 0);
    assert_eq!(each_size::<UNib32>(), 0);
    assert_eq!(each_size::<Scattered>(), 0);
}
