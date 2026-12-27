//! Constant answers of a firmware, encoded by its build script (SRV-121): [`Answers`] writes a Rust file with one
//! `wire_weaver::Encoded` per value, made by the ordinary encoder on the build machine. A handler returns such a const
//! in place of the value, so the firmware links neither the value nor the encoder of its type.
//!
//! [`encode_answers!`](crate::encode_answers) is the way in. Its values are ordinary Rust, a table included. The API
//! crate stands under `[build-dependencies]` as it does under `[dependencies]`: the same version, the same features. A
//! firmware built with another type than the script does not compile, as the [wire hash](WireHash) of the type goes with
//! the bytes. Cargo runs the script again whenever the API crate changes.

use core::fmt::Write;
use shrink_wrap::wire_hash::WireHash;
use shrink_wrap::{DeserializeShrinkWrap, Error as ShrinkWrapError, SerializeShrinkWrap};
use std::path::PathBuf;

/// The longest value a build script encodes: far above what a link carries in one message.
const ENCODED_LEN_MAX: usize = 1 << 20;
/// The buffer an encoder gets first, doubled until the value fits.
const ENCODED_LEN_FIRST: usize = 1 << 10;

/// Why a build script could not write the answers.
#[derive(Debug)]
pub enum AnswersError {
    /// The value `name` does not encode, or is longer than 1 MiB.
    Encode {
        /// The const's name.
        name: &'static str,
        /// What the encoder refused.
        source: ShrinkWrapError,
    },
    /// The bytes of `name` do not decode: the value breaks a rule of its type, such as the length of a `MaxLen`.
    Decode {
        /// The const's name.
        name: &'static str,
        /// What the decoder refused.
        source: ShrinkWrapError,
    },
    /// `name`, decoded from its bytes, encodes to other bytes.
    Differs {
        /// The const's name.
        name: &'static str,
    },
    /// A type inside that of `name` has a hand-written encoder and no `WireHash`: the firmware could not check that its
    /// type is the same.
    NoWireHash {
        /// The const's name.
        name: &'static str,
        /// The type of the answer.
        ty: String,
    },
    /// `OUT_DIR` is not set: Cargo sets it for a build script only.
    NoOutDir,
    /// The file could not be written.
    Write {
        /// The file.
        path: PathBuf,
        /// What the system refused.
        source: std::io::Error,
    },
}

impl std::fmt::Display for AnswersError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AnswersError::Encode { name, source } => {
                write!(f, "the answer {name} does not encode: {source:?}")
            }
            AnswersError::Decode { name, source } => write!(
                f,
                "the answer {name} breaks a rule of its type, its bytes do not decode: {source:?}"
            ),
            AnswersError::Differs { name } => {
                write!(f, "the answer {name} encodes to other bytes once decoded")
            }
            AnswersError::NoWireHash { name, ty } => write!(
                f,
                "the answer {name}: a type inside `{ty}` has a hand-written encoder and no `WireHash`, so the \
                 firmware could not check that its type is the same; implement `shrink_wrap::wire_hash::WireHash`"
            ),
            AnswersError::NoOutDir => {
                write!(
                    f,
                    "OUT_DIR is not set: Cargo sets it for a build script only"
                )
            }
            AnswersError::Write { path, source } => write!(f, "{}: {source}", path.display()),
        }
    }
}

impl std::error::Error for AnswersError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            AnswersError::Write { source, .. } => Some(source),
            AnswersError::Encode { .. }
            | AnswersError::Decode { .. }
            | AnswersError::NoWireHash { .. }
            | AnswersError::NoOutDir
            | AnswersError::Differs { .. } => None,
        }
    }
}

/// The Rust source of the answers encoded so far. [`encode_answers!`](crate::encode_answers) fills and writes it.
#[derive(Debug, Default)]
pub struct Answers {
    source: String,
}

impl Answers {
    /// No answers.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `pub const name: Encoded<ty>`, `ty` being the path the firmware names `T` by.
    ///
    /// # Errors
    ///
    /// When `value` does not encode, or its bytes do not give it back.
    pub fn one<T>(&mut self, name: &'static str, ty: &str, value: &T) -> Result<(), AnswersError>
    where
        T: SerializeShrinkWrap + DeserializeShrinkWrap<'static> + WireHash,
    {
        let encoded = encoded(name, ty, value)?;
        self.push(format_args!(
            "pub const {name}: ::wire_weaver::Encoded<{ty}> = {encoded};\n"
        ));
        Ok(())
    }

    /// Adds `pub static name: [Encoded<ty>; N]`, one for each of `values`.
    ///
    /// # Errors
    ///
    /// As [`one`](Self::one).
    pub fn list<T>(
        &mut self,
        name: &'static str,
        ty: &str,
        values: impl IntoIterator<Item = T>,
    ) -> Result<(), AnswersError>
    where
        T: SerializeShrinkWrap + DeserializeShrinkWrap<'static> + WireHash,
    {
        let items = values
            .into_iter()
            .map(|value| encoded(name, ty, &value))
            .collect::<Result<Vec<_>, _>>()?;
        self.push(format_args!(
            "pub static {name}: [::wire_weaver::Encoded<{ty}>; {}] = [{}];\n",
            items.len(),
            items.join(", ")
        ));
        Ok(())
    }

    /// The Rust source, to be included where the types' paths resolve.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Writes the source to the file `path`.
    ///
    /// # Errors
    ///
    /// When the file can't be written.
    pub fn write(&self, path: PathBuf) -> Result<(), AnswersError> {
        std::fs::write(&path, &self.source).map_err(|source| AnswersError::Write { path, source })
    }

    fn push(&mut self, item: std::fmt::Arguments<'_>) {
        self.source
            .write_fmt(item)
            .expect("writing to a String does not fail");
    }
}

/// `value` as the expression that makes its `Encoded` in the firmware.
fn encoded<T>(name: &'static str, ty: &str, value: &T) -> Result<String, AnswersError>
where
    T: SerializeShrinkWrap + DeserializeShrinkWrap<'static> + WireHash,
{
    let Some(hash) = T::WIRE_HASH else {
        return Err(AnswersError::NoWireHash {
            name,
            ty: ty.into(),
        });
    };
    let bytes = bytes_of(value).map_err(|source| AnswersError::Encode { name, source })?;
    // a type read from bytes keeps a reader of them; a build script ends soon after
    let bytes: &'static [u8] = bytes.leak();
    let back = T::from_ww_bytes(bytes).map_err(|source| AnswersError::Decode { name, source })?;
    let again = bytes_of(&back).map_err(|source| AnswersError::Encode { name, source })?;
    if again != bytes {
        return Err(AnswersError::Differs { name });
    }
    Ok(format!(
        "::wire_weaver::Encoded::from_build_script(&{bytes:?}, {hash:#x})"
    ))
}

fn bytes_of<T: SerializeShrinkWrap>(value: &T) -> Result<Vec<u8>, ShrinkWrapError> {
    let mut len = ENCODED_LEN_FIRST;
    loop {
        let mut buf = vec![0u8; len];
        match value.to_ww_bytes(&mut buf) {
            Ok(bytes) => return Ok(bytes.to_vec()),
            Err(e) if len >= ENCODED_LEN_MAX => return Err(e),
            Err(_) => len *= 2,
        }
    }
}

/// Encodes constant answers and writes them to a file in `OUT_DIR`, from a `build.rs`; gives
/// `Result<(), AnswersError>`.
///
/// `NAME: Type = value;` becomes `pub const NAME: Encoded<Type>`, and `NAME: [Type] = values;`, any iterator of them,
/// `pub static NAME: [Encoded<Type>; N]`. The type is written as the firmware names it where it includes the file, with
/// `'static` for its lifetime.
///
/// ```no_run
/// use wire_weaver_core::encode_answers;
///
/// encode_answers!("answers.rs";
///     GREETING: &'static str = "hello";
///     LEVELS: [u16] = [1, 2, 3].map(|n| n * 100);
/// )?;
/// # Ok::<(), wire_weaver_core::answers::AnswersError>(())
/// ```
#[macro_export]
macro_rules! encode_answers {
    (@add $answers:ident;) => {};
    (@add $answers:ident; $name:ident: [$ty:ty] = $values:expr; $($rest:tt)*) => {
        $answers.list::<$ty>(stringify!($name), stringify!($ty), $values)?;
        $crate::encode_answers!(@add $answers; $($rest)*);
    };
    (@add $answers:ident; $name:ident: $ty:ty = $value:expr; $($rest:tt)*) => {
        $answers.one::<$ty>(stringify!($name), stringify!($ty), &$value)?;
        $crate::encode_answers!(@add $answers; $($rest)*);
    };
    ($file:expr; $($items:tt)+) => {
        (|| -> ::core::result::Result<(), $crate::answers::AnswersError> {
            let mut answers = $crate::answers::Answers::new();
            $crate::encode_answers!(@add answers; $($items)+);
            let dir = ::std::env::var_os("OUT_DIR").ok_or($crate::answers::AnswersError::NoOutDir)?;
            answers.write(::std::path::PathBuf::from(dir).join($file))
        })()
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use shrink_wrap::MaxLen;

    #[test]
    fn answers_are_consts_of_their_type() {
        let mut answers = Answers::new();
        answers
            .one::<&'static str>("NAME", "&'static str", &"hi")
            .unwrap();
        answers.list::<u16>("LEVELS", "u16", [1, 2]).unwrap();
        let str_hash = <&'static str as WireHash>::WIRE_HASH.unwrap();
        let u16_hash = <u16 as WireHash>::WIRE_HASH.unwrap();
        let encoded = "::wire_weaver::Encoded::from_build_script";
        assert_eq!(
            answers.source(),
            format!(
                "pub const NAME: ::wire_weaver::Encoded<&'static str> = {encoded}(&[104, 105, 2], {str_hash:#x});\n\
                 pub static LEVELS: [::wire_weaver::Encoded<u16>; 2] = [{encoded}(&[1, 0], {u16_hash:#x}), \
                 {encoded}(&[2, 0], {u16_hash:#x})];\n"
            )
        );
    }

    #[test]
    fn a_type_without_a_hash_is_refused_by_name() {
        struct ByHand;
        impl SerializeShrinkWrap for ByHand {
            const ELEMENT_SIZE: shrink_wrap::ElementSize = shrink_wrap::ElementSize::SelfDescribing;
            fn ser_shrink_wrap(
                &self,
                _: &mut shrink_wrap::BufWriter,
            ) -> Result<(), ShrinkWrapError> {
                Ok(())
            }
        }
        impl DeserializeShrinkWrap<'_> for ByHand {
            const ELEMENT_SIZE: shrink_wrap::ElementSize = shrink_wrap::ElementSize::SelfDescribing;
            fn des_shrink_wrap(_: &mut shrink_wrap::BufReader) -> Result<Self, ShrinkWrapError> {
                Ok(ByHand)
            }
        }
        impl<L> WireHash<L> for ByHand {
            const WIRE_HASH: Option<u64> = None;
        }
        let error = Answers::new().one("HAND", "ByHand", &ByHand).unwrap_err();
        assert!(error.to_string().contains("inside `ByHand`"), "{error}");
    }

    #[test]
    fn a_value_that_breaks_its_type_is_refused() {
        let long: MaxLen<&'static str, 2> = MaxLen::new_unchecked("abc");
        let error = Answers::new()
            .one("LONG", "MaxLen<&'static str, 2>", &long)
            .unwrap_err();
        assert!(error.to_string().contains("LONG"), "{error}");
        assert!(!matches!(error, AnswersError::Differs { .. }), "{error}");
    }

    #[test]
    fn a_long_value_gets_a_longer_buffer() {
        let text: &'static str = "x".repeat(ENCODED_LEN_FIRST * 3).leak();
        let mut answers = Answers::new();
        answers.one("TEXT", "&'static str", &text).unwrap();
        assert!(answers.source().len() > text.len());
    }
}
