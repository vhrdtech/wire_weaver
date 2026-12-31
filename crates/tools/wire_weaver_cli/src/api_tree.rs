//! Human-readable resource tree of an [ApiBundleOwned], shared by `ww introspect` and `ww api tree`.

use crate::untrusted::escape;
use console::style;
use shrink_wrap::ElementSize;
use std::collections::HashMap;
use std::fmt::Write;
use wire_weaver_client::ww_self::errors::{error_list_docs, fmt_error_list};
use wire_weaver_client::ww_self::visit::{self, Visit};
use wire_weaver_client::ww_self::{
    ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, ApiLevelLocationOwned, ApiLevelOwned, Delivery,
    FieldsOwned, FlowControl, GenericParamOwned, ItemEnumOwned, ItemStructOwned, Multiplicity,
    PropertyAccess, Repr, TypeLocationOwned, TypeOwned,
};

/// Render the resource tree starting from the bundle root, ending with a newline.
pub(crate) fn render(bundle: &ApiBundleOwned, skip_docs: bool) -> String {
    render_with_values(bundle, skip_docs, &HashMap::new())
}

/// [render], with `= value` after the `const` items in `values`, by resource ids from the root.
pub(crate) fn render_with_values(
    bundle: &ApiBundleOwned,
    skip_docs: bool,
    values: &HashMap<Vec<u32>, String>,
) -> String {
    let mut printer = TreePrinter {
        bundle,
        skip_docs,
        out: String::new(),
        prefix: String::new(),
        is_last: false,
        omitted: ids(&bundle.root_omitted),
        path: vec![],
        values,
        params: &[],
        level: None,
    };
    printer.header();
    printer.visit_api_level(&bundle.root);
    printer.detail();
    printer.out
}

/// Render all types the bundle refers to, in the order of their type index, ending with a newline.
pub(crate) fn render_types(bundle: &ApiBundleOwned, skip_docs: bool) -> String {
    let mut printer = TreePrinter {
        bundle,
        skip_docs,
        out: String::new(),
        prefix: String::new(),
        is_last: false,
        omitted: vec![],
        path: vec![],
        values: &HashMap::new(),
        params: &[],
        level: None,
    };
    printer.types();
    printer.out
}

/// One line describing the bundle contents: how many traits and types are included, and how many were left out.
pub(crate) fn summary(bundle: &ApiBundleOwned) -> String {
    let mut counter = Counter {
        bundle,
        resources: 0,
    };
    counter.visit_api_level(&bundle.root);
    let skipped_traits = bundle
        .traits
        .iter()
        .filter(|l| !matches!(l, ApiLevelLocationOwned::InLine { .. }))
        .count();
    let skipped_types = bundle
        .types
        .iter()
        .filter(|l| !matches!(l, TypeLocationOwned::InLine { .. }))
        .count();
    let mut s = format!(
        "{} resources, {} traits, {} types",
        counter.resources,
        bundle.traits.len(),
        bundle.types.len()
    );
    if skipped_traits + skipped_types > 0 {
        _ = write!(
            s,
            " ({skipped_traits} traits and {skipped_types} types not included)"
        );
    }
    s
}

struct TreePrinter<'a> {
    bundle: &'a ApiBundleOwned,
    skip_docs: bool,
    out: String,
    /// Tree guides drawn in front of the current level's items.
    prefix: String,
    /// Whether the item being visited is the last one of its level.
    is_last: bool,
    /// Ids of the current level's optional items the device leaves out (API-16).
    omitted: Vec<u32>,
    /// Resource ids from the root to the item being visited
    path: Vec<u32>,
    /// Values of `const` items read from a device, shown after their type
    values: &'a HashMap<Vec<u32>, String>,
    /// Parameters of the generic definition being printed, to name them in its fields (API-43).
    params: &'a [GenericParamOwned],
    /// The level whose items are being visited, for the `keyed!` companions of its arrays (EVO-78).
    level: Option<&'a ApiLevelOwned>,
}

fn ids(omitted: &Option<Vec<shrink_wrap::UNib32>>) -> Vec<u32> {
    omitted.iter().flatten().map(|id| id.0).collect()
}

impl<'a> Visit<'a> for TreePrinter<'a> {
    // Items are drawn by visit_api_item, which needs to know whether each one is last.
    // Level docs are shown by the header (root) or replaced by the item's own docs (nested traits).
    fn visit_api_level(&mut self, level: &'a ApiLevelOwned) {
        let parent = self.level.replace(level);
        for (idx, item) in level.items.iter().enumerate() {
            self.is_last = idx + 1 == level.items.len();
            self.visit_api_item(item);
        }
        self.level = parent;
    }

    fn visit_api_item(&mut self, item: &'a ApiItemOwned) {
        let is_last = self.is_last;
        self.path.push(item.id.0);
        self.guide(is_last);
        self.item_line(item);
        self.out.push('\n');

        let parent_prefix_len = self.prefix.len();
        self.prefix.push_str(if is_last { "   " } else { "│  " });
        self.visit_docs(&item.docs);
        self.error_list_docs(item);
        if let ApiItemKindOwned::Trait {
            trait_idx, omitted, ..
        } = &item.kind
            && let Some(location) = self.bundle.traits.get(trait_idx.0 as usize)
        {
            let parent_omitted = std::mem::replace(&mut self.omitted, ids(omitted));
            self.visit_api_level_location(location);
            self.omitted = parent_omitted;
        }
        self.prefix.truncate(parent_prefix_len);
        self.path.pop();
    }

    fn visit_docs(&mut self, docs: &'a Vec<String>) {
        self.doc_lines(docs);
    }
}

impl TreePrinter<'_> {
    fn doc_lines(&mut self, docs: &[String]) {
        if self.skip_docs {
            return;
        }
        for line in docs {
            let line = format!("/// {}", escape(line)).trim_end().to_string();
            _ = writeln!(
                self.out,
                "{}{}",
                style(&self.prefix).dim(),
                style(line).green().dim()
            );
        }
    }
}

impl TreePrinter<'_> {
    /// `# Errors` with each entry of the `#[errors(..)]` of a method, stream function or property and its variant's
    /// doc line (API-32), like the docs of the generated client.
    fn error_list_docs(&mut self, item: &ApiItemOwned) {
        let Some(errors) = item.kind.error_list() else {
            return;
        };
        let mut lines = vec![];
        if !item.docs.is_empty() {
            lines.push(String::new());
        }
        lines.push("# Errors".to_string());
        for (name, doc) in error_list_docs(errors, item.kind.err_ty(self.bundle), self.bundle) {
            let name = escape(&name);
            lines.push(match doc {
                Some(doc) => format!("- `{name}`: {}", escape(&doc)),
                None => format!("- `{name}`"),
            });
        }
        self.doc_lines(&lines);
    }

    /// The type of the device's common-error details with its variants, after the tree (CLT-93): what `InUse { by }`
    /// and the like can say. Nothing for a device without one.
    fn detail(&mut self) {
        let Some(detail) = &self.bundle.detail else {
            return;
        };
        _ = write!(
            self.out,
            "{} ",
            style("common error detail").true_color(0xCF, 0x8E, 0x6D)
        );
        match detail.get_in_line(self.bundle) {
            Ok(TypeOwned::Enum(item_enum)) => self.item_enum(item_enum),
            Ok(TypeOwned::Struct(item_struct)) => self.item_struct(item_struct),
            _ => _ = writeln!(self.out, "{}", self.ty(detail)),
        }
    }

    fn header(&mut self) {
        let root = &self.bundle.root;
        self.visit_docs(&root.docs);
        _ = write!(
            self.out,
            "{} {}",
            style("trait").true_color(0xCF, 0x8E, 0x6D),
            style(escape(&root.trait_name))
                .true_color(0x8D, 0x91, 0xDC)
                .bold()
        );
        if let Ok(version) = self.bundle.crate_version(root.crate_idx.0) {
            _ = write!(self.out, " {}", style(format!("{version:?}")).dim());
        }
        self.out.push('\n');
    }

    fn item_line(&mut self, item: &ApiItemOwned) {
        _ = write!(self.out, "{} ", style(item.id.0).dim());
        if let Some(optional) = &item.optional {
            let attr = match &optional.group {
                Some(group) => format!("#[optional({})] ", escape(group)),
                None => "#[optional] ".to_string(),
            };
            _ = write!(self.out, "{}", style(attr).dim());
        }
        if let Some(mode) = item.claim_mode(self.bundle) {
            _ = write!(
                self.out,
                "{}",
                style(format!("#[claim({})] ", mode.name())).dim()
            );
        }
        if let Some(lifecycle) = item.lifecycle(self.bundle) {
            let attr = format!("#[lifecycle({})] ", escape(&lifecycle.to_string()));
            _ = write!(self.out, "{}", style(attr).dim());
        }
        if let Some(meta) = &item.meta {
            for shares in &meta.shares {
                let mut args = vec![];
                if let Some(index) = shares.index {
                    args.push(format!("index = {}", index.0));
                }
                if !shares.pins.is_empty() {
                    args.push(format!("pins = \"{}\"", escape(&shares.pins.join(", "))));
                }
                if !shares.peripherals.is_empty() {
                    args.push(format!(
                        "peripherals = \"{}\"",
                        escape(&shares.peripherals.join(", "))
                    ));
                }
                let attr = format!("#[shares({})] ", args.join(", "));
                _ = write!(self.out, "{}", style(attr).dim());
            }
            if !meta.labels.is_empty() {
                let labels: Vec<_> = meta.labels.iter().map(|l| format!("{l:?}")).collect();
                let attr = format!("#[label({})] ", labels.join(", "));
                _ = write!(self.out, "{}", style(attr).dim());
            }
            if !meta.effects.is_empty() {
                let attr = format!("#[effect({})] ", meta.effects);
                _ = write!(self.out, "{}", style(attr).dim());
            }
            if meta.staged {
                _ = write!(self.out, "{}", style("#[staged] ").dim());
            }
            if let Some(safe) = &meta.safe {
                let attr = format!("#[safe({})] ", escape(&safe.to_string()));
                _ = write!(self.out, "{}", style(attr).dim());
            }
        }
        if let Some(errors) = item.kind.error_list() {
            let attr = format!("#[errors({})] ", escape(&fmt_error_list(errors)));
            _ = write!(self.out, "{}", style(attr).dim());
        }
        match &item.kind {
            ApiItemKindOwned::Method {
                args, return_ty, ..
            } => {
                _ = write!(self.out, "{} ", style("fn").blue());
                self.ident(item);
                self.out.push('(');
                for (idx, arg) in args.iter().enumerate() {
                    if idx > 0 {
                        self.out.push_str(", ");
                    }
                    _ = write!(self.out, "{}: {}", arg.ident, self.ty(&arg.ty));
                }
                self.out.push(')');
                if let Some(ty) = return_ty {
                    _ = write!(self.out, " -> {}", self.ty(ty));
                }
            }
            ApiItemKindOwned::Property {
                ty,
                access,
                write_err_ty,
                batched,
                ..
            } => {
                let batched = batched.is_some();
                let (access, observe) = match access {
                    PropertyAccess::Const => ("const", false),
                    PropertyAccess::ReadOnly { observe } => ("ro", *observe),
                    PropertyAccess::ReadWrite { observe } => ("rw", *observe),
                    PropertyAccess::WriteOnly => ("wo", false),
                };
                let kind = format!("{access} property");
                _ = write!(self.out, "{} ", style(kind).true_color(0xC7, 0x7D, 0xBB));
                self.ident(item);
                _ = write!(self.out, ": {}", self.ty(ty));
                if let Some(err_ty) = write_err_ty {
                    _ = write!(self.out, ", write error: {}", self.ty(err_ty));
                }
                if observe {
                    _ = write!(self.out, " {}", style("observable").dim());
                }
                if batched {
                    _ = write!(self.out, " {}", style("batched").dim());
                }
                if let Some(value) = self.values.get(&self.path) {
                    _ = write!(self.out, " = {value}");
                }
            }
            ApiItemKindOwned::Stream { ty, is_up } => {
                let kind = if *is_up { "stream" } else { "sink" };
                _ = write!(self.out, "{} ", style(kind).true_color(0x8C, 0xC8, 0xD4));
                self.ident(item);
                _ = write!(self.out, ": {}", self.ty(ty));
            }
            ApiItemKindOwned::FlowSink { ty, flow } => {
                let flow = match flow {
                    FlowControl::Credit => "#[credit] ",
                };
                _ = write!(self.out, "{}", style(flow).dim());
                _ = write!(self.out, "{} ", style("sink").true_color(0x8C, 0xC8, 0xD4));
                self.ident(item);
                _ = write!(self.out, ": {}", self.ty(ty));
            }
            ApiItemKindOwned::StreamFn {
                ty,
                delivery,
                args,
                return_ty,
                ..
            } => {
                let delivery = match delivery {
                    Delivery::Plain => "",
                    Delivery::Counted => "#[counted] ",
                    Delivery::Reliable => "#[reliable] ",
                };
                _ = write!(self.out, "{}", style(delivery).dim());
                _ = write!(
                    self.out,
                    "{} ",
                    style("stream").true_color(0x8C, 0xC8, 0xD4)
                );
                self.ident(item);
                let args: Vec<String> = args
                    .iter()
                    .map(|arg| format!("{}: {}", arg.ident, self.ty(&arg.ty)))
                    .collect();
                _ = write!(self.out, "({}): {}", args.join(", "), self.ty(ty));
                if let Some(return_ty) = return_ty {
                    _ = write!(self.out, " -> {}", self.ty(return_ty));
                }
            }
            ApiItemKindOwned::Trait { trait_idx, .. } => {
                _ = write!(self.out, "{} ", style("impl").true_color(0xCF, 0x8E, 0x6D));
                self.ident(item);
                _ = write!(self.out, ": {}", self.trait_name(trait_idx.0));
            }
            ApiItemKindOwned::Keys { of, key, .. } => {
                _ = write!(self.out, "{} ", style("keyed").true_color(0xCF, 0x8E, 0x6D));
                self.ident(item);
                let array = self
                    .level
                    .and_then(|level| level.items.iter().find(|i| i.id == *of))
                    .map_or_else(
                        || format!("<no item {}>", of.0),
                        |i| escape(&i.ident).into_owned(),
                    );
                _ = write!(self.out, ": {array} by {}", self.ty(key));
            }
            ApiItemKindOwned::Mount { expects, .. } => {
                _ = write!(self.out, "{} ", style("mount").true_color(0xCF, 0x8E, 0x6D));
                self.ident(item);
                if let Some(expects) = expects {
                    _ = write!(self.out, ": {}", escape(expects));
                }
            }
        }
        if let Some(since) = &item.since {
            _ = write!(self.out, " {}", style(format!("since {since:?}")).dim());
        }
        if self.omitted.contains(&item.id.0) {
            _ = write!(
                self.out,
                " {}",
                style("(left out by this device)").red().dim()
            );
        }
    }

    /// The key type of the array `item` of the current level, when a `keyed!` companion keys it (EVO-78).
    fn key_of(&self, item: &ApiItemOwned) -> Option<String> {
        self.level?.items.iter().find_map(|i| match &i.kind {
            ApiItemKindOwned::Keys { of, key, .. } if *of == item.id => Some(self.ty(key)),
            _ => None,
        })
    }

    /// Resource name, followed by `[]` or `[IndexType]` for arrays of resources, and `keyed by Key` for a keyed
    /// one.
    fn ident(&mut self, item: &ApiItemOwned) {
        _ = write!(self.out, "{}", style(escape(&item.ident)).bold());
        if let Multiplicity::Array { index_type_idx } = &item.multiplicity {
            let index_ty = match index_type_idx {
                Some(type_idx) => self.ty(&TypeOwned::OutOfLine {
                    type_idx: *type_idx,
                }),
                None => String::new(),
            };
            _ = write!(self.out, "[{index_ty}]");
            if let Some(key) = self.key_of(item) {
                _ = write!(self.out, " {} {key}", style("keyed by").dim());
            }
        }
    }

    fn ty(&self, ty: &TypeOwned) -> String {
        let name = match ty.human_name_in(false, self.bundle, self.params) {
            Ok(name) => style(escape(&name))
                .true_color(0xA6, 0xBB, 0x77)
                .to_string(),
            Err(e) => return style(format!("<{e}>")).red().to_string(),
        };
        // a Fixed with what its numbers are in, and its bounds (CLT-54): `Fixed<Second, Micro, u32, Unbounded> [µs]`
        match ww_quantity::fixed_of(ty, self.bundle) {
            Some(fixed) => {
                // a dimensionless count of ones has no symbol: `[1..=16]`, or nothing without bounds
                let bounds = &fixed.storage.bounds;
                let symbol = fixed.symbol();
                let bounds = (!bounds.is_none()).then(|| bounds.to_string());
                let parts: Vec<&str> = [Some(symbol.as_str()), bounds.as_deref()]
                    .into_iter()
                    .flatten()
                    .filter(|part| !part.is_empty())
                    .collect();
                if parts.is_empty() {
                    return name;
                }
                let unit = format!("[{}]", parts.join(", "));
                format!("{name} {}", style(escape(&unit)).dim())
            }
            None => name,
        }
    }

    /// `crate::Trait` of a trait resource, also for traits whose definition was left out of the bundle.
    fn trait_name(&self, trait_idx: u32) -> String {
        let crate_name = |crate_idx: u32| self.bundle.crate_name(crate_idx).unwrap_or("?");
        let name = match self.bundle.traits.get(trait_idx as usize) {
            Some(ApiLevelLocationOwned::InLine { level, .. }) => {
                format!(
                    "{}::{}",
                    escape(crate_name(level.crate_idx.0)),
                    escape(&level.trait_name)
                )
            }
            Some(ApiLevelLocationOwned::SkippedFullVersion {
                crate_idx,
                trait_name,
                ..
            }) => {
                let skipped = style("(definition not included)").dim();
                format!(
                    "{}::{} {skipped}",
                    escape(crate_name(crate_idx.0)),
                    escape(trait_name)
                )
            }
            Some(ApiLevelLocationOwned::SkippedCompactVersion {
                version, trait_id, ..
            }) => {
                let skipped = style("(definition not included)").dim();
                format!("{version:?}#{} {skipped}", trait_id.0)
            }
            None => {
                return style(format!("<no trait with index {trait_idx}>"))
                    .red()
                    .to_string();
            }
        };
        style(name).true_color(0x8D, 0x91, 0xDC).to_string()
    }
}

impl<'a> TreePrinter<'a> {
    fn types(&mut self) {
        _ = writeln!(self.out, "{}", style("types").true_color(0xCF, 0x8E, 0x6D));
        let types = &self.bundle.types;
        for (idx, location) in types.iter().enumerate() {
            let is_last = idx + 1 == types.len();
            self.guide(is_last);
            _ = write!(self.out, "{} ", style(idx).dim());
            let parent_prefix_len = self.prefix.len();
            self.prefix.push_str(if is_last { "   " } else { "│  " });
            match location {
                TypeLocationOwned::InLine {
                    ty: TypeOwned::Struct(item_struct),
                    ..
                } => self.item_struct(item_struct),
                TypeLocationOwned::InLine {
                    ty: TypeOwned::Enum(item_enum),
                    ..
                } => self.item_enum(item_enum),
                TypeLocationOwned::InLine { ty, .. } => {
                    _ = writeln!(self.out, "{}", self.ty(ty));
                }
                TypeLocationOwned::SkippedFullVersion {
                    crate_idx,
                    type_name,
                    ..
                } => {
                    let crate_name = self.bundle.crate_name(crate_idx.0).unwrap_or("?");
                    _ = writeln!(
                        self.out,
                        "{} {}",
                        style(format!("{}::{}", escape(crate_name), escape(type_name)))
                            .true_color(0xA6, 0xBB, 0x77),
                        style("(definition not included)").dim()
                    );
                }
            }
            self.prefix.truncate(parent_prefix_len);
        }
    }

    fn item_struct(&mut self, item_struct: &'a ItemStructOwned) {
        _ = write!(self.out, "{} ", style("struct").blue());
        self.type_ident(item_struct.crate_idx.0, &item_struct.ident);
        self.params = &item_struct.generics;
        self.generics();
        self.unnamed_fields(&item_struct.fields);
        _ = writeln!(self.out, " {}", style(size_name(&item_struct.size)).dim());
        self.visit_docs(&item_struct.docs);
        self.fields(&item_struct.fields);
        self.params = &[];
    }

    /// `<T, const N: u64>` of a generic definition.
    fn generics(&mut self) {
        match wire_weaver_client::ww_self::generics::params_human_name(self.params, self.bundle) {
            Ok(params) => {
                _ = write!(
                    self.out,
                    "{}",
                    style(escape(&params)).true_color(0xA6, 0xBB, 0x77)
                )
            }
            Err(e) => _ = write!(self.out, "{}", style(format!("<{e}>")).red()),
        }
    }

    fn item_enum(&mut self, item_enum: &'a ItemEnumOwned) {
        _ = write!(self.out, "{} ", style("enum").blue());
        self.type_ident(item_enum.crate_idx.0, &item_enum.ident);
        self.params = &item_enum.generics;
        self.generics();
        let repr = match item_enum.repr {
            Repr::Nibble => "nib".to_string(),
            Repr::BitAligned(bits) => format!("u{bits}"),
            Repr::UNib32 => "unib32".to_string(),
            Repr::ByteAlignedU8 => "u8".to_string(),
            Repr::ByteAlignedU16 => "u16".to_string(),
            Repr::ByteAlignedU32 => "u32".to_string(),
        };
        let size = size_name(&item_enum.size);

        _ = writeln!(self.out, " {}", style(format!("{size}, repr {repr}")).dim());
        self.visit_docs(&item_enum.docs);
        for (idx, variant) in item_enum.variants.iter().enumerate() {
            let is_last = idx + 1 == item_enum.variants.len();
            self.guide(is_last);
            _ = write!(
                self.out,
                "{} {}",
                style(variant.discriminant.0).dim(),
                style(escape(&variant.ident)).bold()
            );
            self.unnamed_fields(&variant.fields);
            if let Some(since) = &variant.since {
                _ = write!(self.out, " {}", style(format!("since {since:?}")).dim());
            }
            self.out.push('\n');
            let parent_prefix_len = self.prefix.len();
            self.prefix.push_str(if is_last { "   " } else { "│  " });
            self.visit_docs(&variant.docs);
            self.fields(&variant.fields);
            self.prefix.truncate(parent_prefix_len);
        }
        self.params = &[];
    }

    /// Tuple fields, `(T1, T2)`, on the same line as the struct or variant name.
    fn unnamed_fields(&mut self, fields: &FieldsOwned) {
        let FieldsOwned::Unnamed(fields) = fields else {
            return;
        };
        let types = fields
            .iter()
            .map(|field| self.ty(&field.ty))
            .collect::<Vec<_>>()
            .join(", ");
        _ = write!(self.out, "({types})");
    }

    /// Named fields, one per line.
    fn fields(&mut self, fields: &'a FieldsOwned) {
        let FieldsOwned::Named(fields) = fields else {
            return;
        };
        for (idx, field) in fields.iter().enumerate() {
            let is_last = idx + 1 == fields.len();
            self.guide(is_last);
            let ident = field.ident.as_deref().unwrap_or("?");
            _ = write!(
                self.out,
                "{}: {}",
                style(escape(ident)).bold(),
                self.ty(&field.ty)
            );
            if field.default.is_some() {
                _ = write!(self.out, " {}", style("has default").dim());
            }
            if let Some(since) = &field.since {
                _ = write!(self.out, " {}", style(format!("since {since:?}")).dim());
            }
            self.out.push('\n');
            let parent_prefix_len = self.prefix.len();
            self.prefix.push_str(if is_last { "   " } else { "│  " });
            self.visit_docs(&field.docs);
            self.prefix.truncate(parent_prefix_len);
        }
    }

    /// `crate::Name` of a struct or enum.
    fn type_ident(&mut self, crate_idx: u32, ident: &str) {
        let crate_name = self.bundle.crate_name(crate_idx).unwrap_or("?");
        _ = write!(
            self.out,
            "{}{}",
            style(format!("{}::", escape(crate_name))).dim(),
            style(escape(ident)).true_color(0xA6, 0xBB, 0x77).bold()
        );
    }

    /// Tree guide in front of an item, `is_last` of its level.
    fn guide(&mut self, is_last: bool) {
        let guide = if is_last { "└─ " } else { "├─ " };
        _ = write!(
            self.out,
            "{}{}",
            style(&self.prefix).dim(),
            style(guide).dim()
        );
    }
}

fn size_name(size: &ElementSize) -> &'static str {
    // size_bits is not shown, as it's not always accurate for enums
    match size {
        ElementSize::Unsized => "unsized",
        ElementSize::UnsizedFinalStructure => "final structure",
        ElementSize::SelfDescribing => "self-describing",
        ElementSize::Sized { .. } => "sized",
    }
}

/// Counts resources reachable from the root, following trait resources into their definitions.
struct Counter<'a> {
    bundle: &'a ApiBundleOwned,
    resources: usize,
}

impl<'a> Visit<'a> for Counter<'a> {
    fn visit_api_item(&mut self, item: &'a ApiItemOwned) {
        self.resources += 1;
        if let ApiItemKindOwned::Trait { trait_idx, .. } = &item.kind
            && let Some(location) = self.bundle.traits.get(trait_idx.0 as usize)
        {
            visit::visit_api_level_location(self, location);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn traits_api() -> ApiBundleOwned {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/traits_api");
        wire_weaver_core::load(&path, Some("Traits".into()), false).unwrap()
    }

    /// A keyed array says its key on its own line, the companion names the array (EVO-78).
    #[test]
    fn renders_keyed_arrays() {
        console::set_colors_enabled(false);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/keyed_api");
        let bundle = wire_weaver_core::load(&path, Some("Dissector".into()), false).unwrap();
        let tree = render(&bundle, true);
        let expected = "\
trait Dissector keyed_api@0.1.0
├─ 0 impl flow[] keyed by FlowKey: keyed_api::Flow
│  ├─ 0 ro property bytes: Fixed<Byte, One, u64, Unbounded>
│  └─ 1 stream packets: Vec<u8>
├─ 1 keyed flow_keys: flow by FlowKey
├─ 2 #[effect(edit)] fn clear()
├─ 3 ro property detector[] keyed by DetectorName: Fixed<Byte, One, u64, Unbounded>
└─ 4 keyed detector_keys: detector by DetectorName
";
        assert_eq!(tree, expected);
    }

    /// A root with a detail type shows it after the tree, with its variants (CLT-93).
    #[test]
    fn renders_the_common_error_detail() {
        console::set_colors_enabled(false);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/common_detail_api");
        let bundle = wire_weaver_core::load(&path, Some("Board".into()), false).unwrap();
        let tree = render(&bundle, false);
        let detail = tree
            .split_once("common error detail ")
            .unwrap_or_else(|| panic!("{tree}"))
            .1;
        assert!(
            detail.starts_with("enum common_detail_api::Holder"),
            "{tree}"
        );
        assert!(
            detail.contains("Leds") && detail.contains("Console"),
            "{tree}"
        );
        // a root without one has no section
        assert!(!render(&traits_api(), false).contains("common error detail"));
    }

    #[test]
    fn renders_const_values() {
        console::set_colors_enabled(false);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/consts_api");
        let bundle = wire_weaver_core::load(&path, Some("ConstsTest".into()), false).unwrap();
        let values = HashMap::from([
            (vec![1], "\"E661A410\"".to_string()),
            (vec![4, 0], "\"info\"".to_string()),
        ]);
        let tree = render_with_values(&bundle, true, &values);
        assert!(
            tree.contains("├─ 1 const property SERIAL: String = \"E661A410\"\n"),
            "{tree}"
        );
        assert!(
            tree.contains("└─ 0 const property NAME: String = \"info\"\n"),
            "{tree}"
        );
        assert!(tree.contains("├─ 0 const property LIMITS: "), "{tree}");
        assert!(!tree.contains("LIMITS: Limits ="), "{tree}");
    }

    #[test]
    fn renders_type_aliases() {
        console::set_colors_enabled(false);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/generics_api");
        let bundle = wire_weaver_core::load(&path, Some("Generics".into()), false).unwrap();
        let tree = render(&bundle, false);
        // `type Volt = Quantity<units::Volt>`, `type Sample<T> = Pair<Window<2>, Reading<T>>`: what they name
        for line in [
            "├─ 6 #[effect(edit)] fn double(v: Quantity<Volt>) -> Quantity<Volt>\n",
            "├─ 7 #[effect(edit)] rw property voltage: Quantity<Volt>\n",
            "├─ 8 #[effect(edit)] rw property timed_voltage: Timed<Quantity<Volt>, Point<DeviceBoot, Fixed<Second, Micro, u32, Unbounded>>>\n",
            "├─ 9 #[effect(edit)] rw property sample: Pair<Window<2>, Reading<u8>>\n",
            // API-65: `Niched<V, N>` with its storage from `<V as RawValue>::Raw`
            "├─ 10 #[effect(edit)] rw property niched: Niched<Fixed<Ratio, One, u8, Range<0, 100>>, Null<255>, u8>\n",
        ] {
            assert!(tree.contains(line), "{tree}");
        }
    }

    #[test]
    fn renders_nested_traits() {
        console::set_colors_enabled(false);
        let tree = render(&traits_api(), false);
        let expected = "\
trait Traits traits_api@0.1.0
├─ 0 impl g1: traits_api::Subgroup
│  └─ 0 #[effect(edit)] fn m1()
├─ 1 #[claim(exclusive)] impl gpio[]: traits_api::Gpio
│  └─ 0 #[effect(edit)] fn set_high()
├─ 2 impl periph[]: traits_api::Peripheral
│  └─ 0 impl channel[]: traits_api::Channel
│     ├─ 0 #[effect(edit)] rw property gain: f32
│     └─ 1 #[effect(edit)] fn run()
├─ 3 #[claim(shared)] #[shares(pins = \"PB6, PB7\", peripherals = \"I2C1\")] #[label(\"Sensor I2C, J4\")] impl i2c: traits_api::I2c
│  /// A bus clients can claim together through the hub (SRV-34), with its pins and a label; `gpio` is claimable
│  /// by its trait.
│  ├─ 0 #[effect(edit)] fn i2c_write(data: u8) -> u8
│  ├─ 1 #[optional] #[effect(edit)] fn i2c_wiggle_clock(count: u8) -> u8
│  │  /// Clocks SCL until SDA is released.
│  ├─ 2 #[optional(pullups)] #[effect(edit)] fn i2c_set_pullups(enabled: bool) -> Result<(), u8>
│  │  /// Switchable pull-ups: both items or neither.
│  │  /// Fallible: an omitted method with an error type gives `CallError::Unimplemented` on the client.
│  ├─ 3 #[optional(pullups)] #[effect(edit)] rw property i2c_pullups: bool
│  └─ 4 #[optional] stream i2c_monitor: u8
└─ 4 #[optional] #[label(\"Reset button\")] #[effect(edit)] fn reset()
   /// Optional item of the root level itself.
";
        assert_eq!(tree, expected);
        assert_eq!(summary(&traits_api()), "15 resources, 5 traits, 0 types");
    }

    #[test]
    fn renders_omitted_items() {
        console::set_colors_enabled(false);
        let mut bundle = traits_api();
        bundle.root_omitted = Some(vec![shrink_wrap::UNib32(4)]);
        let i2c = bundle
            .root
            .items
            .iter_mut()
            .find(|i| i.ident == "i2c")
            .unwrap();
        if let ApiItemKindOwned::Trait { omitted, .. } = &mut i2c.kind {
            *omitted = Some(vec![shrink_wrap::UNib32(2), shrink_wrap::UNib32(3)]);
        }
        let tree = render(&bundle, true);
        for line in [
            "├─ 1 #[optional] #[effect(edit)] fn i2c_wiggle_clock(count: u8) -> u8\n",
            "├─ 2 #[optional(pullups)] #[effect(edit)] fn i2c_set_pullups(enabled: bool) -> Result<(), u8> (left out by this device)\n",
            "├─ 3 #[optional(pullups)] #[effect(edit)] rw property i2c_pullups: bool (left out by this device)\n",
            "└─ 4 #[optional] #[label(\"Reset button\")] #[effect(edit)] fn reset() (left out by this device)\n",
        ] {
            assert!(tree.contains(line), "{line}{tree}");
        }
    }

    /// A left-out `#[optional]` `ww_impl!` (API-54) is marked, its items are still listed.
    #[test]
    fn renders_omitted_traits() {
        console::set_colors_enabled(false);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/traits_api");
        let mut bundle = wire_weaver_core::load(&path, Some("Board".into()), false).unwrap();
        bundle.root_omitted = Some(vec![shrink_wrap::UNib32(1)]);
        let tree = render(&bundle, true);
        for line in [
            "├─ 1 #[optional] impl diag: traits_api::Diag (left out by this device)\n",
            "│  ├─ 0 #[effect(edit)] fn read(point: u16) -> u8\n",
            "├─ 2 #[optional(probes)] #[claim(exclusive)] impl probe[]: traits_api::Gpio\n",
        ] {
            assert!(tree.contains(line), "{line}{tree}");
        }
    }

    /// `#[errors(..)]` of a property and a stream function (API-32), with its `# Errors`.
    #[test]
    fn renders_error_lists_of_properties_and_stream_fns() {
        console::set_colors_enabled(false);
        let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests");
        let bundle = wire_weaver_core::load(
            &tests.join("properties_api"),
            Some("Properties".into()),
            false,
        )
        .unwrap();
        let tree = render(&bundle, false);
        for line in [
            "#[errors(TooBig, NotSet)] rw property mode: u8, write error: ModeError\n",
            "/// # Errors\n",
            "/// - `NotSet`: Not set yet\n",
        ] {
            assert!(tree.contains(line), "{line}{tree}");
        }
        let bundle =
            wire_weaver_core::load(&tests.join("streams_reliable_api"), None, false).unwrap();
        let tree = render(&bundle, false);
        assert!(
            tree.contains("#[errors(BadRate)] #[reliable] stream samples(config: "),
            "{tree}"
        );
        assert!(tree.contains("/// - `BadRate`: Rate 0\n"), "{tree}");
    }

    #[test]
    fn renders_types() {
        console::set_colors_enabled(false);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/properties_api");
        let mut bundle = wire_weaver_core::load(&path, Some("Properties".into()), false).unwrap();
        let expected = "\
types
├─ 0 enum properties_api::ModeError unsized, repr u4
│  ├─ 0 TooBig
│  │  /// Above 10.
│  ├─ 1 NotSet
│  │  /// Not set yet.
│  └─ 2 Locked
│     /// Not in the list of `mode`, returned for 99 to test the client's warning.
├─ 1 struct properties_api::Inner unsized
│  ├─ u: u8
│  └─ v: String
└─ 2 struct properties_api::Custom unsized
   ├─ z: u8
   └─ inner: Vec<Inner>
";
        assert_eq!(render_types(&bundle, false), expected);

        // as sent by a device, with a definition left out
        bundle.types[1] = TypeLocationOwned::SkippedFullVersion {
            crate_idx: bundle.root.crate_idx,
            type_name: "Inner".into(),
            signature: vec![],
        };
        let types = render_types(&bundle, false);
        assert!(
            types.contains("├─ 1 properties_api::Inner (definition not included)\n"),
            "{types}"
        );
        assert!(types.contains("└─ inner: Vec<Inner>\n"), "{types}");
    }

    #[test]
    fn renders_fixed_units_and_bounds() {
        console::set_colors_enabled(false);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/quantities_api");
        let mut bundle = wire_weaver_core::load(&path, Some("Quantities".into()), false).unwrap();
        wire_weaver_client::ww_self::generics::prepare(&mut bundle).unwrap();
        let tree = render(&bundle, true);
        for line in [
            "rw property window: Fixed<Second, Milli, u16, Range<1, 5000>> [ms, 1..=5000]\n",
            "rw property uptime: Fixed<Second, Micro, u64, Unbounded> [µs]\n",
            "rw property buffer: Fixed<Byte, Kibi, u16, Unbounded> [KiB]\n",
            "rw property sample: Index<Sample, u32, Unbounded>\n",
        ] {
            assert!(tree.contains(line), "{line}{tree}");
        }

        // a ratio of ones has no symbol: only its bounds
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../examples/thermometer_api");
        let mut bundle = wire_weaver_core::load(&path, Some("Thermo".into()), false).unwrap();
        wire_weaver_client::ww_self::generics::prepare(&mut bundle).unwrap();
        let tree = render(&bundle, true);
        let line = "rw property gain: Fixed<Ratio, One, u8, Range<1, 16>> [1..=16] observable\n";
        assert!(tree.contains(line), "{line}{tree}");
    }

    #[test]
    fn renders_recursive_types() {
        console::set_colors_enabled(false);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/recursive_api");
        let mut bundle = wire_weaver_core::load(&path, Some("Recursive".into()), false).unwrap();
        // as introspection data is used
        wire_weaver_client::ww_self::generics::prepare(&mut bundle).unwrap();
        let expected = "\
trait Recursive recursive_api@0.1.0
├─ 0 #[effect(edit)] fn eval(expr: Expr) -> Option<i32>
│  /// Value of the expression, `None` when it is nested too deep or has a variant from a newer version
├─ 1 #[effect(edit)] fn unwrap_neg(expr: Expr) -> Option<Expr>
│  /// The expression with its outermost negation removed
├─ 2 #[effect(edit)] rw property tree: Tree
└─ 3 stream exprs: Expr
";
        assert_eq!(render(&bundle, false), expected);
        let expected = "\
types
├─ 0 enum recursive_api::Expr unsized, repr u4
│  /// An integer expression
│  ├─ 0 Add(Box<Expr>, Box<Expr>)
│  ├─ 1 Mul
│  │  ├─ a: Box<Expr>
│  │  └─ b: Box<Expr>
│  ├─ 2 Neg(Box<Expr>)
│  └─ 3 Lit(i32)
└─ 1 struct recursive_api::Tree unsized
   /// A labelled tree, children in a list
   ├─ label: String
   └─ children: Vec<Tree>
";
        assert_eq!(render_types(&bundle, false), expected);
    }

    /// A common error is no type of the API (STD-16): the error enum holds the API's own variants only, and an item
    /// without an error type lists its common errors.
    #[test]
    fn renders_common_errors() {
        console::set_colors_enabled(false);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/common_error_api");
        let bundle = wire_weaver_core::load(&path, None, false).unwrap();
        let types = render_types(&bundle, true);
        assert!(!types.contains("CommonError"), "{types}");
        assert!(
            types.contains("enum common_error_api::SensorError unsized, repr unib32\n"),
            "{types}"
        );
        assert!(types.contains("└─ 0 Nack\n"), "{types}");
        let tree = render(&bundle, true);
        assert!(tree.contains("fn calibrate()\n"), "{tree}");
    }

    #[test]
    fn renders_error_lists() {
        console::set_colors_enabled(false);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/methods_api");
        let bundle = wire_weaver_core::load(&path, Some("Methods".into()), false).unwrap();
        let tree = render(&bundle, false);
        let expected = "\
├─ 13 #[effect(edit)] #[errors(CommonError(Busy, InUse), Nack)] fn listed_errors(pick: u8) -> Result<(), ListedError>
│  /// Errors from a list (API-32): `pick` 0 is `Ok`, 1 `CommonError::Busy`, 2 `Nack`, 3 `CommonError::Timeout` and
│  /// 4 `Overrun`, which are not in the list
│  ///
│  /// # Errors
│  /// - `CommonError(Busy)`: Busy with another operation, try again later
│  /// - `CommonError(InUse)`: In use by {by}
│  /// - `Nack`: The sensor did not answer
├─ 14 #[effect(edit)] #[errors(CommonError)] fn all_common(pick: u8) -> Result<(), ListedError>
│  /// Any common error (API-32): `CommonError` alone lists all of them
│  ///
│  /// # Errors
│  /// - `CommonError`: any common error
";
        assert!(tree.contains(expected), "{tree}");
    }

    #[test]
    fn renders_skipped_trait() {
        console::set_colors_enabled(false);
        let mut bundle = traits_api();
        let gpio_idx = bundle
            .traits
            .iter()
            .position(|l| matches!(l, ApiLevelLocationOwned::InLine { level, .. } if level.trait_name == "Gpio"))
            .unwrap();
        bundle.traits[gpio_idx] = ApiLevelLocationOwned::SkippedFullVersion {
            crate_idx: bundle.root.crate_idx,
            trait_name: "Gpio".into(),
            signature: vec![],
        };
        let tree = render(&bundle, false);
        assert!(
            tree.contains("├─ 1 impl gpio[]: traits_api::Gpio (definition not included)\n├─ 2"),
            "{tree}"
        );
        assert_eq!(
            summary(&bundle),
            "14 resources, 5 traits, 0 types (1 traits and 0 types not included)"
        );
    }
}
