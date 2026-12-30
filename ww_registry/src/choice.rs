//! Enums as values.

/// Declare an enum without fields that a [Cell](crate::Cell) can hold, with its names told to clients.
///
/// ```
/// use ww_registry::{Cell, choice};
///
/// choice! {
///     /// What the oven does.
///     pub enum Mode { Off, Heat, Hold }
/// }
///
/// static MODE: Cell<Mode> = Cell::new(Mode::Off);
/// MODE.set(Mode::Heat);
/// assert_eq!(MODE.get(), Mode::Heat);
/// ```
#[macro_export]
macro_rules! choice {
    ($(#[$meta:meta])* $vis:vis enum $name:ident { $($(#[$variant_meta:meta])* $variant:ident),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        $vis enum $name { $($(#[$variant_meta])* $variant),+ }

        impl $crate::Value for $name {
            type Raw = Self;
            const SHAPE: $crate::Shape = $crate::Shape::Choice(&$crate::ChoiceDef {
                name: ::core::stringify!($name),
                variants: &[$(::core::stringify!($variant)),+],
            });

            fn to_raw(self) -> Self {
                self
            }

            fn from_raw(raw: Self) -> ::core::option::Option<Self> {
                ::core::option::Option::Some(raw)
            }

            fn write(
                raw: &Self,
                wr: &mut $crate::__private::shrink_wrap::BufWriter<'_>,
            ) -> ::core::result::Result<(), $crate::__private::shrink_wrap::Error> {
                wr.write_unib32(*raw as u32)
            }

            fn read(
                rd: &mut $crate::__private::shrink_wrap::BufReader<'_>,
            ) -> ::core::result::Result<Self, $crate::__private::shrink_wrap::Error> {
                const VARIANTS: &[$name] = &[$($name::$variant),+];
                let number = rd.read_unib32()?;
                ::core::result::Result::Ok(
                    *VARIANTS
                        .get(number as usize)
                        .ok_or($crate::__private::shrink_wrap::Error::EnumFutureVersionOrMalformedData)?,
                )
            }
        }
    };
}
