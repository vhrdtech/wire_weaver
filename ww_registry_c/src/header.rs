//! The header against the code behind it: every call, type and number is in both and the same.

use core::ffi::{c_char, c_void};
use std::collections::{BTreeMap, BTreeSet};

use ww_registry::{NumberType, SetupErrorKind};

use crate::raw::{Plain, TYPES};
use crate::*;

const HEADER: &str = include_str!("../include/ww_registry.h");

/// The sources with calls of the header.
const SOURCES: [&str; 7] = [
    include_str!("app.rs"),
    include_str!("choice.rs"),
    include_str!("method.rs"),
    include_str!("property.rs"),
    include_str!("server.rs"),
    include_str!("stream.rs"),
    include_str!("text.rs"),
];

/// What the firmware gives to the library.
const PORT: [(&str, &str); 3] = [
    ("ww_port_lock", "uint32_t ()"),
    ("ww_port_unlock", "void (uint32_t)"),
    ("ww_port_panic", "void ()"),
];

/// A Rust type as the header writes it.
trait InC {
    const NAME: &'static str;
}

macro_rules! in_c {
    ($($ty:ty => $name:literal;)*) => {$(
        impl InC for $ty {
            const NAME: &'static str = $name;
        }
    )*};
}

in_c! {
    () => "void";
    bool => "bool";
    u8 => "uint8_t";
    u16 => "uint16_t";
    u32 => "uint32_t";
    u64 => "uint64_t";
    usize => "size_t";
    i8 => "int8_t";
    i16 => "int16_t";
    i32 => "int32_t";
    i64 => "int64_t";
    f32 => "float";
    f64 => "double";
    *mut bool => "bool *";
    *mut u8 => "uint8_t *";
    *mut u16 => "uint16_t *";
    *mut u32 => "uint32_t *";
    *mut u64 => "uint64_t *";
    *mut i16 => "int16_t *";
    *mut i32 => "int32_t *";
    *mut i64 => "int64_t *";
    *mut f32 => "float *";
    *mut f64 => "double *";
    *const u8 => "const uint8_t *";
    *mut c_void => "void *";
    *mut WwApp => "ww_app *";
    *mut WwCall => "ww_call *";
    Option<WwSend> => "ww_send";
    Option<WwCallback> => "ww_callback";
    Option<WwFunction> => "ww_function";
}

/// `char` and `int8_t` may be one type of Rust, so pointers to them go by these.
struct Chars;
struct ConstChars;
struct SignedByte;

in_c! {
    Chars => "char *";
    ConstChars => "const char *";
    SignedByte => "int8_t *";
}

macro_rules! rust_type {
    (chars) => { *mut c_char };
    (const_chars) => { *const c_char };
    (signed_byte) => { *mut i8 };
    ($ty:ty) => { $ty };
}

macro_rules! c_name {
    (chars) => {
        Chars::NAME
    };
    (const_chars) => {
        ConstChars::NAME
    };
    (signed_byte) => {
        SignedByte::NAME
    };
    ($ty:ty) => {
        <$ty as InC>::NAME
    };
}

/// Each call by its name with its types in C; doesn't compile when the call has other types.
macro_rules! signatures {
    ($($name:ident($($arg:tt)*) -> $ret:ty;)*) => {
        BTreeMap::from([$((stringify!($name), signatures!(@ $name, $ret, [] $($arg)*)),)*])
    };
    (@ $name:ident, $ret:ty, [$(($($done:tt)*))*]) => {{
        let _: unsafe extern "C" fn($(rust_type!($($done)*)),*) -> $ret = $name;
        let arguments: &[&str] = &[$(c_name!($($done)*)),*];
        format!("{} ({})", <$ret as InC>::NAME, arguments.join(", "))
    }};
    (@ $name:ident, $ret:ty, [$($done:tt)*] ($($next:tt)*) $($rest:tt)*) => {
        signatures!(@ $name, $ret, [$($done)* ($($next)*)] $($rest)*)
    };
}

type App = *mut WwApp;
type CallAt = *mut WwCall;
type Memory = *mut c_void;

/// The calls as Rust has them.
fn calls() -> BTreeMap<&'static str, String> {
    signatures! {
        ww_new((Memory) (usize) (usize) (const_chars)) -> *mut WwApp;
        ww_property_bool((App) (const_chars) (*mut bool)) -> u8;
        ww_property_u8((App) (const_chars) (*mut u8) (const_chars)) -> u8;
        ww_property_u16((App) (const_chars) (*mut u16) (const_chars)) -> u8;
        ww_property_u32((App) (const_chars) (*mut u32) (const_chars)) -> u8;
        ww_property_u64((App) (const_chars) (*mut u64) (const_chars)) -> u8;
        ww_property_i8((App) (const_chars) (signed_byte) (const_chars)) -> u8;
        ww_property_i16((App) (const_chars) (*mut i16) (const_chars)) -> u8;
        ww_property_i32((App) (const_chars) (*mut i32) (const_chars)) -> u8;
        ww_property_i64((App) (const_chars) (*mut i64) (const_chars)) -> u8;
        ww_property_f32((App) (const_chars) (*mut f32) (const_chars)) -> u8;
        ww_property_f64((App) (const_chars) (*mut f64) (const_chars)) -> u8;
        ww_property_text((App) (const_chars) (chars) (usize)) -> u8;
        ww_property_choice((App) (const_chars) (*mut u8) (const_chars) (const_chars)) -> u8;
        ww_method((App) (const_chars) (Option<WwCallback>) (Memory)) -> u8;
        ww_method_in_interrupt((App) (const_chars) (Option<WwCallback>) (Memory)) -> u8;
        ww_method_with((App) (const_chars) (Option<WwFunction>) (Memory) (const_chars)) -> u8;
        ww_method_with_in_interrupt(
            (App) (const_chars) (Option<WwFunction>) (Memory) (const_chars)
        ) -> u8;
        ww_argument((App) (u8) (const_chars)) -> u8;
        ww_argument_text((App) (usize)) -> u8;
        ww_argument_choice((App) (const_chars) (const_chars)) -> u8;
        ww_returns((App) (u8) (const_chars)) -> u8;
        ww_returns_text((App) (usize)) -> u8;
        ww_returns_choice((App) (const_chars) (const_chars)) -> u8;
        ww_arg_bool((CallAt) (usize) (*mut bool)) -> u8;
        ww_arg_u8((CallAt) (usize) (*mut u8)) -> u8;
        ww_arg_u16((CallAt) (usize) (*mut u16)) -> u8;
        ww_arg_u32((CallAt) (usize) (*mut u32)) -> u8;
        ww_arg_u64((CallAt) (usize) (*mut u64)) -> u8;
        ww_arg_i8((CallAt) (usize) (signed_byte)) -> u8;
        ww_arg_i16((CallAt) (usize) (*mut i16)) -> u8;
        ww_arg_i32((CallAt) (usize) (*mut i32)) -> u8;
        ww_arg_i64((CallAt) (usize) (*mut i64)) -> u8;
        ww_arg_f32((CallAt) (usize) (*mut f32)) -> u8;
        ww_arg_f64((CallAt) (usize) (*mut f64)) -> u8;
        ww_arg_text((CallAt) (usize) (chars) (usize)) -> u8;
        ww_arg_choice((CallAt) (usize) (*mut u8)) -> u8;
        ww_return_bool((CallAt) (bool)) -> u8;
        ww_return_u8((CallAt) (u8)) -> u8;
        ww_return_u16((CallAt) (u16)) -> u8;
        ww_return_u32((CallAt) (u32)) -> u8;
        ww_return_u64((CallAt) (u64)) -> u8;
        ww_return_i8((CallAt) (i8)) -> u8;
        ww_return_i16((CallAt) (i16)) -> u8;
        ww_return_i32((CallAt) (i32)) -> u8;
        ww_return_i64((CallAt) (i64)) -> u8;
        ww_return_f32((CallAt) (f32)) -> u8;
        ww_return_f64((CallAt) (f64)) -> u8;
        ww_return_text((CallAt) (const_chars)) -> u8;
        ww_return_choice((CallAt) (u8)) -> u8;
        ww_refuse((CallAt) (const_chars)) -> u8;
        ww_stream((App) (const_chars) (Memory) (usize) (u8) (const_chars)) -> u8;
        ww_batched((App) (u16)) -> u8;
        ww_push_bool((Memory) (bool)) -> u8;
        ww_push_u8((Memory) (u8)) -> u8;
        ww_push_u16((Memory) (u16)) -> u8;
        ww_push_u32((Memory) (u32)) -> u8;
        ww_push_u64((Memory) (u64)) -> u8;
        ww_push_i8((Memory) (i8)) -> u8;
        ww_push_i16((Memory) (i16)) -> u8;
        ww_push_i32((Memory) (i32)) -> u8;
        ww_push_i64((Memory) (i64)) -> u8;
        ww_push_f32((Memory) (f32)) -> u8;
        ww_push_f64((Memory) (f64)) -> u8;
        ww_dropped((Memory)) -> u32;
        ww_doc((App) (const_chars)) -> u8;
        ww_read_only((App)) -> u8;
        ww_range_f32((App) (f32) (f32)) -> u8;
        ww_range_f64((App) (f64) (f64)) -> u8;
        ww_range_i64((App) (i64) (i64)) -> u8;
        ww_range_u64((App) (u64) (u64)) -> u8;
        ww_start((App) (Option<WwSend>) (Memory)) -> u8;
        ww_start_serial((App) (Option<WwSend>) (Memory)) -> u8;
        ww_start_udp((App) (Option<WwSend>) (Memory) (*mut u8) (usize)) -> u8;
        ww_received((App) (*const u8) (usize) (u64)) -> u8;
        ww_poll((App) (u64)) -> u8;
        ww_is_connected((App)) -> bool;
        ww_run((App)) -> u8;
    }
}

/// The header without comments.
fn code() -> String {
    let mut code = String::new();
    let mut left = HEADER;
    while let Some((before, comment)) = left.split_once("/*") {
        code.push_str(before);
        left = comment.split_once("*/").expect("a comment ends").1;
    }
    code + left
}

/// The declarations with a list of arguments, by name: `uint8_t (ww_app *, const char *)`.
fn declarations() -> BTreeMap<String, String> {
    let code = code();
    let mut lines = Vec::new();
    let mut is_macro = false;
    for line in code.lines() {
        // a macro goes on after a backslash
        if !is_macro && !line.starts_with('#') && !line.contains("extern \"C\"") && line != "}" {
            lines.push(line.trim());
        }
        is_macro = (is_macro || line.starts_with('#')) && line.ends_with('\\');
    }
    let code = lines.join(" ");
    let mut found = BTreeMap::new();
    for declaration in code.split(';') {
        let declaration = declaration.trim().trim_start_matches("typedef ");
        let Some(declaration) = declaration.strip_suffix(')') else {
            continue;
        };
        let (head, arguments) = declaration.rsplit_once('(').expect("a list of arguments");
        // of a type: `bool (*ww_send)`
        let head = head.replace("(*", " ").replace(')', "");
        let (ret, name) = without_name(&head);
        let arguments = match arguments {
            "void" => String::new(),
            list => {
                let types = list.split(',').map(|argument| without_name(argument).0);
                types.collect::<Vec<_>>().join(", ")
            }
        };
        let before = found.insert(name, format!("{ret} ({arguments})"));
        assert!(before.is_none(), "declared twice: {declaration}");
    }
    found
}

/// `const char *name` as its type and its name.
fn without_name(argument: &str) -> (String, String) {
    let argument = argument.trim();
    let ty = argument.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
    let name = argument.strip_prefix(ty).unwrap_or_default();
    let ty = ty.split_whitespace().collect::<Vec<_>>().join(" ");
    (ty, name.to_owned())
}

/// The numbers the header defines by a literal.
fn numbers() -> BTreeMap<String, usize> {
    let code = code();
    let defines = code
        .lines()
        .filter_map(|line| line.strip_prefix("#define "));
    let numbers = defines.filter_map(|line| {
        let (name, value) = line.split_once(' ')?;
        Some((name.to_owned(), value.trim().parse().ok()?))
    });
    numbers.collect()
}

#[test]
fn the_calls_are_the_same() {
    let mut declared = declarations();
    for (name, expected) in PORT {
        assert_eq!(declared.remove(name).as_deref(), Some(expected), "{name}");
    }
    // these fail to compile with other types
    let _: fn(WwSend) -> unsafe extern "C" fn(Memory, *const u8, usize) -> bool = |send| send;
    let _: fn(WwCallback) -> unsafe extern "C" fn(Memory) = |run| run;
    let _: fn(WwFunction) -> unsafe extern "C" fn(Memory, CallAt) = |run| run;
    for (name, expected) in [
        ("ww_send", "bool (void *, const uint8_t *, size_t)"),
        ("ww_callback", "void (void *)"),
        ("ww_function", "void (void *, ww_call *)"),
    ] {
        assert_eq!(declared.remove(name).as_deref(), Some(expected), "{name}");
    }

    let calls = calls();
    let missing: Vec<_> = calls
        .keys()
        .filter(|name| !declared.contains_key(**name))
        .collect();
    assert!(missing.is_empty(), "not in the header: {missing:?}");
    for (name, declared) in &declared {
        assert_eq!(calls.get(name.as_str()), Some(declared), "{name}");
    }
}

/// A call that is only in the code would be in neither list of the other test.
#[test]
fn every_call_of_the_code_is_checked() {
    let written: BTreeSet<&str> = SOURCES
        .iter()
        .flat_map(|source| source.split("fn ww_").skip(1))
        .map(|rest| {
            let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            rest.get(..end.unwrap_or(rest.len())).unwrap_or_default()
        })
        .collect();
    let calls = calls();
    let checked: BTreeSet<&str> = calls
        .keys()
        .filter_map(|name| name.strip_prefix("ww_"))
        .collect();
    assert_eq!(written, checked);
}

#[test]
fn the_numbers_are_the_same() {
    let plain = |plain: Plain| {
        TYPES
            .iter()
            .position(|other| *other == plain)
            .expect("every type is in the list")
    };
    let number = |base| plain(Plain::Number(base));
    let expected = [
        ("WW_OK", usize::from(WW_OK)),
        ("WW_TABLE_FULL", SetupErrorKind::TableFull as usize),
        ("WW_DUPLICATE_NAME", SetupErrorKind::DuplicateName as usize),
        ("WW_BAD_NAME", SetupErrorKind::BadName as usize),
        ("WW_BAD_RANGE", SetupErrorKind::BadRange as usize),
        ("WW_BAD_ARGUMENTS", SetupErrorKind::BadArguments as usize),
        ("WW_UNKNOWN_UNIT", SetupErrorKind::UnknownUnit as usize),
        ("WW_MODEL_TOO_LONG", SetupErrorKind::ModelTooLong as usize),
        ("WW_TOO_MANY_TYPES", SetupErrorKind::TooManyTypes as usize),
        ("WW_UNSUPPORTED", SetupErrorKind::Unsupported as usize),
        ("WW_CALL_TOO_LONG", SetupErrorKind::CallTooLong as usize),
        (
            "WW_DUPLICATE_STREAM",
            SetupErrorKind::DuplicateStream as usize,
        ),
        ("WW_NULL", WW_NULL.into()),
        ("WW_BAD_TEXT", WW_BAD_TEXT.into()),
        ("WW_BUSY", WW_BUSY.into()),
        ("WW_WRONG_TIME", WW_WRONG_TIME.into()),
        ("WW_BAD_LENGTH", WW_BAD_LENGTH.into()),
        ("WW_BAD_TYPE", WW_BAD_TYPE.into()),
        ("WW_QUEUE_FULL", WW_QUEUE_FULL.into()),
        ("WW_BOOL", plain(Plain::Bool)),
        ("WW_U8", number(NumberType::U8)),
        ("WW_U16", number(NumberType::U16)),
        ("WW_U32", number(NumberType::U32)),
        ("WW_U64", number(NumberType::U64)),
        ("WW_I8", number(NumberType::I8)),
        ("WW_I16", number(NumberType::I16)),
        ("WW_I32", number(NumberType::I32)),
        ("WW_I64", number(NumberType::I64)),
        ("WW_F32", number(NumberType::F32)),
        ("WW_F64", number(NumberType::F64)),
        ("WW_PACKET_LEN_MAX", WW_PACKET_LEN_MAX),
        ("WW_DATAGRAM_LEN_MAX", WW_DATAGRAM_LEN_MAX),
        ("WW_TEXT_SIZE_MAX", WW_TEXT_SIZE_MAX),
        ("WW_CALLS", ww_registry::CALLS),
        ("WW_UDP_BUFFERS_LEN", crate::server::UDP_BUFFERS_LEN),
    ];
    let expected = expected.map(|(name, value)| (name.to_owned(), value));
    assert_eq!(numbers(), BTreeMap::from(expected));
}

/// The lengths the header computes from the size of a pointer, and the items an enum and a method take.
#[test]
fn the_formulas_are_the_same() {
    let header = code();
    let formula = |per_app: usize, per_pointer: usize| per_app + per_pointer * size_of::<usize>();
    for (line, ours, theirs) in [
        (
            "#define WW_APP_LEN (1920 + 192 * sizeof(void *))",
            crate::app::APP_LEN,
            formula(1920, 192),
        ),
        (
            "#define WW_ITEM_LEN (64 + 24 * sizeof(void *))",
            crate::app::ITEM_LEN,
            formula(64, 24),
        ),
        (
            "#define WW_STREAM_LEN (32 + 16 * sizeof(void *))",
            crate::stream::STREAM_LEN,
            formula(32, 16),
        ),
        (
            "#define WW_ITEMS_CHOICE(names) (2 + ((names) + 3) / 4)",
            crate::choice::NAMES_PER_ITEM,
            4,
        ),
    ] {
        assert!(header.contains(line), "the header has another {line}");
        assert_eq!(ours, theirs, "{line}");
    }
}
