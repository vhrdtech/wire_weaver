//! Traits: their attributes and items.

use anyhow::{Context, Result, anyhow, bail};
use shrink_wrap::UNib32;
use wire_weaver_client::ww_self::{
    ApiItemKindOwned, ApiItemOwned, ApiLevelLocationOwned, ApiLevelOwned, ArgumentOwned, Batching,
    ClaimMode, Delivery, Effects, ErrorVariantOwned, GenericArgOwned, MetaOwned, Multiplicity,
    PropertyAccess, SafeDeclOwned, TrackOwned, TypeOwned, errors, mount,
};

use super::{
    names,
    types::{Def, Printer, device_time, is_fixed_alias, own_name},
};

/// What the items of a trait take from it.
struct Defaults<'b> {
    effects: Effects,
    track: Option<&'b TrackOwned>,
}

/// The arguments and the result of a method or a stream function.
struct Signature<'b> {
    args: &'b [ArgumentOwned],
    return_ty: Option<&'b TypeOwned>,
    errors: Option<&'b [ErrorVariantOwned]>,
}

/// The stream part of a stream function.
struct Opened<'b> {
    ty: &'b TypeOwned,
    delivery: Delivery,
    batched: Option<Batching>,
    batch_item_ty: Option<&'b TypeOwned>,
}

impl<'b> Printer<'b> {
    /// The trait `level` after its docs and `head` (`#[ww_trait]`, `#[ww_api_root]`), with `tail` as its last items.
    pub fn level(&mut self, level: &'b ApiLevelOwned, head: &str, tail: &str) -> Result<String> {
        let name = own_name(&level.trait_name)?;
        let meta = level.meta.as_ref();
        let mut effects = meta.map_or(Effects::NONE, |meta| meta.effects);
        let mut attrs = String::new();
        if effects.is_empty()
            && level
                .items
                .iter()
                .any(|item| needs_effect(item) && item_effects(item).is_empty())
        {
            self.note(format!(
                "the device doesn't say what the items of {name} change: the trait has #[effect(edit)], set each \
                 item's own where it does more or less"
            ));
            attrs.push_str("// The device doesn't say what each item changes: check the effect of every one.\n#[effect(edit)]\n");
            effects = Effects::EDIT;
        } else if !effects.is_empty() {
            attrs.push_str(&effect(effects)?);
        }
        if let Some(meta) = meta {
            attrs.push_str(&meta_attrs(meta)?);
            if let Some(safe) = &meta.safe {
                attrs.push_str(&safe_attr(&checked(safe)?));
            }
            if let Some(decl) = &meta.track {
                attrs.push_str(&track(decl)?);
            }
        }
        let defaults = Defaults {
            effects,
            track: meta.and_then(|meta| meta.track.as_ref()),
        };
        let body = self
            .items(level, &defaults)
            .with_context(|| format!("the trait {name}"))?;
        Ok(format!(
            "{}{head}\n{attrs}pub trait {name} {{\n{body}{tail}}}\n",
            names::docs(&level.docs)
        ))
    }

    fn items(&mut self, level: &'b ApiLevelOwned, defaults: &Defaults<'b>) -> Result<String> {
        let mut out = String::new();
        let mut next = 0u32;
        for (i, item) in level.items.iter().enumerate() {
            if is_slot_keys(level, item) {
                next = item
                    .id
                    .0
                    .checked_add(1)
                    .context("an item's id is past 32 bits")?;
                continue;
            }
            let id = item.id.0;
            if id < next {
                bail!(
                    "the items are not in the order of their ids: {} has {id}",
                    item.ident
                );
            }
            if id > next {
                out.push_str(&format!("reserved!({next}..={});\n", id - 1));
            }
            next = id.checked_add(1).context("an item's id is past 32 bits")?;
            let previous = i.checked_sub(1).and_then(|i| level.items.get(i));
            let text = self
                .item(level, item, previous, defaults)
                .with_context(|| format!("the item {}", item.ident))?;
            out.push_str(&text);
        }
        Ok(out)
    }

    fn item(
        &mut self,
        level: &'b ApiLevelOwned,
        item: &'b ApiItemOwned,
        previous: Option<&'b ApiItemOwned>,
        defaults: &Defaults<'b>,
    ) -> Result<String> {
        let mut out = names::docs(&item.docs);
        if let Some(since) = item.since {
            out.push_str(&format!("#[since = \"{since}\"]\n"));
        }
        if let Some(optional) = &item.optional {
            out.push_str(&match &optional.group {
                Some(group) => format!("#[optional({})]\n", names::ident(group)?),
                None => "#[optional]\n".to_owned(),
            });
        }
        if let Some(old) = &item.identity {
            out.push_str(&self.moved_from(level, item, old)?);
        }
        out.push_str(&self.item_attrs(item, defaults)?);
        let name = names::ident(&item.ident)?;
        let array = match &item.multiplicity {
            Multiplicity::Flat => String::new(),
            Multiplicity::Array {
                index_type_idx: None,
            } => "[]".to_owned(),
            Multiplicity::Array {
                index_type_idx: Some(idx),
            } => format!("[{}]", self.index_ty(idx.0)?),
        };
        let line = match &item.kind {
            ApiItemKindOwned::Method {
                args,
                return_ty,
                errors,
            } => {
                let signature = Signature {
                    args,
                    return_ty: return_ty.as_ref(),
                    errors: errors.as_deref(),
                };
                self.function(&name, &array, &signature)?
            }
            ApiItemKindOwned::Property {
                ty,
                access,
                write_err_ty,
                errors,
                batched,
            } => {
                let errors = self.error_list(errors.as_deref())?;
                let ty_text = self.ty(ty, &[])?;
                let batched = match batched {
                    None => "",
                    Some(Batching::SharedClock) => "+batched",
                    Some(other) => bail!("a property is not batched as {other:?}"),
                };
                let access = match access {
                    PropertyAccess::Const if array.is_empty() => {
                        out.push_str(&format!("{errors}const {name}: {ty_text};\n"));
                        return Ok(out);
                    }
                    PropertyAccess::Const => "const",
                    PropertyAccess::ReadOnly { observe: false } => "ro",
                    PropertyAccess::ReadOnly { observe: true } => "ro+observe",
                    PropertyAccess::ReadWrite { observe: false } => "rw",
                    PropertyAccess::ReadWrite { observe: true } => "rw+observe",
                    PropertyAccess::WriteOnly => "wo",
                };
                let error = match write_err_ty {
                    Some(err_ty) => format!(", {}", self.error_ty(err_ty)?),
                    None => String::new(),
                };
                format!("{errors}property!({access}{batched} {name}{array}: {ty_text}{error});\n")
            }
            ApiItemKindOwned::Stream { ty, is_up } => {
                let kind = if *is_up { "stream" } else { "sink" };
                format!("{kind}!({name}{array}: {});\n", self.ty(ty, &[])?)
            }
            ApiItemKindOwned::FlowSink { ty, flow: _ } => {
                format!("#[credit]\nsink!({name}{array}: {});\n", self.ty(ty, &[])?)
            }
            ApiItemKindOwned::StreamFn {
                ty,
                delivery,
                args,
                return_ty,
                errors,
                batched,
                batch_item_ty,
            } => {
                let signature = Signature {
                    args,
                    return_ty: return_ty.as_ref(),
                    errors: errors.as_deref(),
                };
                let opened = Opened {
                    ty,
                    delivery: *delivery,
                    batched: *batched,
                    batch_item_ty: batch_item_ty.as_ref(),
                };
                self.stream_fn(&name, &array, &signature, &opened)?
            }
            ApiItemKindOwned::Trait { trait_idx, omitted } => {
                let omitted = omitted.as_deref().unwrap_or_default();
                let path = self.nested(trait_idx.0, &item.ident, omitted)?;
                format!("ww_impl!({name}{array}: {path});\n")
            }
            ApiItemKindOwned::Keys {
                of,
                key,
                event_ty: _,
            } => {
                self.needs.ww_keyed = true;
                let array = previous.filter(|array| {
                    array.id == *of
                        && array.is_array()
                        && item.ident == mount::keys_ident(&array.ident)
                });
                let array = array
                    .ok_or_else(|| anyhow!("the keys are not right after the array they are of"))?;
                format!(
                    "keyed!({} by {});\n",
                    names::ident(&array.ident)?,
                    self.ty(key, &[])?
                )
            }
            ApiItemKindOwned::Mount {
                expects,
                presence_ty: _,
            } => {
                let expects = expects.as_deref().map(names::crate_ident).transpose()?;
                let expects = expects
                    .map(|krate| format!(": {krate}"))
                    .unwrap_or_default();
                let macro_name = if item.is_array() {
                    // `mounts!` adds the array's keys, whose events are `ww_keyed`'s
                    self.needs.ww_keyed = true;
                    "mounts"
                } else {
                    "mount"
                };
                format!("{macro_name}!({name}{expects});\n")
            }
        };
        out.push_str(&line);
        Ok(out)
    }

    /// The path of the trait `idx`, which the item `ident` serves without the items `omitted`.
    fn nested(&mut self, idx: u32, ident: &str, omitted: &[UNib32]) -> Result<String> {
        let bundle = self.bundle;
        let level = match bundle.traits.get(idx as usize) {
            Some(ApiLevelLocationOwned::InLine { level, .. }) => level,
            Some(ApiLevelLocationOwned::SkippedFullVersion {
                crate_idx,
                trait_name,
                ..
            }) => {
                return Err(self.skipped("trait", trait_name, crate_idx.0));
            }
            Some(ApiLevelLocationOwned::SkippedCompactVersion {
                version, trait_id, ..
            }) => {
                bail!(
                    "the device names its trait only by the number {} of {version:?}, which no snapshot here has",
                    trait_id.0
                )
            }
            None => bail!("the model has no trait {idx}"),
        };
        self.note_omitted(ident, level, omitted.iter().map(|id| id.0));
        let name = own_name(&level.trait_name)?;
        if level.crate_idx.0 == self.root {
            return Ok(name);
        }
        self.path_of(level.crate_idx.0, &[], &level.trait_name)
    }

    /// Notes the optional items of `level` that this device leaves out: the trait still has them.
    pub fn note_omitted(
        &mut self,
        at: &str,
        level: &ApiLevelOwned,
        omitted: impl Iterator<Item = u32>,
    ) {
        let names: Vec<_> = omitted
            .map(|id| {
                let item = level.items.iter().find(|item| item.id.0 == id);
                item.map_or_else(|| id.to_string(), |item| item.ident.clone())
            })
            .collect();
        if !names.is_empty() {
            self.note(format!(
                "this device leaves out {} of {at}: name them in `ww api scaffold --omit` for a server like it",
                names.join(", ")
            ));
        }
    }

    fn function(&mut self, name: &str, array: &str, signature: &Signature<'b>) -> Result<String> {
        if !array.is_empty() {
            bail!("a method can't be an array in a trait");
        }
        let errors = self.error_list(signature.errors)?;
        let mut args = vec![];
        for arg in signature.args {
            let mut text = String::new();
            let ty = self
                .ty(&arg.ty, &[])
                .with_context(|| format!("the argument {}", arg.ident))?;
            if let Some(default) = arg
                .default()
                .filter(|default| !is_natural_default(&arg.ty, default))
            {
                let default = self.name_type(names::expression(default)?, &ty, false);
                text.push_str(&format!("#[default = {default}] "));
            }
            if arg.is_flatten() {
                text.push_str("#[flatten] ");
            }
            args.push(format!("{text}{}: {ty}", names::ident(&arg.ident)?));
        }
        let result = match signature.return_ty {
            None => String::new(),
            Some(ty) => {
                if let TypeOwned::Result { err_ty, .. } = ty {
                    self.error_ty(err_ty)?;
                }
                format!(" -> {}", self.ty(ty, &[])?)
            }
        };
        Ok(format!("{errors}fn {name}({}){result};\n", args.join(", ")))
    }

    fn stream_fn(
        &mut self,
        name: &str,
        array: &str,
        signature: &Signature<'b>,
        opened: &Opened<'b>,
    ) -> Result<String> {
        let ty = self.ty(opened.ty, &[])?;
        let delivery = match opened.delivery {
            Delivery::Plain => None,
            Delivery::Counted => Some("counted"),
            Delivery::Reliable => Some("reliable"),
        };
        let batched = match opened.batched {
            None => None,
            Some(Batching::Untimed) => Some("batched(untimed)".to_owned()),
            Some(Batching::Timed) => Some(self.batch_time(opened.batch_item_ty)?),
            Some(other) => bail!("a stream is not batched as {other:?}"),
        };
        let is_macro = signature.args.is_empty()
            && signature.return_ty.is_none()
            && signature.errors.is_none()
            && (delivery.is_some() || batched.is_some());
        if is_macro {
            let attrs = [delivery.map(str::to_owned), batched].into_iter().flatten();
            let attrs: String = attrs.map(|attr| format!("#[{attr}]\n")).collect();
            return Ok(format!("{attrs}stream!({name}{array}: {ty});\n"));
        }
        let words = [Some(ty), delivery.map(str::to_owned), batched]
            .into_iter()
            .flatten();
        let words: Vec<_> = words.collect();
        Ok(format!(
            "#[stream({})]\n{}",
            words.join(", "),
            self.function(name, array, signature)?
        ))
    }

    /// `batched`, or `batched(time = T)` for a time that isn't the device's own clock in µs.
    fn batch_time(&mut self, item_ty: Option<&'b TypeOwned>) -> Result<String> {
        let Some(TypeOwned::Instance { args, .. }) = item_ty else {
            bail!("the stream is batched with times, but the model doesn't say of which type");
        };
        let Some(GenericArgOwned::Type(time)) = args.get(1) else {
            bail!("the items of a batch have no type of their time");
        };
        let time = self.ty(time, &[])?;
        Ok(if time == device_time() {
            "batched".to_owned()
        } else {
            format!("batched(time = {time})")
        })
    }

    /// The type of an error, which its definition then says with `api_error!`.
    fn error_ty(&mut self, ty: &'b TypeOwned) -> Result<String> {
        if let TypeOwned::OutOfLine { type_idx } = ty {
            self.errors.insert(type_idx.0);
        }
        self.ty(ty, &[])
    }

    fn error_list(&self, list: Option<&[ErrorVariantOwned]>) -> Result<String> {
        let Some(list) = list else {
            return Ok(String::new());
        };
        for entry in list {
            for name in entry.nested.iter().flatten().chain([&entry.ident]) {
                names::ident(name)?;
            }
        }
        Ok(format!("#[errors({})]\n", errors::fmt_error_list(list)))
    }

    /// `#[moved_from(w1.0, Trait::old)]`: the model has the name on the oldest line, not which line that was.
    fn moved_from(
        &mut self,
        level: &ApiLevelOwned,
        item: &ApiItemOwned,
        old: &str,
    ) -> Result<String> {
        let name = format!("{}::{}", level.trait_name, item.ident);
        let line = self.bundle.wire.map_or(0, |wire| wire.line.0);
        let Some(before) = line.checked_sub(1).filter(|before| *before > 0) else {
            bail!("it was renamed from {old}, but the API's wire version has no line before it");
        };
        self.note(format!(
            "{name} was {old} on an earlier wire line. The device doesn't say on which: check the version in its \
             #[moved_from(w{before}.0, ..)]"
        ));
        Ok(format!(
            "#[moved_from(w{before}.0, {}::{})]\n",
            names::ident(&level.trait_name)?,
            names::ident(old)?
        ))
    }

    fn item_attrs(&mut self, item: &'b ApiItemOwned, defaults: &Defaults<'b>) -> Result<String> {
        let Some(meta) = &item.meta else {
            return Ok(String::new());
        };
        let mut out = meta_attrs(meta)?;
        if let Some(safe) = &meta.safe {
            let mut safe = checked(safe)?;
            if let ApiItemKindOwned::Property { ty, .. } = &item.kind {
                let ty = self.ty(ty, &[])?;
                for value in values_mut(&mut safe) {
                    *value = self.name_type(std::mem::take(value), &ty, true);
                }
            }
            out.push_str(&safe_attr(&safe));
        }
        let is_own = if needs_effect(item) {
            meta.effects != defaults.effects && !meta.effects.is_empty()
        } else {
            !meta.effects.is_empty()
        };
        if is_own {
            out.push_str(&effect(meta.effects)?);
        }
        if let Some(decl) = meta
            .track
            .as_ref()
            .filter(|decl| Some(*decl) != defaults.track)
        {
            out.push_str(&track(decl)?);
        }
        Ok(out)
    }

    /// `value` of type `ty`, with a name for the type it starts with that the printed source has: the path of `ty`
    /// itself, or an alias of it, as the device's source named one that its model doesn't tell.
    fn name_type(&mut self, value: String, ty: &str, is_safe: bool) -> String {
        let Some((name, rest)) = names::leading_type(&value) else {
            if value.contains(|c: char| c.is_uppercase()) && value != "None" && !value.contains('"')
            {
                self.note(format!(
                    "`{value}` is a value of the device's source: define the names in it"
                ));
            }
            return value;
        };
        if let Some(path) = names::leading_path(ty) {
            if names::last(path) == name {
                return format!("{} ::{rest}", names::path(path));
            }
            // `Fixed::new(5)` of a `Millis<u16>`, which is a `Fixed`
            if name == "Fixed" && is_fixed_alias(path) {
                return format!("{} ::{rest}", names::path("ww_si::Fixed"));
            }
        }
        let is_known = names::is_wire_name(name)
            || matches!(name, "Default" | "Some" | "Ok" | "Err")
            || self.is_root_definition(name);
        if is_known {
            return value;
        }
        if ty.contains("'i") {
            let attribute = if is_safe {
                "#[safe(..)]"
            } else {
                "#[default = ..]"
            };
            self.note(format!(
                "`{value}` of a {attribute} names a type of the device's source: define `{name}`"
            ));
            return value;
        }
        let alias = self.alias(name, ty);
        self.note(if alias == name {
            format!("`{name}` is an alias in the device's source: its definition here is made from its use")
        } else {
            format!(
                "`{name}` stands for several types in the device's source: one of them is `{alias}` here, made from its use"
            )
        });
        format!("{alias} ::{rest}")
    }

    /// The alias of `ty`: `name`, or `name` with a number when the crate's root has something else of that name.
    fn alias(&mut self, name: &str, ty: &str) -> String {
        let mut alias = name.to_owned();
        let mut number = 1u32;
        loop {
            match self.aliases.get(&alias) {
                Some(known) if known == ty => return alias,
                None if !self.is_root_name(&alias) => {
                    self.aliases.insert(alias.clone(), ty.to_owned());
                    return alias;
                }
                _ => {}
            }
            number += 1;
            alias = format!("{name}{number}");
        }
    }

    /// Whether an own type at the crate's root has this name.
    fn is_root_definition(&self, name: &str) -> bool {
        self.own_definitions()
            .iter()
            .any(|(_, def)| def.modules().is_empty() && def.ident() == name)
    }

    /// Whether the crate's root has an own type, a trait or a module of this name.
    fn is_root_name(&self, name: &str) -> bool {
        let bundle = self.bundle;
        let mut traits = bundle.traits.iter().filter_map(|location| match location {
            ApiLevelLocationOwned::InLine { level, .. } => Some(level),
            _ => None,
        });
        let is_module =
            |(_, def): &(u32, Def<'_>)| def.modules().first().is_some_and(|m| m == name);
        self.is_root_definition(name)
            || bundle.root.trait_name == name
            || traits.any(|level| level.trait_name == name)
            || self.own_definitions().iter().any(is_module)
    }
}

/// The values of a `#[safe(..)]`.
fn values_mut(safe: &mut SafeDeclOwned) -> impl Iterator<Item = &mut String> {
    let SafeDeclOwned {
        lost,
        closed,
        going_down,
        start,
    } = safe;
    [lost, closed, going_down, start].into_iter().flatten()
}

/// `safe` with each value one Rust expression, or an error.
fn checked(safe: &SafeDeclOwned) -> Result<SafeDeclOwned> {
    let mut safe = safe.clone();
    for value in values_mut(&mut safe) {
        *value = names::expression(value)?;
    }
    Ok(safe)
}

/// The attribute of a [checked] declaration.
fn safe_attr(safe: &SafeDeclOwned) -> String {
    format!("#[safe({safe})]\n")
}

/// The `keys` of a `mounts!` array, which the macro adds by itself.
fn is_slot_keys(level: &ApiLevelOwned, item: &ApiItemOwned) -> bool {
    let ApiItemKindOwned::Keys { of, .. } = &item.kind else {
        return false;
    };
    level
        .items
        .iter()
        .any(|array| array.id == *of && matches!(array.kind, ApiItemKindOwned::Mount { .. }))
}

/// Whether the item must say what it changes, itself or by its trait.
fn needs_effect(item: &ApiItemOwned) -> bool {
    match &item.kind {
        ApiItemKindOwned::Method { .. } | ApiItemKindOwned::FlowSink { .. } => true,
        ApiItemKindOwned::Stream { is_up, .. } => !is_up,
        ApiItemKindOwned::Property { access, .. } => {
            matches!(
                access,
                PropertyAccess::ReadWrite { .. } | PropertyAccess::WriteOnly
            )
        }
        ApiItemKindOwned::StreamFn { .. }
        | ApiItemKindOwned::Trait { .. }
        | ApiItemKindOwned::Keys { .. }
        | ApiItemKindOwned::Mount { .. } => false,
    }
}

fn item_effects(item: &ApiItemOwned) -> Effects {
    item.meta
        .as_ref()
        .map_or(Effects::NONE, |meta| meta.effects)
}

fn effect(effects: Effects) -> Result<String> {
    if !effects.unknown().is_empty() {
        bail!("its effects ({effects}) have one that this version doesn't know");
    }
    let names: Vec<_> = effects.names().collect();
    Ok(format!("#[effect({})]\n", names.join(", ")))
}

fn track(track: &TrackOwned) -> Result<String> {
    let mut args = vec![track.layout.name().to_owned()];
    if !track.dims.is_empty() {
        let dims = track
            .dims
            .iter()
            .map(|dim| names::ident(dim))
            .collect::<Result<Vec<_>>>()?;
        args.push(format!("dims({})", dims.join(", ")));
    }
    if track.flags {
        args.push("flags".to_owned());
    }
    Ok(format!("#[track({})]\n", args.join(", ")))
}

/// The attributes of a trait or an item but for its safe values, its effects and its track, which depend on where they
/// are.
fn meta_attrs(meta: &MetaOwned) -> Result<String> {
    let mut out = String::new();
    match meta.claim {
        None => {}
        Some(ClaimMode::Exclusive) => out.push_str("#[claim]\n"),
        Some(ClaimMode::Shared) => out.push_str("#[claim(shared)]\n"),
        Some(ClaimMode::Observe) => out.push_str("#[claim(observe)]\n"),
    }
    for shares in &meta.shares {
        let mut args = vec![];
        if let Some(index) = shares.index {
            args.push(format!("index = {}", index.0));
        }
        for (name, list) in [("pins", &shares.pins), ("peripherals", &shares.peripherals)] {
            if !list.is_empty() {
                args.push(format!("{name} = {:?}", list.join(", ")));
            }
        }
        out.push_str(&format!("#[shares({})]\n", args.join(", ")));
    }
    if !meta.labels.is_empty() {
        let labels: Vec<_> = meta
            .labels
            .iter()
            .map(|label| format!("{label:?}"))
            .collect();
        out.push_str(&format!("#[label({})]\n", labels.join(", ")));
    }
    if meta.staged {
        out.push_str("#[staged]\n");
    }
    if let Some(lifecycle) = &meta.lifecycle {
        out.push_str(&format!("#[lifecycle({lifecycle})]\n"));
    }
    Ok(out)
}

/// Whether a trailing argument of this type has `default` without saying so.
fn is_natural_default(ty: &TypeOwned, default: &str) -> bool {
    let default: String = default.split_whitespace().collect();
    match ty {
        TypeOwned::Option { .. } => default == "None",
        TypeOwned::Vec(_) | TypeOwned::String | TypeOwned::MaxLen { .. } => {
            default == "Default::default()"
        }
        _ => false,
    }
}
