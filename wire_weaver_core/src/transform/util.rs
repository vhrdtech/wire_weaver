use super::crate_walker::{CrateContext, Scratch};
use super::snapshot::OwnDefinitions;
use anyhow::{Context, Result, anyhow};
use proc_macro2::Ident;
use semver::Version;
use shrink_wrap::ElementSize;
use syn::parse::{Parse, ParseStream};
use syn::{Attribute, Expr, ExprLit, Lit, Meta, Token, UseTree};
use ww_self::{Batching, Delivery, FlowControl, OptionalOwned, Repr};
use ww_version::WireVersion;

pub(crate) fn collect_docs(attrs: &[Attribute]) -> Vec<String> {
    let mut docs = vec![];
    for attr in attrs.iter() {
        if !attr.path().is_ident("doc") {
            continue;
        }
        if let Meta::NameValue(name_value) = &attr.meta
            && let Expr::Lit(expr_lit) = &name_value.value
            && let Lit::Str(lit_str) = &expr_lit.lit
        {
            docs.push(lit_str.value());
        }
    }
    let trim_space = docs
        .iter()
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take_while(|c| c.is_whitespace()).count())
        .min();
    if let Some(trim_space) = trim_space {
        for doc in docs.iter_mut() {
            for _ in 0..trim_space {
                if doc.is_empty() {
                    break;
                }
                doc.remove(0);
            }
        }
    }
    docs
}

/// `#[since = "w2.1"]`: the wire revision that added the item (EVO-24). A crate version (`"0.2.0"`), the form before
/// wire versions, is refused with a hint. An item of a type shared by several lines of one crate names a revision per
/// line, `#[since = "w1.5, w2.2"]` (EVO-37): the one on the line of the API root being loaded is taken; loaded on
/// its own (a shared `#[ww_trait]`'s check), on no line, it is `None`.
pub(crate) fn get_since_attr(
    attrs: &[Attribute],
    current_crate: &CrateContext,
    scratch: &Scratch,
) -> Result<Option<WireVersion>> {
    let Some(attr) = attrs.iter().find(|a| a.path().is_ident("since")) else {
        return Ok(None);
    };
    let Meta::NameValue(name_value) = &attr.meta else {
        return Err(anyhow!("expected #[since = \"w<line>.<revision>\"]")
            .context(current_crate.err_context()));
    };
    let Expr::Lit(ExprLit {
        lit: Lit::Str(lit_str),
        ..
    }) = &name_value.value
    else {
        return Err(anyhow!("expected #[since = \"w<line>.<revision>\"]")
            .context(current_crate.err_context()));
    };
    let value = lit_str.value();
    let parse = |value: &str| {
        value.parse::<WireVersion>().map_err(|e| {
            if Version::parse(value).is_ok() {
                anyhow!(
                    "#[since = \"{value}\"] names a crate version: `#[since]` names the wire revision that added \
                     the item, like `#[since = \"w1.2\"]`, on the API root's wire line (`[package.metadata.wire_weaver] wire` in its Cargo.toml)"
                )
            } else {
                anyhow!("#[since = \"{value}\"]: {e}")
            }
        })
    };
    let revisions = value
        .split(',')
        .map(|v| parse(v.trim()))
        .collect::<Result<Vec<_>>>()
        .context(current_crate.err_context())?;
    // the line the item is loaded for: the root's for an item of the root's crate, else its own crate's
    let line = match &scratch.root {
        Some((root_crate, wire)) if root_crate == current_crate.version() => wire.map(|w| w.line),
        _ => current_crate.wire.map(|w| w.line),
    };
    // w0, the design line (EVO-41): breaks are accepted, so a revision says nothing about what a peer has
    if line.is_some_and(|line| line.0 == 0) {
        // a type shared with released lines of one crate (EVO-37) keeps their revisions, they don't apply here
        let shared = current_crate.has_roots_table()?;
        return match revisions.iter().any(|r| r.is_design_line() || !shared) {
            true => Err(anyhow!(
                "#[since = \"{value}\"] on w0, the design line: breaks are accepted there and revisions mean nothing \
                 (docs/evolution/versions.md#w0-the-design-line). Remove it; items added after the first release, \
                 `w1.0`, take `#[since]`"
            ))
            .context(current_crate.err_context()),
            false => Ok(None),
        };
    }
    if let [one] = revisions.as_slice() {
        return Ok(Some(*one));
    }
    // a type shared by several lines of one crate (EVO-37): one revision per line, the root's line picks
    // a shared trait loaded on its own (its `#[ww_trait]` check) is on no line: its revision per line doesn't apply
    let Some(line) = line else {
        return Ok(None);
    };
    let mut on_line = revisions.iter().filter(|r| r.line == line);
    match (on_line.next(), on_line.next()) {
        (Some(since), None) => Ok(Some(*since)),
        (None, _) => Err(anyhow!(
            "#[since = \"{value}\"] names no revision of line {}, the line of the API root it is loaded for: add one \
             (`w{}.0` when the item was there from the line's start)",
            line.0,
            line.0
        ))
        .context(current_crate.err_context()),
        (Some(_), Some(_)) => Err(anyhow!("#[since = \"{value}\"] names line {} twice", line.0))
            .context(current_crate.err_context()),
    }
}

/// The arguments of a trait's `#[ww_api_root(..)]`: none when it has no such attribute or a bare one.
pub(crate) fn get_root_args(attrs: &[Attribute], current_crate: &CrateContext) -> Result<RootArgs> {
    let Some(attr) = attrs.iter().find(|a| super::bus::is_root_attr(a)) else {
        return Ok(RootArgs::default());
    };
    if matches!(attr.meta, Meta::Path(_)) {
        return Ok(RootArgs::default());
    }
    let tokens = attr.meta.require_list().map(|list| list.tokens.clone());
    tokens
        .and_then(parse_root_args)
        .map_err(|e| anyhow!("{e}"))
        .context(current_crate.err_context())
}

/// `wire = "w2.3"` of `#[ww_api_root(wire = "w2.3")]` (EVO-24), the test entry point (EVO-31): `None` when the
/// trait has no `#[ww_api_root]` or no `wire`, its wire version then comes from `Cargo.toml`.
pub(crate) fn get_wire_attr(
    attrs: &[Attribute],
    current_crate: &CrateContext,
) -> Result<Option<WireVersion>> {
    Ok(get_root_args(attrs, current_crate)?.wire)
}

/// `short_name = "pw"` of `#[ww_api_root(short_name = "pw")]` (API-81): `None` when the trait has no `#[ww_api_root]`
/// or no `short_name`.
pub(crate) fn get_short_name_attr(
    attrs: &[Attribute],
    current_crate: &CrateContext,
) -> Result<Option<String>> {
    Ok(get_root_args(attrs, current_crate)?.short_name)
}

/// `own_definitions = ".."` of `#[ww_api_root(..)]` (INT-31), the default without one.
pub(crate) fn get_own_definitions_attr(
    attrs: &[Attribute],
    current_crate: &CrateContext,
) -> Result<OwnDefinitions> {
    Ok(get_root_args(attrs, current_crate)?
        .own_definitions
        .unwrap_or_default())
}

/// The arguments of `#[ww_api_root(..)]`, shared with the `ww_api_root` macro.
#[derive(Default)]
pub struct RootArgs {
    /// `wire = "w2.3"`: the wire version, in test crates only (EVO-31).
    pub wire: Option<WireVersion>,
    /// `detail = Type`: the type of the typed details of the device's common errors (API-80), an evolvable
    /// (`Unsized`) enum or struct without a lifetime parameter.
    pub detail: Option<syn::Type>,
    /// `short_name = "pw"`: the device's short product name (API-81), checked by [ww_self::short_name::check].
    pub short_name: Option<String>,
    /// `own_definitions = "left_out"`: what the introspection data has of this crate's traits and types (INT-31).
    pub own_definitions: Option<OwnDefinitions>,
}

const ROOT_ARGS: &str = "#[ww_api_root] takes `wire = \"w<line>.<revision>\"` (test crates), `detail = Type` (API-80), \
                         `short_name = \"pw\"` (API-81) and `own_definitions = \"left_out\"` (INT-31)";

/// Parses the arguments of `#[ww_api_root(wire = "w2.3", detail = Holder, short_name = "pw")]`; refuses a detail type
/// with a lifetime (borrowed and owned forms of a detail are the same type) and a text that is no short name.
pub fn parse_root_args(tokens: proc_macro2::TokenStream) -> syn::Result<RootArgs> {
    if tokens.is_empty() {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            "expected `wire = \"w<line>.<revision>\"`, `detail = Type`, `short_name = \"pw\"` or \
             `own_definitions = \"left_out\"`; outside tests the wire version lives in Cargo.toml, `[package.metadata.wire_weaver] wire = \"w1.0\"` with a bare \
             `#[ww_api_root]` (EVO-31)",
        ));
    }
    syn::parse::Parser::parse2(parse_root_args_inner, tokens)
}

fn parse_root_args_inner(input: ParseStream) -> syn::Result<RootArgs> {
    let mut args = RootArgs::default();
    while !input.is_empty() {
        let name: Ident = input
            .parse()
            .map_err(|e| syn::Error::new(e.span(), ROOT_ARGS))?;
        input.parse::<Token![=]>()?;
        match name.to_string().as_str() {
            "wire" if args.wire.is_none() => {
                let lit: Lit = input.parse()?;
                let Lit::Str(lit_str) = &lit else {
                    return Err(syn::Error::new_spanned(
                        &lit,
                        "expected a string: `wire = \"w2.3\"`",
                    ));
                };
                let wire = lit_str.value().parse::<WireVersion>().map_err(|e| {
                    syn::Error::new_spanned(lit_str, format!("wire = \"{}\": {e}", lit_str.value()))
                })?;
                args.wire = Some(wire);
            }
            "detail" if args.detail.is_none() => {
                let ty: syn::Type = input.parse()?;
                if let Some(lifetime) = first_lifetime(&ty) {
                    return Err(syn::Error::new(
                        lifetime,
                        "a common-error detail type takes no lifetime: its borrowed and owned forms are the same \
                         type, a reason with text is an enum variant with its doc line (API-80)",
                    ));
                }
                args.detail = Some(ty);
            }
            "short_name" if args.short_name.is_none() => {
                let lit_str: syn::LitStr = input.parse().map_err(|e| {
                    syn::Error::new(e.span(), "expected a string: `short_name = \"pw\"`")
                })?;
                let name = lit_str.value();
                ww_self::short_name::check(&name).map_err(|e| {
                    syn::Error::new_spanned(&lit_str, format!("short_name = \"{name}\": {e}"))
                })?;
                args.short_name = Some(name);
            }
            "own_definitions" if args.own_definitions.is_none() => {
                let lit_str: syn::LitStr = input.parse().map_err(|e| {
                    syn::Error::new(
                        e.span(),
                        "expected a string: `own_definitions = \"left_out\"`",
                    )
                })?;
                args.own_definitions = Some(match lit_str.value().as_str() {
                    "sent" => OwnDefinitions::Sent,
                    "left_out" => OwnDefinitions::LeftOut,
                    other => {
                        return Err(syn::Error::new_spanned(
                            &lit_str,
                            format!(
                                "own_definitions = \"{other}\": expected \"sent\" (the default) or \"left_out\""
                            ),
                        ));
                    }
                });
            }
            "wire" | "detail" | "short_name" | "own_definitions" => {
                return Err(syn::Error::new_spanned(
                    &name,
                    format!("`{name}` given twice"),
                ));
            }
            _ => return Err(syn::Error::new_spanned(&name, ROOT_ARGS)),
        }
        if input.is_empty() {
            break;
        }
        input.parse::<Token![,]>()?;
    }
    Ok(args)
}

/// The span of the first lifetime in `ty`, `'_` and `'static` included.
fn first_lifetime(ty: &syn::Type) -> Option<proc_macro2::Span> {
    let tokens = quote::ToTokens::to_token_stream(ty);
    first_lifetime_in(tokens)
}

fn first_lifetime_in(tokens: proc_macro2::TokenStream) -> Option<proc_macro2::Span> {
    use proc_macro2::TokenTree;
    for tt in tokens {
        match tt {
            TokenTree::Punct(p) if p.as_char() == '\'' => return Some(p.span()),
            TokenTree::Group(g) => {
                if let Some(span) = first_lifetime_in(g.stream()) {
                    return Some(span);
                }
            }
            _ => {}
        }
    }
    None
}

/// `local = "Name"` of `#[ww_trait(local = "Name")]` (CLT-58): the name of the trait's local trait, which a parent
/// level's local trait names in its accessor. `None` for a bare `#[ww_trait]` and for `#[ww_api_root]`, whose local
/// trait is named by `ww_codegen!(crate :: Api, local_trait = "..")`.
pub(crate) fn get_local_attr(
    attrs: &[Attribute],
    current_crate: &CrateContext,
) -> Result<Option<String>> {
    let Some(attr) = attrs.iter().find(|a| a.path().is_ident("ww_trait")) else {
        return Ok(None);
    };
    if matches!(attr.meta, Meta::Path(_)) {
        return Ok(None);
    }
    let tokens = attr.meta.require_list().map(|list| list.tokens.clone());
    tokens
        .and_then(parse_local_arg)
        .map(|ident| Some(ident.to_string()))
        .map_err(|e| anyhow!("{e}"))
        .context(current_crate.err_context())
}

/// The one argument of `#[ww_trait(local = "Name")]`, shared with the `ww_trait` macro.
pub fn parse_local_arg(tokens: proc_macro2::TokenStream) -> syn::Result<Ident> {
    let name_value: syn::MetaNameValue = syn::parse2(tokens)?;
    if !name_value.path.is_ident("local") {
        return Err(syn::Error::new_spanned(
            &name_value.path,
            "#[ww_trait] takes one argument, `local = \"Name\"`: the name of its local trait (CLT-58); a trait's \
             global id is not written in code (API-20) and a wire version belongs to the crate's Cargo.toml (EVO-31)",
        ));
    }
    let Expr::Lit(syn::ExprLit {
        lit: Lit::Str(lit_str),
        ..
    }) = &name_value.value
    else {
        return Err(syn::Error::new_spanned(
            &name_value.value,
            "expected a string: `local = \"Name\"`",
        ));
    };
    lit_str.parse::<Ident>().map_err(|e| {
        syn::Error::new_spanned(
            lit_str,
            format!("local = \"{}\" must be a trait name: {e}", lit_str.value()),
        )
    })
}

/// Delivery kind of a `stream!` from `#[counted]` / `#[reliable]`, plain without either. Not allowed on `sink!`.
pub(crate) fn get_delivery_attr(
    attrs: &[Attribute],
    is_up: bool,
    current_crate: &CrateContext,
) -> Result<Delivery> {
    let mut delivery = Delivery::Plain;
    for attr in attrs {
        let d = if attr.path().is_ident("counted") {
            Delivery::Counted
        } else if attr.path().is_ident("reliable") {
            Delivery::Reliable
        } else {
            continue;
        };
        if !matches!(attr.meta, Meta::Path(_)) {
            return Err(
                anyhow!("expected #[counted] or #[reliable] without arguments")
                    .context(current_crate.err_context()),
            );
        }
        if !is_up {
            return Err(anyhow!(
                "#[counted] and #[reliable] are only supported on stream!, not on sink! (see #[credit])"
            )
            .context(current_crate.err_context()));
        }
        if delivery != Delivery::Plain {
            return Err(
                anyhow!("a stream is either #[counted] or #[reliable], not both")
                    .context(current_crate.err_context()),
            );
        }
        delivery = d;
    }
    Ok(delivery)
}

/// `#[stream(T)]`, `#[stream(T, counted)]` or `#[stream(T, reliable)]` on a trait fn: a stream function (API-31),
/// optionally with `batched`, `batched(untimed)` or `batched(time = Tm)` after the delivery (API-41, API-61).
pub(crate) struct StreamFnAttr {
    pub ty: syn::Type,
    pub delivery: Delivery,
    pub batched: Option<Batched>,
}

/// How a stream is batched (API-41): `batched`, `batched(untimed)`, or `batched(time = Tm)` for a timed stream whose
/// items carry a `ww_si::Timed<T, Tm>` other than the default `DeviceMicros<u32>` (API-61).
#[derive(Clone)]
pub(crate) struct Batched {
    pub batching: Batching,
    /// `Tm` of `batched(time = Tm)`, written in the API crate
    pub time: Option<syn::Type>,
}

impl Batched {
    const TIMED: Batched = Batched {
        batching: Batching::Timed,
        time: None,
    };
}

impl Parse for StreamFnAttr {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let ty = input.parse()?;
        let mut delivery = None;
        let mut batched = None;
        while !input.is_empty() {
            let _comma: Token![,] = input.parse()?;
            if input.is_empty() {
                break;
            }
            let kind: Ident = input.parse()?;
            match kind.to_string().as_str() {
                "batched" => {
                    if batched.is_some() {
                        return Err(syn::Error::new(kind.span(), "batched given twice"));
                    }
                    batched = Some(parse_batching(input)?);
                }
                k @ ("plain" | "counted" | "reliable") => {
                    if delivery.is_some() || batched.is_some() {
                        return Err(syn::Error::new(
                            kind.span(),
                            "one delivery (counted or reliable), right after the item type, before batched",
                        ));
                    }
                    delivery = Some(match k {
                        "plain" => Delivery::Plain,
                        "counted" => Delivery::Counted,
                        _ => Delivery::Reliable,
                    });
                }
                u => {
                    return Err(syn::Error::new(
                        kind.span(),
                        format!("unknown stream kind {u}, expected counted, reliable or batched"),
                    ));
                }
            }
        }
        Ok(StreamFnAttr {
            ty,
            delivery: delivery.unwrap_or(Delivery::Plain),
            batched,
        })
    }
}

/// What follows `batched`: nothing, `(untimed)` or `(time = Tm)`.
fn parse_batching(input: ParseStream) -> syn::Result<Batched> {
    if !input.peek(syn::token::Paren) {
        return Ok(Batched::TIMED);
    }
    let content;
    syn::parenthesized!(content in input);
    parse_batching_args(&content, "batched")
}

/// Inside the parentheses of `batched(..)`: `untimed`, or `time = Tm`.
fn parse_batching_args(input: ParseStream, written: &str) -> syn::Result<Batched> {
    let expected =
        || format!("expected {written}, {written}(untimed) or {written}(time = DeviceMillis<u32>)");
    let form: Ident = input.parse()?;
    if form == "untimed" && input.is_empty() {
        return Ok(Batched {
            batching: Batching::Untimed,
            time: None,
        });
    }
    if form == "time" && input.peek(Token![=]) {
        let _eq: Token![=] = input.parse()?;
        let time: syn::Type = input.parse()?;
        if !input.is_empty() {
            return Err(syn::Error::new(input.span(), expected()));
        }
        return Ok(Batched {
            batching: Batching::Timed,
            time: Some(time),
        });
    }
    Err(syn::Error::new(form.span(), expected()))
}

/// `#[batched]`, `#[batched(untimed)]` or `#[batched(time = Tm)]` next to `stream!` (API-41, API-61), None without
/// it. Not allowed on `sink!`.
pub(crate) fn get_batched_attr(
    attrs: &[Attribute],
    is_up: bool,
    current_crate: &CrateContext,
) -> Result<Option<Batched>> {
    let mut batched = None;
    for attr in attrs.iter().filter(|a| a.path().is_ident("batched")) {
        if !is_up {
            return Err(
                anyhow!("#[batched] is only supported on stream!, not on sink!")
                    .context(current_crate.err_context()),
            );
        }
        if batched.is_some() {
            return Err(anyhow!("#[batched] given twice").context(current_crate.err_context()));
        }
        let batching = match &attr.meta {
            Meta::Path(_) => Batched::TIMED,
            Meta::List(_) => attr
                .parse_args_with(|input: ParseStream| parse_batching_args(input, "#[batched]"))
                .context(current_crate.err_context())?,
            Meta::NameValue(_) => {
                return Err(anyhow!(
                    "expected #[batched], #[batched(untimed)] or #[batched(time = DeviceMillis<u32>)]"
                )
                    .context(current_crate.err_context()));
            }
        };
        batched = Some(batching);
    }
    Ok(batched)
}

/// The `#[stream(..)]` attribute of a trait fn, `None` for an ordinary method.
pub(crate) fn get_stream_fn_attr(
    attrs: &[Attribute],
    current_crate: &CrateContext,
) -> Result<Option<StreamFnAttr>> {
    let Some(attr) = attrs.iter().find(|a| a.path().is_ident("stream")) else {
        return Ok(None);
    };
    let parsed = attr
        .parse_args::<StreamFnAttr>()
        .context(
            "expected #[stream(ItemType)] or #[stream(ItemType, counted | reliable)], optionally with batched or \
             batched(untimed) last",
        )
        .context(current_crate.err_context())?;
    Ok(Some(parsed))
}

/// `#[optional]` or `#[optional(group)]` on a method, property, stream or `ww_impl!` (API-16), `None` for a required
/// item.
pub(crate) fn get_optional_attr(
    attrs: &[Attribute],
    current_crate: &CrateContext,
) -> Result<Option<OptionalOwned>> {
    let Some(attr) = attrs.iter().find(|a| a.path().is_ident("optional")) else {
        return Ok(None);
    };
    match &attr.meta {
        Meta::Path(_) => Ok(Some(OptionalOwned { group: None })),
        Meta::List(list) => {
            let group: Ident = list.parse_args().map_err(|e| {
                anyhow!("expected #[optional] or #[optional(group)]: {e}")
                    .context(current_crate.err_context())
            })?;
            Ok(Some(OptionalOwned {
                group: Some(group.to_string()),
            }))
        }
        Meta::NameValue(_) => Err(anyhow!("expected #[optional] or #[optional(group)]")
            .context(current_crate.err_context())),
    }
}

/// Flow control of a sink: `#[credit]` (see `docs/api/streams.md`), `None` for a plain sink.
pub(crate) fn get_flow_attr(
    attrs: &[Attribute],
    is_up: bool,
    current_crate: &CrateContext,
) -> Result<Option<FlowControl>> {
    let Some(attr) = attrs.iter().find(|a| a.path().is_ident("credit")) else {
        return Ok(None);
    };
    if !matches!(attr.meta, Meta::Path(_)) {
        return Err(
            anyhow!("expected #[credit] without arguments").context(current_crate.err_context())
        );
    }
    if is_up {
        return Err(
            anyhow!("#[credit] is only supported on sink!, not on stream!")
                .context(current_crate.err_context()),
        );
    }
    Ok(Some(FlowControl::Credit))
}

/// Path segments leading to `type_name` imported by a `use` tree and the name it has there, e.g. `([a, b], Ty)` for
/// `use a::{b::Ty, Other}` and `([a], Ty)` for `use a::Ty as Renamed` looked up as `Renamed`.
pub(crate) fn use_tree_path_to<'t>(
    tree: &'t UseTree,
    type_name: &str,
) -> Option<(Vec<&'t Ident>, &'t Ident)> {
    use_tree_leaves(tree)
        .into_iter()
        .find_map(|(path, leaf)| match leaf {
            UseLeaf::Name(name) if name == type_name => Some((path, name)),
            UseLeaf::Rename { name, rename } if rename == type_name => Some((path, name)),
            _ => None,
        })
}

/// What a `use` tree brings in at the end of a path.
pub(crate) enum UseLeaf<'t> {
    /// `use a::Ty`
    Name(&'t Ident),
    /// `use a::Ty as Renamed`
    Rename { name: &'t Ident, rename: &'t Ident },
    /// `use a::*`
    Glob,
}

/// Everything a `use` tree imports, each with the path segments leading to it.
pub(crate) fn use_tree_leaves(tree: &UseTree) -> Vec<(Vec<&Ident>, UseLeaf<'_>)> {
    match tree {
        UseTree::Path(use_path) => use_tree_leaves(&use_path.tree)
            .into_iter()
            .map(|(mut path, leaf)| {
                // `use a::b::{self}` imports `b` itself, `use a::b::{self as c}` names it `c`
                let leaf = match leaf {
                    UseLeaf::Name(name) if path.is_empty() && name == "self" => {
                        UseLeaf::Name(&use_path.ident)
                    }
                    UseLeaf::Rename { name, rename } if path.is_empty() && name == "self" => {
                        UseLeaf::Rename {
                            name: &use_path.ident,
                            rename,
                        }
                    }
                    leaf => {
                        path.insert(0, &use_path.ident);
                        leaf
                    }
                };
                (path, leaf)
            })
            .collect(),
        UseTree::Name(use_name) => vec![(vec![], UseLeaf::Name(&use_name.ident))],
        UseTree::Rename(use_rename) => vec![(
            vec![],
            UseLeaf::Rename {
                name: &use_rename.ident,
                rename: &use_rename.rename,
            },
        )],
        UseTree::Glob(_) => vec![(vec![], UseLeaf::Glob)],
        UseTree::Group(use_group) => use_group.items.iter().flat_map(use_tree_leaves).collect(),
    }
}

/// Paths of the glob imports in a `use` tree: `use a::b::*` gives `[a, b]`.
pub(crate) fn use_tree_globs(tree: &UseTree) -> Vec<Vec<&Ident>> {
    match tree {
        UseTree::Path(use_path) => use_tree_globs(&use_path.tree)
            .into_iter()
            .map(|mut path| {
                path.insert(0, &use_path.ident);
                path
            })
            .collect(),
        UseTree::Glob(_) => vec![vec![]],
        UseTree::Name(_) | UseTree::Rename(_) => vec![],
        UseTree::Group(use_group) => use_group.items.iter().flat_map(use_tree_globs).collect(),
    }
}

/// All names imported by a `use` tree with the path segments leading to them, renames and globs are skipped.
pub(crate) fn use_tree_names(tree: &UseTree) -> Vec<(Vec<&Ident>, &Ident)> {
    match tree {
        UseTree::Path(use_path) => use_tree_names(&use_path.tree)
            .into_iter()
            .map(|(mut path, name)| match path.is_empty() && name == "self" {
                // `use a::b::{self}` imports `b` itself
                true => (path, &use_path.ident),
                false => {
                    path.insert(0, &use_path.ident);
                    (path, name)
                }
            })
            .collect(),
        UseTree::Name(use_name) => vec![(vec![], &use_name.ident)],
        UseTree::Rename(_) | UseTree::Glob(_) => vec![],
        UseTree::Group(use_group) => use_group.items.iter().flat_map(use_tree_names).collect(),
    }
}

/// Finds the `#[derive_shrink_wrap(..)]` attribute (the new, unified syntax) among `attrs` and
/// parses its directives. Returns `Args::default()` when the attribute is absent, e.g. for a
/// plain type that isn't (de)serialized with ShrinkWrap.
pub(crate) fn derive_shrink_wrap_args(
    attrs: &[Attribute],
    current_crate: &CrateContext,
) -> Result<Args> {
    let Some(attr) = attrs
        .iter()
        .find(|a| a.path().is_ident("derive_shrink_wrap"))
    else {
        return Ok(Args::default());
    };
    match &attr.meta {
        Meta::Path(_) => Ok(Args::default()),
        Meta::List(meta_list) => syn::parse2(meta_list.tokens.clone())
            .map_err(|e| anyhow!("{e}").context(current_crate.err_context())),
        Meta::NameValue(_) => Err(anyhow!(
            "expected #[derive_shrink_wrap] or #[derive_shrink_wrap(..)]"
        )
        .context(current_crate.err_context())),
    }
}

/// Trimmed down version of shrink_wrap_derive's `Args`, keeping only the directives relevant to
/// wire_weaver_core: `size_assumption` (`final_structure`/`self_describing`/`sized`), `ww_repr`, `sparse`
/// (TOOL-11: the API model needs to know a struct is sparse to decode it dynamically) and `fixed_layout` (same
/// bytes as without it, but it makes a struct without a size assumption `sized`, as the derive does),
/// `no_future_version`, `future_version = <Name>` (whether an enum has the SW-47 catch-all, EVO-10) and
/// `transparent` (DER-18: the struct is its one field on the wire, with that field's size class).
#[derive(Clone, Debug, Default)]
pub(crate) struct Args {
    pub(crate) size_assumption: Option<ElementSize>,
    pub(crate) ww_repr: Option<Repr>,
    pub(crate) sparse: bool,
    pub(crate) fixed_layout: bool,
    pub(crate) no_future_version: bool,
    pub(crate) future_version: Option<String>,
    pub(crate) transparent: bool,
    /// `owned` is among the directives: a type with a lifetime has a `<Name>Owned` form.
    pub(crate) owned: bool,
}

impl Parse for Args {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut size_assumption = None;
        let mut ww_repr = None;
        let mut sparse = false;
        let mut fixed_layout = false;
        let mut no_future_version = false;
        let mut future_version = None;
        let mut transparent = false;
        let mut owned = false;

        while !input.is_empty() {
            let ident: Ident = input.parse()?;
            match ident.to_string().as_str() {
                "final_structure" => {
                    set_size_assumption(
                        &mut size_assumption,
                        ElementSize::UnsizedFinalStructure,
                        &ident,
                    )?;
                }
                "self_describing" => {
                    set_size_assumption(&mut size_assumption, ElementSize::SelfDescribing, &ident)?;
                }
                "sized" => {
                    set_size_assumption(
                        &mut size_assumption,
                        ElementSize::Sized { size_bits: 0 },
                        &ident,
                    )?;
                }
                "ww_repr" => {
                    input.parse::<Token![=]>()?;
                    let repr_ident: Ident = input.parse()?;
                    ww_repr =
                        Some(parse_repr(repr_ident.to_string().as_str()).ok_or_else(|| {
                            syn::Error::new(
                                repr_ident.span(),
                                "expected one of: unib32, nib, u1..u32, ub<N>",
                            )
                        })?);
                }
                "sparse" => sparse = true,
                "fixed_layout" => fixed_layout = true,
                "transparent" => transparent = true,
                "head_tail" => {
                    return Err(syn::Error::new(
                        ident.span(),
                        "a head_tail type has a wire format of its own and no ShrinkWrap serdes, it can't be \
                         used in an API",
                    ));
                }
                "owned" => {
                    owned = true;
                    if input.peek(syn::token::Paren) {
                        let _group: proc_macro2::Group = input.parse()?;
                    }
                }
                "borrowed" | "derive" | "derive_owned" | "derive_borrowed" | "cfg_attr"
                | "cfg_attr_owned" | "cfg_attr_borrowed" | "discriminants" | "crate_path"
                | "non_exhaustive" | "display" | "series" | "niche" | "elide_defaults"
                | "custom_wire_hash" => {
                    // Directives irrelevant to wire_weaver_core's introspection (it only cares
                    // about `ww_repr`, the size assumption and `sparse`) - skip their arguments, if any.
                    // `elide_defaults` (SW-85) changes which bytes a value takes, not how they read: the
                    // model has no `#[default]` values to elide by (INT-10), so its writers write every field.
                    if input.peek(syn::token::Paren) {
                        let _group: proc_macro2::Group = input.parse()?;
                    }
                }
                "validate" => {
                    input.parse::<Token![=]>()?;
                    let _path: syn::Path = input.parse()?;
                }
                "no_future_version" => no_future_version = true,
                "future_version" => {
                    // the variant is left out of the API model's variants (SW-16, SW-47)
                    input.parse::<Token![=]>()?;
                    let name: Ident = input.parse()?;
                    future_version = Some(name.to_string());
                }
                u => {
                    return Err(syn::Error::new(
                        ident.span(),
                        format!(
                            "unsupported directive '{u}', expected one of: {SUPPORTED_DIRECTIVES}"
                        ),
                    ));
                }
            }

            if input.is_empty() {
                break;
            }
            input.parse::<Token![,]>()?;
        }

        Ok(Args {
            size_assumption,
            ww_repr,
            sparse,
            fixed_layout,
            no_future_version,
            future_version,
            transparent,
            owned,
        })
    }
}

const SUPPORTED_DIRECTIVES: &str = "final_structure, self_describing, sized, sparse, fixed_layout, transparent, validate = <path>, ww_repr=<u1,u2,..,nib,unib32,u8,..>";

/// Sets `size_assumption`, erroring if it was already set by an earlier directive since
/// `final_structure`, `self_describing` and `sized` are mutually exclusive.
fn set_size_assumption(
    size_assumption: &mut Option<ElementSize>,
    value: ElementSize,
    ident: &Ident,
) -> syn::Result<()> {
    if size_assumption.is_some() {
        return Err(syn::Error::new(
            ident.span(),
            "'final_structure', 'self_describing' and 'sized' are mutually exclusive, only one can be specified",
        ));
    }
    *size_assumption = Some(value);
    Ok(())
}

fn parse_repr(s: &str) -> Option<Repr> {
    if s == "unib32" || s == "UNib32" {
        return Some(Repr::UNib32);
    }
    if s == "nib" || s == "Nibble" {
        return Some(Repr::Nibble);
    }
    if let Some(s) = s.strip_prefix("ub") {
        let bits: u8 = s.parse().ok()?;
        return Some(Repr::BitAligned(bits));
    }
    let s = s.strip_prefix("u")?;
    let bits: u8 = s.parse().ok()?;
    match bits {
        8 => Some(Repr::ByteAlignedU8),
        16 => Some(Repr::ByteAlignedU16),
        32 => Some(Repr::ByteAlignedU32),
        other => Some(Repr::BitAligned(other)),
    }
}

#[cfg(test)]
mod derive_shrink_wrap_args_tests {
    use super::Args;
    use quote::quote;
    use syn::parse2;

    #[test]
    fn ignores_directives_it_does_not_care_about() {
        let ts = quote! {
            borrowed, owned(feature = "std"), ww_repr = nib,
            derive(Clone, Debug), derive_owned(Clone), derive_borrowed(Copy),
            cfg_attr(feature = "a"), cfg_attr_owned(feature = "b", derive(X)),
            cfg_attr_borrowed(feature = "c"), custom_wire_hash, discriminants, display, sized
        };
        let args: Args = parse2(ts).unwrap();
        assert!(args.ww_repr.is_some());
        assert!(args.size_assumption.is_some());
    }

    #[test]
    fn fixed_layout_and_head_tail() {
        let args: Args = parse2(quote! { borrowed, fixed_layout, ww_repr = u8 }).unwrap();
        assert!(args.fixed_layout);
        assert!(args.size_assumption.is_none());
        let err = parse2::<Args>(quote! { head_tail })
            .unwrap_err()
            .to_string();
        assert!(err.contains("can't be used in an API"), "{err}");
    }
}

#[cfg(test)]
mod stream_fn_attr_tests {
    use super::StreamFnAttr;
    use ww_self::{Batching, Delivery};

    fn parse(s: &str) -> syn::Result<(Delivery, Option<Batching>)> {
        syn::parse_str::<StreamFnAttr>(s).map(|a| (a.delivery, a.batched.map(|b| b.batching)))
    }

    #[test]
    fn batched_time() {
        let a =
            syn::parse_str::<StreamFnAttr>("Sample, counted, batched(time = DeviceMillis<u32>)")
                .unwrap();
        let b = a.batched.unwrap();
        assert_eq!(b.batching, Batching::Timed);
        let time = b.time.unwrap();
        assert_eq!(quote::quote!(#time).to_string(), "DeviceMillis < u32 >");
        assert!(syn::parse_str::<StreamFnAttr>("Sample, batched(time)").is_err());
        assert!(syn::parse_str::<StreamFnAttr>("Sample, batched(time = u32, x)").is_err());
        assert!(syn::parse_str::<StreamFnAttr>("Sample, batched(timed)").is_err());
    }

    #[test]
    fn delivery_and_batching() {
        assert_eq!(parse("u8").unwrap(), (Delivery::Plain, None));
        assert_eq!(parse("u8, counted,").unwrap(), (Delivery::Counted, None));
        assert_eq!(
            parse("Sample, reliable, batched").unwrap(),
            (Delivery::Reliable, Some(Batching::Timed))
        );
        assert_eq!(
            parse("Sample, batched").unwrap(),
            (Delivery::Plain, Some(Batching::Timed))
        );
        assert_eq!(
            parse("Frame, counted, batched(untimed)").unwrap(),
            (Delivery::Counted, Some(Batching::Untimed))
        );
        assert_eq!(
            parse("Pair<u8, u16>, counted, batched").unwrap(),
            (Delivery::Counted, Some(Batching::Timed))
        );
    }

    #[test]
    fn wrong_forms() {
        for s in [
            "u8, batched, counted",
            "u8, counted, reliable",
            "u8, batched, batched",
            "u8, batched(timed)",
            "u8, batched(untimed, x)",
            "u8, lossy",
        ] {
            assert!(parse(s).is_err(), "{s}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_arg() {
        let ident = parse_local_arg(quote::quote! { local = "Review" }).unwrap();
        assert_eq!(ident, "Review");
        let e = parse_local_arg(quote::quote! { wire = "w1.0" }).unwrap_err();
        assert!(e.to_string().contains("`local = \"Name\"`"), "{e}");
        let e = parse_local_arg(quote::quote! { local = "not a name" }).unwrap_err();
        assert!(e.to_string().contains("must be a trait name"), "{e}");
        assert!(parse_local_arg(quote::quote! { local = Review }).is_err());
    }

    fn leaves(tree: &str) -> Vec<String> {
        let item: syn::ItemUse = syn::parse_str(&format!("use {tree};")).unwrap();
        use_tree_leaves(&item.tree)
            .into_iter()
            .map(|(path, leaf)| {
                let path: Vec<_> = path.iter().map(|i| i.to_string()).collect();
                let leaf = match leaf {
                    UseLeaf::Name(n) => n.to_string(),
                    UseLeaf::Rename { name, rename } => format!("{name} as {rename}"),
                    UseLeaf::Glob => "*".into(),
                };
                format!("{}::{leaf}", path.join("::"))
            })
            .collect()
    }

    #[test]
    fn self_in_a_group_imports_the_module() {
        assert_eq!(
            leaves("ww_si::units::{self, Volt}"),
            ["ww_si::units", "ww_si::units::Volt"]
        );
        assert_eq!(leaves("ww_si::units::{self as u}"), ["ww_si::units as u"]);
        let item: syn::ItemUse = syn::parse_str("use a::b::{self, C};").unwrap();
        let names: Vec<_> = use_tree_names(&item.tree)
            .into_iter()
            .map(|(p, n)| (p.len(), n.to_string()))
            .collect();
        assert_eq!(names, [(1, "b".into()), (2, "C".into())]);
    }
}
