use darling::FromMeta;
use darling::ast::NestedMeta;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::{Error, ExprArray, Ident, Path, Result, Token};
use wire_weaver_core::codegen::api_client::{SharedSubLevel, SlotLen};
use wire_weaver_core::codegen::omit::Omit;

pub(crate) struct ApiArgs {
    /// The API crate, or `crate` for the crate the macro is called in (`local_trait` only, CLT-57).
    pub(crate) dep_name: Ident,
    /// Modules from the API crate's root to the API root, empty at the crate root: `wire_v2` of
    /// `thermo_api :: wire_v2 :: Thermo` in a crate with several roots (EVO-37).
    pub(crate) modules: Vec<Ident>,
    pub(crate) trait_name: Ident,
    /// `for <server or client struct>`, optional when only `local_trait` is generated.
    pub(crate) context_ident: Option<Path>,
    pub(crate) ext: ImplExtArgs,
}

#[derive(Debug, FromMeta)]
pub(crate) struct ImplExtArgs {
    #[darling(default)]
    pub(crate) client: String,

    /// `"auto"` or a number of bytes: emit the client's `SLOT_LEN` (CLT-117).
    #[darling(default)]
    pub(crate) slot_len: Option<SlotLenArg>,

    #[darling(default)]
    pub(crate) server: bool,

    /// Emit the API as an async Rust trait of this name, with its `<Name>Dyn` companion (CLT-57).
    #[darling(default)]
    pub(crate) local_trait: String,

    /// Path of the trait made by `local_trait`, to implement on the generated client (CLT-57).
    #[darling(default)]
    pub(crate) impl_local_trait: String,

    /// Emit the promise client of this name beside `local_trait`'s trait (CLT-102): every function an
    /// `im_promise` promise, for immediate mode UIs.
    #[darling(default)]
    pub(crate) promise_client: String,

    /// `false`: the trait of `local_trait` or `impl_local_trait` is the form without `Send` (SRV-73).
    #[darling(default)]
    pub(crate) local_trait_send: Option<bool>,

    /// Path of the trait made by `local_trait`: with `server = true`, generate the handlers of its items, each
    /// forwarding to the service `wire_weaver_server::Serves` gives (SRV-49).
    #[darling(default)]
    pub(crate) serve_trait: String,

    #[darling(default)]
    pub(crate) no_alloc: bool,
    #[darling(default)]
    pub(crate) use_async: bool,

    /// Which handlers are `async fn` and which plain `fn` (SRV-21): `"device.settings.*=async, _=sync"`.
    #[darling(default)]
    pub(crate) handler_model: String,

    /// Which items run side by side through `&self` handlers (SRV-65): `"sensors.*|status=shared"`.
    #[darling(default)]
    pub(crate) receiver_model: String,

    #[darling(default)]
    pub(crate) method_model: String,

    #[darling(default)]
    pub(crate) property_model: String,

    #[darling(default)]
    pub(crate) const_model: String,

    #[darling(default)]
    pub(crate) debug_to_file: String,

    #[darling(default)]
    pub(crate) introspect: String,

    /// How the device keeps its introspection bytes (INT-16): `"none"` (or empty) or `"lz4"`.
    #[darling(default)]
    pub(crate) introspect_compression: String,

    /// `"no_docs"` or `"with_docs"`: emit `<ROOT>_BUNDLE`, the whole model as bytes (API-73).
    #[darling(default)]
    pub(crate) bundle: String,

    #[darling(default)]
    pub(crate) multi_req: bool,

    /// Which global trait paths the server resolves itself (SRV-53): `"full"`, `"compact"`, `"none"`; empty: `"full"`
    /// without introspection, `"none"` with it.
    #[darling(default)]
    pub(crate) global_paths: String,

    #[darling(default)]
    pub(crate) medium: String,

    /// Samples per batch of a `+batched` property observed in `Samples` mode (API-39), 0: the default.
    #[darling(default)]
    pub(crate) observe_batch: usize,

    /// Bytes of the outbox of each trait level with `+batched` properties (API-39), 0: the default.
    #[darling(default)]
    pub(crate) observe_outbox: usize,

    /// Element tables of each trait level under resource arrays with `+observe` properties (API-63): how many
    /// elements of it hosts observe at the same time, 0: the default (4).
    #[darling(default)]
    pub(crate) observe_elements: usize,

    /// Elements of each `#[staged]` property under resource arrays whose value waits for a commit at the same time
    /// (API-66), 0: the default (4).
    #[darling(default)]
    pub(crate) staged_elements: usize,

    /// Elements of each array of levels with a `#[lifecycle(..)]` or `#[safe(..)]` that can be armed or brought to
    /// their safe state (SRV-122), 0: the default (4). Elements past them can't be armed.
    #[darling(default)]
    pub(crate) hold_elements: usize,

    /// `false`: no level of this server can be armed (SRV-122). A level with `hold = optional` then costs nothing, and
    /// what acts at one with `hold = required` is always refused. Default `true`.
    #[darling(default)]
    pub(crate) holds: Option<bool>,

    /// `true`: a lock stands in front of every item that leaves a lasting change (CBUS-26), by its effects. The server
    /// struct hands it out with `fn node_lock(&self) -> &wire_weaver::lock::NodeLock`. Default `false`: no code for it.
    #[darling(default)]
    pub(crate) lock: bool,

    /// Levels with `+batched` properties sampled through observe cells instead of `<Level>Sampler::sample`
    /// (API-50), by their `ObserveState` field: `observe_cells = "root_foc, root_control"`.
    #[darling(default)]
    pub(crate) observe_cells: String,

    /// `false`: this firmware takes no samples of its `+batched` properties (SRV-56): no batcher, outbox or `Series`
    /// encoder, the API and the wire stay, `Samples` mode is refused with `ModeNotSupported`. Default `true`.
    #[darling(default)]
    pub(crate) observe_samples: Option<bool>,

    /// `omit = ["a.b", ..]` and `omit_if(<cfg>) = [..]`, parsed before darling (`omit_if(..) = ..` is not a `Meta`).
    #[darling(skip)]
    pub(crate) omit: Vec<Omit>,

    /// `not_observed = ["status", "bus"]` (SRV-132): `+observe` properties, or traits with them, that this server
    /// doesn't observe. Parsed before darling.
    #[darling(skip)]
    pub(crate) not_observed: Vec<String>,

    /// `sub_levels = [ww_indication::Indication => crate::IndicationClient, ..]` (CLT-68), parsed before darling.
    #[darling(skip)]
    pub(crate) sub_levels: Vec<SharedSubLevel>,

    /// `chorus = robot_bus_api::Robot` (CBUS-3): the bus API this server is a node of, parsed before darling.
    #[darling(skip)]
    pub(crate) chorus: Option<Path>,
}

/// `slot_len = "auto"` or `slot_len = 256`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SlotLenArg(pub(crate) SlotLen);

impl FromMeta for SlotLenArg {
    fn from_value(value: &syn::Lit) -> darling::Result<Self> {
        let slot_len = match value {
            syn::Lit::Str(s) if s.value() == "auto" => SlotLen::Auto,
            syn::Lit::Int(bytes) => SlotLen::Bytes(bytes.base10_parse()?),
            _ => {
                let msg = "expected slot_len = \"auto\" or a number of bytes, slot_len = 256";
                return Err(darling::Error::custom(msg).with_span(value));
            }
        };
        Ok(Self(slot_len))
    }
}

impl Parse for ApiArgs {
    fn parse(input: ParseStream) -> Result<Self> {
        let dep_name = Ident::parse_any(input)?;
        let _: Token![::] = input.parse()?;
        let mut modules = vec![];
        let mut trait_name: Ident = input.parse()?;
        while input.peek(Token![::]) {
            let _: Token![::] = input.parse()?;
            modules.push(std::mem::replace(&mut trait_name, input.parse()?));
        }
        let context_ident = if input.peek(Token![for]) {
            let _: Token![for] = input.parse()?;
            Some(input.parse()?)
        } else {
            None
        };
        let _: Token![,] = input.parse()?;
        Ok(ApiArgs {
            dep_name,
            modules,
            trait_name,
            context_ident,
            ext: input.parse()?,
        })
    }
}

impl Parse for ImplExtArgs {
    fn parse(input: ParseStream) -> Result<Self> {
        let ts: TokenStream = input.parse()?;
        let mut rest = TokenStream::new();
        let mut omit = vec![];
        let mut not_observed = vec![];
        let mut sub_levels = vec![];
        let mut chorus = None;
        for arg in split_args(ts) {
            if let Some(s) = parse_sub_levels(&arg)? {
                sub_levels.extend(s);
                continue;
            }
            if let Some(bus) = parse_chorus(&arg)? {
                chorus = Some(bus);
                continue;
            }
            if let Some(names) = parse_not_observed(&arg)? {
                not_observed.extend(names);
                continue;
            }
            match parse_omit(&arg)? {
                Some(o) => omit.extend(o),
                None => {
                    rest.extend(arg);
                    rest.extend(quote::quote! { , });
                }
            }
        }
        let attr_args = NestedMeta::parse_meta_list(rest)?;
        let mut ext_args = ImplExtArgs::from_list(&attr_args)?;
        ext_args.omit = omit;
        ext_args.not_observed = not_observed;
        ext_args.sub_levels = sub_levels;
        ext_args.chorus = chorus;
        Ok(ext_args)
    }
}

/// `sub_levels = [dep::Trait => path::Client, ..]` (CLT-68), `None` for any other argument.
fn parse_sub_levels(arg: &[TokenTree]) -> Result<Option<Vec<SharedSubLevel>>> {
    let value = match arg {
        [TokenTree::Ident(ident), TokenTree::Punct(eq), value @ ..]
            if ident == "sub_levels" && eq.as_char() == '=' =>
        {
            value
        }
        [TokenTree::Ident(ident), ..] if ident == "sub_levels" => {
            return Err(Error::new(
                ident.span(),
                "expected sub_levels = [dep::Trait => path::SharedClient, ..]",
            ));
        }
        _ => return Ok(None),
    };
    let group = match value {
        [TokenTree::Group(g)] if g.delimiter() == Delimiter::Bracket => g,
        _ => {
            return Err(Error::new(
                arg[0].span(),
                "expected sub_levels = [dep::Trait => path::SharedClient, ..]",
            ));
        }
    };
    let entries: Punctuated<SubLevelEntry, Token![,]> =
        Punctuated::parse_terminated.parse2(group.stream())?;
    Ok(Some(
        entries
            .into_iter()
            .map(|e| {
                let mut segments: Vec<String> = e
                    .trait_path
                    .segments
                    .iter()
                    .map(|s| s.ident.to_string())
                    .collect();
                let trait_name = segments.pop().unwrap_or_default();
                let crate_name = segments.remove(0);
                SharedSubLevel {
                    crate_name,
                    modules: segments,
                    trait_name,
                    client: e.client,
                }
            })
            .collect(),
    ))
}

/// `chorus = robot_bus_api::Robot` (CBUS-3), `None` for any other argument.
fn parse_chorus(arg: &[TokenTree]) -> Result<Option<Path>> {
    let [TokenTree::Ident(ident), rest @ ..] = arg else {
        return Ok(None);
    };
    if ident != "chorus" {
        return Ok(None);
    }
    let expected = "expected the bus API with its crate: chorus = robot_bus_api::Robot";
    let path: Path = match rest {
        [TokenTree::Punct(eq), value @ ..] if eq.as_char() == '=' => {
            syn::parse2(value.iter().cloned().collect())
                .map_err(|_| Error::new(ident.span(), expected))?
        }
        _ => return Err(Error::new(ident.span(), expected)),
    };
    if path.segments.len() < 2 {
        return Err(Error::new_spanned(&path, expected));
    }
    Ok(Some(path))
}

/// `dep::Trait => path::SharedClient`
struct SubLevelEntry {
    trait_path: Path,
    client: Path,
}

impl Parse for SubLevelEntry {
    fn parse(input: ParseStream) -> Result<Self> {
        let trait_path: Path = input.parse()?;
        if trait_path.segments.len() < 2 {
            return Err(Error::new_spanned(
                &trait_path,
                "name the trait with its crate: `ww_indication::Indication`",
            ));
        }
        let _: Token![=>] = input.parse()?;
        Ok(SubLevelEntry {
            trait_path,
            client: input.parse()?,
        })
    }
}

/// Splits macro arguments at top-level commas.
fn split_args(ts: TokenStream) -> Vec<Vec<TokenTree>> {
    let mut args = vec![vec![]];
    for tt in ts {
        match &tt {
            TokenTree::Punct(p) if p.as_char() == ',' => args.push(vec![]),
            _ => args.last_mut().unwrap().push(tt),
        }
    }
    args.retain(|arg| !arg.is_empty());
    args
}

/// `omit = ["a.b", ..]` or `omit_if(<cfg>) = [..]`, `None` for any other argument.
fn parse_omit(arg: &[TokenTree]) -> Result<Option<Vec<Omit>>> {
    let (cfg, value) = match arg {
        [TokenTree::Ident(ident), TokenTree::Punct(eq), value @ ..]
            if ident == "omit" && eq.as_char() == '=' =>
        {
            (None, value)
        }
        [
            TokenTree::Ident(ident),
            TokenTree::Group(cfg),
            TokenTree::Punct(eq),
            value @ ..,
        ] if ident == "omit_if"
            && cfg.delimiter() == Delimiter::Parenthesis
            && eq.as_char() == '=' =>
        {
            (Some(cfg.stream().to_string()), value)
        }
        [TokenTree::Ident(ident), ..] if ident == "omit" || ident == "omit_if" => {
            return Err(Error::new(
                ident.span(),
                "expected omit = [\"trait_item.item\", ..] or omit_if(<cfg>) = [..]",
            ));
        }
        _ => return Ok(None),
    };
    let paths = string_array(value, "\"trait_item.item\" or \"trait_item.group\"")?;
    let omit = paths.into_iter().map(|path| Omit {
        path,
        cfg: cfg.clone(),
    });
    Ok(Some(omit.collect()))
}

/// `not_observed = ["trait_item.property", "trait_item", ..]` (SRV-132), `None` for any other argument.
fn parse_not_observed(arg: &[TokenTree]) -> Result<Option<Vec<String>>> {
    match arg {
        [TokenTree::Ident(ident), TokenTree::Punct(eq), value @ ..]
            if ident == "not_observed" && eq.as_char() == '=' =>
        {
            string_array(value, "\"trait_item.property\" or \"trait_item\"").map(Some)
        }
        [TokenTree::Ident(ident), ..] if ident == "not_observed" => Err(Error::new(
            ident.span(),
            "expected not_observed = [\"trait_item.property\", \"trait_item\", ..]",
        )),
        _ => Ok(None),
    }
}

/// The strings of `["a.b", ..]`; `expected` says what they are, for the error.
fn string_array(value: &[TokenTree], expected: &str) -> Result<Vec<String>> {
    let array: ExprArray = syn::parse2(value.iter().cloned().collect())?;
    let mut strings = vec![];
    for elem in array.elems {
        let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(path),
            ..
        }) = elem
        else {
            return Err(Error::new_spanned(
                elem,
                format!("expected a string, {expected}"),
            ));
        };
        strings.push(path.value());
    }
    Ok(strings)
}
