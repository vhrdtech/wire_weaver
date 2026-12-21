//! `ww-wasm-compare A.wasm B.wasm`: whether two builds of the same guest module agree on the parts that don't
//! depend on how a host's LLVM ordered or inlined functions: imports and exports by module, name and kind (not by
//! index: a different function count renumbers those), the active data segments (offset and bytes) and the
//! `ww_model` custom section, byte for byte. Works on a raw `cargo build` output or an already wasefire-prepared
//! one (it only reads the sections it names; `ww-wasm-prepare` only appends its own trailing custom section).
//!
//! `--host HOST --canonical-host CANON` before the two paths: on `HOST == CANON` (the committed images' build
//! host) requires the two files to be byte for byte identical instead, since LLVM's own ordering is then not a
//! variable; elsewhere it prints why it checks fewer parts and falls back to the above.
//!
//! See [Wasm in a slot](../../../../docs/advanced/wasm_slot.md) for why these two builds can disagree at all.

use std::process::ExitCode;

const MAGIC: &[u8; 4] = b"\0asm";
const VERSION: &[u8; 4] = &[1, 0, 0, 0];
const SECTION_CUSTOM: u8 = 0;
const SECTION_IMPORT: u8 = 2;
const SECTION_EXPORT: u8 = 7;
const SECTION_DATA: u8 = 11;
const MODEL_SECTION: &[u8] = b"ww_model";

struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Option<u8> {
        let (first, rest) = self.bytes.split_first()?;
        self.bytes = rest;
        Some(*first)
    }

    /// An unsigned LEB128 of at most 32 bits.
    fn u32(&mut self) -> Option<u32> {
        let mut value = 0u32;
        for shift in (0..35).step_by(7) {
            let byte = self.byte()?;
            value |= u32::from(byte & 0x7f).checked_shl(shift)?;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }

    fn take(&mut self, len: u32) -> Option<&'a [u8]> {
        let len = usize::try_from(len).ok()?;
        let (taken, rest) = self.bytes.split_at_checked(len)?;
        self.bytes = rest;
        Some(taken)
    }

    fn name(&mut self) -> Option<&'a [u8]> {
        let len = self.u32()?;
        self.take(len)
    }

    /// Skips a limits descriptor (a table's or memory's): a flag byte, a min, and a max if the flag says so.
    fn skip_limits(&mut self) -> Option<()> {
        let flag = self.byte()?;
        self.u32()?;
        if flag == 1 {
            self.u32()?;
        }
        Some(())
    }

    /// A constant expression's raw bytes (an active data segment's offset), up to and including its `end` (0x0B)
    /// opcode. Every opcode such an offset uses (`i32.const`, `i64.const`, `global.get`) takes exactly one LEB128
    /// operand, which is all this needs to skip to find the end.
    fn const_expr(&mut self) -> Option<&'a [u8]> {
        let start = self.bytes;
        loop {
            let op = self.byte()?;
            if op == 0x0B {
                break;
            }
            self.u32()?;
        }
        let len = start.len() - self.bytes.len();
        Some(&start[..len])
    }
}

/// The sections of `wasm` as (id, contents), in file order.
fn sections(wasm: &[u8]) -> Option<impl Iterator<Item = (u8, &[u8])>> {
    let rest = wasm.strip_prefix(MAGIC)?.strip_prefix(VERSION)?;
    let mut reader = Reader { bytes: rest };
    Some(std::iter::from_fn(move || {
        let id = reader.byte()?;
        let len = reader.u32()?;
        let contents = reader.take(len)?;
        Some((id, contents))
    }))
}

/// One import or export, by name and kind: `0` func, `1` table, `2` memory, `3` global. The index each also
/// carries (a type, table, memory or function index) is exactly what a different function count renumbers, so
/// it's never part of this comparison.
#[derive(Debug, PartialEq, Eq, Clone)]
struct Entry<'a> {
    module: Option<&'a [u8]>,
    name: &'a [u8],
    kind: u8,
}

fn imports(contents: &[u8]) -> Option<Vec<Entry<'_>>> {
    let mut reader = Reader { bytes: contents };
    let count = reader.u32()?;
    (0..count)
        .map(|_| {
            let module = reader.name()?;
            let name = reader.name()?;
            let kind = reader.byte()?;
            match kind {
                0 => {
                    reader.u32()?; // typeidx
                }
                1 => {
                    reader.byte()?; // reftype
                    reader.skip_limits()?;
                }
                2 => reader.skip_limits()?,
                3 => {
                    reader.byte()?; // valtype
                    reader.byte()?; // mutability
                }
                _ => return None,
            }
            Some(Entry {
                module: Some(module),
                name,
                kind,
            })
        })
        .collect()
}

fn exports(contents: &[u8]) -> Option<Vec<Entry<'_>>> {
    let mut reader = Reader { bytes: contents };
    let count = reader.u32()?;
    (0..count)
        .map(|_| {
            let name = reader.name()?;
            let kind = reader.byte()?;
            reader.u32()?; // the index: dropped, it's what a different function count renumbers
            Some(Entry {
                module: None,
                name,
                kind,
            })
        })
        .collect()
}

/// An active data segment's offset expression and bytes (the init of a `static`, including the guest's own
/// `ww_model` copy in linear memory). A passive segment (flag 1) has no offset.
#[derive(Debug, PartialEq, Eq)]
struct Data<'a> {
    flag: u32,
    memory: Option<u32>,
    offset: Option<&'a [u8]>,
    bytes: &'a [u8],
}

fn data_segments(contents: &[u8]) -> Option<Vec<Data<'_>>> {
    let mut reader = Reader { bytes: contents };
    let count = reader.u32()?;
    (0..count)
        .map(|_| {
            let flag = reader.u32()?;
            let memory = if flag == 2 { Some(reader.u32()?) } else { None };
            let offset = if flag != 1 {
                Some(reader.const_expr()?)
            } else {
                None
            };
            let len = reader.u32()?;
            let bytes = reader.take(len)?;
            Some(Data {
                flag,
                memory,
                offset,
                bytes,
            })
        })
        .collect()
}

/// The parts of a module that don't depend on how its host's backend ordered or inlined functions.
#[derive(Debug, PartialEq, Eq)]
struct HostIndependentParts<'a> {
    imports: Vec<Entry<'a>>,
    exports: Vec<Entry<'a>>,
    data: Vec<Data<'a>>,
    model: &'a [u8],
}

fn host_independent_parts(wasm: &[u8]) -> Option<HostIndependentParts<'_>> {
    let mut imports_contents = None;
    let mut exports_contents = None;
    let mut data_contents = None;
    let mut model = None;
    for (id, contents) in sections(wasm)? {
        match id {
            SECTION_IMPORT => imports_contents = Some(contents),
            SECTION_EXPORT => exports_contents = Some(contents),
            SECTION_DATA => data_contents = Some(contents),
            SECTION_CUSTOM => {
                let mut reader = Reader { bytes: contents };
                if reader.name()? == MODEL_SECTION {
                    if model.is_some() {
                        return None; // more than one ww_model section
                    }
                    model = Some(reader.bytes);
                }
            }
            _ => {}
        }
    }
    Some(HostIndependentParts {
        imports: imports_contents.map_or(Some(Vec::new()), imports)?,
        exports: exports_contents.map_or(Some(Vec::new()), exports)?,
        data: data_contents.map_or(Some(Vec::new()), data_segments)?,
        model: model?,
    })
}

/// `require_exact`: the caller is on the committed images' build host, where LLVM's own ordering is not a
/// variable, so the two files must be byte for byte identical; off that host only the host-independent parts
/// (imports, exports, data segments, the `ww_model` section) can be compared.
fn run(a_path: &str, b_path: &str, require_exact: bool) -> Result<(), String> {
    let a_bytes = std::fs::read(a_path).map_err(|e| format!("{a_path}: {e}"))?;
    let b_bytes = std::fs::read(b_path).map_err(|e| format!("{b_path}: {e}"))?;
    if require_exact {
        return if a_bytes == b_bytes {
            Ok(())
        } else {
            Err(format!(
                "{a_path} and {b_path} are not byte for byte identical"
            ))
        };
    }
    let a = host_independent_parts(&a_bytes)
        .ok_or_else(|| format!("{a_path}: not a module with a ww_model section"))?;
    let b = host_independent_parts(&b_bytes)
        .ok_or_else(|| format!("{b_path}: not a module with a ww_model section"))?;
    if a.imports != b.imports {
        return Err(format!(
            "imports differ:\n  {a_path}: {:?}\n  {b_path}: {:?}",
            a.imports, b.imports
        ));
    }
    if a.exports != b.exports {
        return Err(format!(
            "exports differ:\n  {a_path}: {:?}\n  {b_path}: {:?}",
            a.exports, b.exports
        ));
    }
    if a.data != b.data {
        return Err(format!(
            "data segments differ between {a_path} and {b_path}"
        ));
    }
    if a.model != b.model {
        return Err(format!(
            "the ww_model custom section differs between {a_path} and {b_path}"
        ));
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (a_path, b_path, require_exact) = match args.as_slice() {
        [a_path, b_path] => (a_path, b_path, false),
        [h, host, c, canon, a_path, b_path] if h == "--host" && c == "--canonical-host" => {
            let require_exact = host == canon;
            if !require_exact {
                eprintln!(
                    "ww-wasm-compare: host {host} is not {canon}, so comparing only the parts that don't depend \
                     on the backend's function ordering (docs/advanced/wasm_slot.md); the byte-for-byte check \
                     runs in CI on {canon}."
                );
            }
            (a_path, b_path, require_exact)
        }
        _ => {
            eprintln!("usage: ww-wasm-compare [--host HOST --canonical-host CANON] A.wasm B.wasm");
            return ExitCode::FAILURE;
        }
    };
    match run(a_path, b_path, require_exact) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(sections: &[(u8, &[u8])]) -> Vec<u8> {
        let mut wasm = b"\0asm\x01\0\0\0".to_vec();
        for (id, contents) in sections {
            wasm.push(*id);
            wasm.push(u8::try_from(contents.len()).unwrap());
            wasm.extend_from_slice(contents);
        }
        wasm
    }

    fn custom(name: &[u8], data: &[u8]) -> Vec<u8> {
        let mut contents = vec![u8::try_from(name.len()).unwrap()];
        contents.extend_from_slice(name);
        contents.extend_from_slice(data);
        contents
    }

    /// One func import ("ww", "event", typeidx 0), one func export ("ww_process", funcidx), one active data
    /// segment at offset 0 and the model, matching what `wasm_module` actually emits.
    fn fixture(export_funcidx: u8) -> Vec<u8> {
        let import = [1, 2, b'w', b'w', 5, b'e', b'v', b'e', b'n', b't', 0, 0];
        let export = [
            1,
            10,
            b'w',
            b'w',
            b'_',
            b'p',
            b'r',
            b'o',
            b'c',
            b'e',
            b's',
            b's',
            0,
            export_funcidx,
        ];
        let data = [1, 0, 0x41, 0, 0x0B, 3, b'a', b'b', b'c'];
        let model = custom(MODEL_SECTION, b"model bytes");
        module(&[
            (SECTION_IMPORT, &import),
            (SECTION_EXPORT, &export),
            (SECTION_DATA, &data),
            (SECTION_CUSTOM, &model),
        ])
    }

    #[test]
    fn same_shape_different_function_index_matches() {
        let a = fixture(11);
        let b = fixture(34); // a different host renumbered this export's target function
        assert_eq!(host_independent_parts(&a), host_independent_parts(&b));
    }

    #[test]
    fn a_renamed_export_differs() {
        let a_bytes = fixture(11);
        let a = host_independent_parts(&a_bytes).unwrap();
        let renamed = [1, 8, b'w', b'w', b'_', b'o', b't', b'h', b'e', b'r', 0, 11];
        let model = custom(MODEL_SECTION, b"model bytes");
        let import = [1, 2, b'w', b'w', 5, b'e', b'v', b'e', b'n', b't', 0, 0];
        let b_bytes = module(&[
            (SECTION_IMPORT, &import),
            (SECTION_EXPORT, &renamed),
            (SECTION_CUSTOM, &model),
        ]);
        let b = host_independent_parts(&b_bytes).unwrap();
        assert_ne!(a.exports, b.exports);
    }

    #[test]
    fn a_changed_model_differs() {
        let a = fixture(11);
        let import = [1, 2, b'w', b'w', 5, b'e', b'v', b'e', b'n', b't', 0, 0];
        let export = [
            1, 10, b'w', b'w', b'_', b'p', b'r', b'o', b'c', b'e', b's', b's', 0, 11,
        ];
        let data = [1, 0, 0x41, 0, 0x0B, 3, b'a', b'b', b'c'];
        let other_model = custom(MODEL_SECTION, b"different model");
        let b = module(&[
            (SECTION_IMPORT, &import),
            (SECTION_EXPORT, &export),
            (SECTION_DATA, &data),
            (SECTION_CUSTOM, &other_model),
        ]);
        assert_ne!(host_independent_parts(&a), host_independent_parts(&b));
    }

    #[test]
    fn no_model_section_is_rejected() {
        assert_eq!(host_independent_parts(&module(&[])), None);
    }

    /// Writes `bytes` to a fresh path under the test's own scratch directory and returns it.
    fn write_scratch(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ww-wasm-compare-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn require_exact_passes_only_byte_identical_files() {
        let a = write_scratch("a.wasm", &fixture(11));
        let b_same = write_scratch("b_same.wasm", &fixture(11));
        let b_different = write_scratch("b_different.wasm", &fixture(34));
        assert!(run(a.to_str().unwrap(), b_same.to_str().unwrap(), true).is_ok());
        assert!(run(a.to_str().unwrap(), b_different.to_str().unwrap(), true).is_err());
    }

    #[test]
    fn without_require_exact_a_renumbered_export_still_matches() {
        let a = write_scratch("c_a.wasm", &fixture(11));
        let b = write_scratch("c_b.wasm", &fixture(34));
        assert!(run(a.to_str().unwrap(), b.to_str().unwrap(), false).is_ok());
    }
}
