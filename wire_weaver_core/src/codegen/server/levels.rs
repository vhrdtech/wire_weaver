//! The levels of a server that act without their host (SRV-118, API-85): the `Levels` implementation, `PLACES`, and
//! the checks in front of the handlers.
//!
//! A level has a place when it can be held, has steps or has a property with a safe value; `#[lifecycle(none = ..)]`
//! on it takes that away. An array of levels has a place for each of its first `hold_elements` elements; one past them
//! can't be brought to its safe state, so everything the checks cover is refused there. Generated only for an API with
//! such a level: any other server has no code and no data for it.
//!
//! The checks cover every item that changes something at a level with a place, and at the levels under it that
//! declare nothing themselves. They stand in the item's own arm, so single, multi, timed and `&self` requests all
//! pass them; a commit of staged values and a mount slot's requests have their own. A stream passes them where it is
//! opened or resumed, a sideband message unless it only ends or accounts for a session.

use std::collections::BTreeMap;

use crate::codegen::CodegenBundle;
use crate::codegen::api_server::ApiServerCGContext;
use crate::codegen::omit::{Omission, Omissions};
use crate::codegen::server::arming::{self, Armed, Mount};
use crate::codegen::server::start_values::{StartLevel, StartValue, write_start_values};
use crate::codegen::ty_def::TyPos;
use crate::codegen::util::{dotted, maybe_quote};
use convert_case::{Case, Casing};
use proc_macro2::{Ident, Span, TokenStream};
use quote::{format_ident, quote};
use shrink_wrap::UNib32;
use ww_self::{
    ApiItemKindOwned, ApiItemOwned, ApiLevelOwned, Effects, FlowControl, HoldDecl,
    LifecycleDeclOwned, PropertyAccess, SafeDeclOwned, SafeEvent, TypeOwned,
};

/// Elements of an array of levels that can be held or brought to their safe state, unless `hold_elements = K` says
/// otherwise.
pub(crate) const DEFAULT_ELEMENTS: usize = 4;

/// `wire_weaver::lifecycle::PLACES_MAX`; the generated code asserts that they agree.
const PLACES_MAX: usize = 32;

/// `wire_weaver::lifecycle::SAFE_PATH_LEN_MAX`; the generated code asserts that they agree.
const SAFE_PATH_LEN_MAX: usize = 8;

/// The const of a declared safe value, `MOTOR_SAFE_ENABLED_LOST`: `#[ww_trait]` puts it beside the trait, where the
/// expression sees what the API crate imports, and the server reads it from there.
pub fn safe_const_name(trait_name: &str, property: &str, event: SafeEvent) -> String {
    let event = SafeEvent::NAMED
        .iter()
        .find(|(named, _)| *named == event)
        .map(|(_, name)| *name)
        .expect("NAMED lists every event");
    format!("{trait_name}_safe_{property}_{event}").to_case(Case::Constant)
}

/// The levels of an API that have a place, and what guards the items of every level.
pub(crate) struct Lifecycle {
    /// In the order of their places: children before their parent.
    levels: Vec<Level>,
    /// By the names of the trait items on the way. A level without an entry isn't guarded.
    guards: BTreeMap<Vec<String>, Guard>,
    /// Properties a write reaches, those a holder can't send a value for included.
    writable: Vec<Writable>,
    /// Whether the server can have a table of holds, `holds = false` in `ww_codegen!`.
    holds: bool,
}

/// One level with a place, or an array of them.
struct Level {
    /// `motor`, `root` for the root: the accessor is `<name>_lifecycle`.
    name: String,
    /// The names on the way to it joined by `.`, empty for the root.
    names: String,
    /// The item ids on the way to it, `None` where the array's index goes.
    path: Vec<Option<u32>>,
    /// Its place, or that of element 0.
    first: usize,
    elements: usize,
    /// `valid_indices_<chain>_<array>` of the array it is under or is.
    array: Option<Ident>,
    hold: Option<HoldDecl>,
    limit: Option<u32>,
    /// `#[cfg(not(..))]` of the optional items on the way that are left out by a cfg.
    cfg_attrs: TokenStream,
    safe: Vec<Safe>,
    staged: Vec<Staged>,
    sinks: Vec<Sink>,
    /// The `ww_arming::Arming` in it (SRV-122).
    arming: Option<Mount>,
}

/// A property with a safe value.
struct Safe {
    path: Vec<Option<u32>>,
    cfg_attrs: TokenStream,
    /// What `match event` answers, `Some(&CONST)` or `None` for each event.
    arms: TokenStream,
    /// What it is at the start of the device.
    start: Option<StartValue>,
}

/// A credit sink whose session a level's action closes.
struct Sink {
    /// `credit_<name>`
    credit: Ident,
    /// `valid_indices_<chain>_<array>` of every array on the way and of the sink itself, outermost first.
    arrays: Vec<Ident>,
    cfg_attrs: TokenStream,
}

/// A `#[staged]` property a level's action forgets the waiting values of.
struct Staged {
    field: Ident,
    at: Vec<Option<u32>>,
    cfg_attrs: TokenStream,
}

struct Writable {
    /// The device may write it by itself, so a holder can send a value for it.
    by_itself: bool,
    path: Vec<Option<u32>>,
    ty: TypeOwned,
    cfg_attrs: TokenStream,
}

/// What stands in front of the handlers of a level: the place of the nearest declared level.
#[derive(Clone, Copy)]
struct Guard {
    /// Index into the levels as they were entered, then its place once all are numbered.
    level: usize,
    elements: usize,
    in_array: bool,
    required: bool,
}

/// Where the walk is: what a level adds for the levels under it.
#[derive(Clone, Default)]
struct At {
    names: Vec<String>,
    path: Vec<Option<u32>>,
    arrays: Vec<Ident>,
    /// Elements of the innermost array as far as the API says, one label each.
    labels: usize,
    cfg_attrs: TokenStream,
    guard: Option<Guard>,
}

struct Walk<'a> {
    api_bundle: &'a CodegenBundle<'a>,
    omissions: &'a Omissions,
    elements: usize,
    holds: bool,
    /// As entered, parents first; numbered in `order`.
    levels: Vec<Level>,
    order: Vec<usize>,
    guards: BTreeMap<Vec<String>, Guard>,
    writable: Vec<Writable>,
}

impl Lifecycle {
    /// The levels of the API that have a place, or why one of them can't have it.
    pub(crate) fn collect(
        api_bundle: &CodegenBundle,
        omissions: &Omissions,
        elements: Option<usize>,
        holds: bool,
    ) -> Result<Self, String> {
        let elements = elements.unwrap_or(DEFAULT_ELEMENTS).max(1);
        let mut walk = Walk {
            api_bundle,
            omissions,
            elements,
            holds,
            levels: vec![],
            order: vec![],
            guards: BTreeMap::new(),
            writable: vec![],
        };
        let root = &api_bundle.root;
        let decl = root.meta.as_ref().and_then(|m| m.lifecycle.as_ref());
        walk.level(root, decl, At::default())?;
        walk.check_arming()?;
        walk.number()
    }

    /// Whether the server has places and a gate.
    pub(crate) fn is_enabled(&self) -> bool {
        self.holds && !self.levels.is_empty()
    }

    /// Names of the accessors the server struct has to have, with whether each takes an element's index.
    pub(crate) fn accessors(&self) -> impl Iterator<Item = (String, bool)> {
        self.levels
            .iter()
            .filter(|level| level.limit.is_some())
            .map(|level| (accessor(level).to_string(), level.array.is_some()))
    }

    /// What stands in front of the handler of `item` of the level at `names`: statements returning the refusal,
    /// nothing for an item that changes nothing.
    pub(crate) fn gate(&self, names: &[String], item: &ApiItemOwned) -> TokenStream {
        let effects = item.effects();
        if self.levels.is_empty() || effects.is_read() {
            return quote! {};
        }
        // an undeclared effect is the most restrictive case
        let actuates = effects.is_empty() || effects.contains(Effects::ACTUATE);
        if !self.holds {
            // nobody can take the hold the level requires: it stays closed
            let is_closed = actuates && self.guards.get(names).is_some_and(|guard| guard.required);
            return maybe_quote(
                is_closed,
                quote! {
                    if !WW_HOLDS {
                        return ww_client_server::dispatch::write_needs_hold(wr, &d.before);
                    }
                },
            );
        }
        let mut gate = quote! {};
        if effects.contains(Effects::RESET) {
            gate.extend(quote! {
                if self.lifecycle_gate().any_held() {
                    let refusal = ww_client_server::terms::HoldRefusal::InUse { by: "a hold" };
                    return ww_hold_refused(wr, d, WwClosed::Hold(refusal));
                }
            });
        }
        if let Some(guard) = self.guards.get(names) {
            let required = guard.required && actuates;
            let (first, elements) = (guard.level as u8, guard.elements as u8);
            let element = if guard.in_array {
                quote! { index_chain[0].get().0 }
            } else {
                quote! { 0 }
            };
            gate.extend(quote! {
                if let Some(refusal) = ww_closed(self.lifecycle_gate(), #first, #elements, #element, #required) {
                    return ww_hold_refused(wr, d, refusal);
                }
            });
        }
        gate
    }

    /// Whether programs arm its levels through `ww_arming::Arming` (SRV-122).
    pub(crate) fn has_arming(&self) -> bool {
        self.levels.iter().any(|level| level.arming.is_some())
    }

    /// Whether a host can read who armed one of them.
    pub(crate) fn shows_arming(&self) -> bool {
        let mounts = self.levels.iter().filter_map(|level| level.arming.as_ref());
        mounts.into_iter().any(Mount::has_state)
    }

    fn armed(&self) -> Vec<Armed<'_>> {
        let levels = self.levels.iter();
        levels
            .map(|level| Armed {
                mount: level.arming.as_ref(),
                first: level.first,
                elements: level.elements,
                in_array: level.array.is_some(),
                cfg_attrs: &level.cfg_attrs,
            })
            .collect()
    }

    fn places(&self) -> usize {
        self.levels.iter().map(|level| level.elements).sum()
    }

    /// `PLACES`, the table of the levels, `Levels` for `server` and what the checks call.
    pub(crate) fn items(
        &self,
        api_bundle: &CodegenBundle,
        cx: &ApiServerCGContext<'_>,
        server: &syn::Path,
    ) -> TokenStream {
        if !self.holds && !self.levels.is_empty() {
            let start_values = self.start_values(api_bundle, cx, server);
            let nth_index = nth_index_fn();
            return quote! {
                /// `holds = false`: no level of this server can be held (SRV-118).
                #[allow(dead_code)]
                const WW_HOLDS: bool = false;

                #nth_index

                #start_values
            };
        }
        if !self.is_enabled() {
            return quote! {};
        }
        let places = self.places();
        let table = self.levels.iter().map(level_tokens);
        let steps = self
            .levels
            .iter()
            .map(|level| step_arm(level, cx.async_valid_indices));
        let forget = self
            .levels
            .iter()
            .map(|level| forget_arm(level, cx.async_valid_indices));
        let safe = self
            .levels
            .iter()
            .map(|level| safe_arm(level, cx.async_valid_indices));
        let checks = self.check_arms(api_bundle, cx);
        let nth_index = nth_index_fn();
        let arming = arming::items(api_bundle, cx, server, &self.armed());
        quote! {
            ww_client_server::__ww_require_lifecycle!();

            /// Places of this server that can be held or have safe values (SRV-118), for the firmware's one
            /// `static HOLDS: ww_device::lifecycle::Holds<{ PLACES }>`. The server struct hands out its gate with
            /// `fn lifecycle_gate(&self) -> &wire_weaver::lifecycle::Gate`.
            pub const PLACES: usize = #places;

            const _: () = assert!(
                wire_weaver::lifecycle::PLACES_MAX == #PLACES_MAX
                    && wire_weaver::lifecycle::SAFE_PATH_LEN_MAX == #SAFE_PATH_LEN_MAX,
                "wire_weaver and wire_weaver_core are of different versions"
            );

            static WW_LEVELS: &[wire_weaver::lifecycle::Level] = &[#(#table),*];

            #arming

            const fn ww_place(number: u8) -> wire_weaver::lifecycle::Place {
                match wire_weaver::lifecycle::Place::new(number) {
                    Some(place) => place,
                    None => panic!("more places than a gate has bits"),
                }
            }

            /// Why a request that changes something may not run.
            #[allow(dead_code)]
            enum WwClosed {
                Hold(ww_client_server::terms::HoldRefusal<'static>),
                /// The element is past the places: nothing would bring it to its safe state.
                NoPlace(u32),
            }

            /// Why a request that changes something may not run now, if so.
            #[allow(dead_code)]
            #[inline(never)]
            fn ww_closed(
                gate: &wire_weaver::lifecycle::Gate,
                first: u8,
                elements: u8,
                element: u32,
                required: bool,
            ) -> Option<WwClosed> {
                use ww_client_server::terms::HoldRefusal;
                if element >= u32::from(elements) {
                    return Some(WwClosed::NoPlace(element));
                }
                let place = wire_weaver::lifecycle::Place::new(first + element as u8)?;
                Some(WwClosed::Hold(match gate.check(place, required).err()? {
                    wire_weaver::lifecycle::Closed::NeedsHold => HoldRefusal::Required,
                    wire_weaver::lifecycle::Closed::Acting => {
                        HoldRefusal::InUse { by: "the way to its safe state" }
                    }
                }))
            }

            #[allow(dead_code)]
            #[cold]
            #[inline(never)]
            fn ww_hold_refused<const MULTI: bool>(
                wr: &mut BufWriter<'_>,
                d: &ww_client_server::dispatch::Dispatch<'_, MULTI>,
                closed: WwClosed,
            ) -> WrAction {
                use wire_weaver::ww_api::ww_error::{CommonError, Detail};
                use ww_client_server::{Error, ErrorKind};
                let element = match closed {
                    WwClosed::Hold(refusal) => {
                        return ww_client_server::dispatch::write_error_at(wr, &d.before, &refusal.error());
                    }
                    WwClosed::NoPlace(element) => element,
                };
                // by hand: a firmware without `core::fmt` stays without it
                const BEFORE: &[u8] = b"element ";
                const AFTER: &[u8] = b" has no place, raise `hold_elements`";
                const DIGITS_MAX: usize = 10;
                let mut text = [0u8; BEFORE.len() + DIGITS_MAX + AFTER.len()];
                let digits = element.checked_ilog10().map_or(1, |log| log as usize + 1);
                let end = BEFORE.len() + digits;
                text[..BEFORE.len()].copy_from_slice(BEFORE);
                let mut rest = element;
                for digit in text[BEFORE.len()..end].iter_mut().rev() {
                    *digit = b'0' + (rest % 10) as u8;
                    rest /= 10;
                }
                text[end..end + AFTER.len()].copy_from_slice(AFTER);
                let reason = match core::str::from_utf8(&text[..end + AFTER.len()]) {
                    Ok(text) => Detail::text(text),
                    Err(_) => Detail::text("no place, raise `hold_elements`"),
                };
                let kind = ErrorKind::Common(CommonError::Refused { reason });
                let error = Error::new(ww_client_server::err_seq::HOLD_LEVEL, kind);
                ww_client_server::dispatch::write_error_at(wr, &d.before, &error)
            }

            /// One step of a driver.
            #[allow(dead_code)]
            fn ww_lifecycle_step(
                driver: &mut impl wire_weaver::lifecycle::Lifecycle,
                event: wire_weaver::lifecycle::Event,
                now: wire_weaver::lifecycle::Instant,
            ) -> wire_weaver::lifecycle::Step {
                use wire_weaver::lifecycle::Event;
                match event {
                    Event::Closed => driver.on_host_closed(now),
                    Event::Lost => driver.on_host_lost(now),
                    Event::GoingDown(why) => driver.on_going_down(why, now),
                    Event::Start(start) => {
                        driver.on_start(&start);
                        wire_weaver::lifecycle::Step::Done
                    }
                }
            }

            #nth_index

            /// Puts the path `at` and the bytes of `safe` into the caller's buffers.
            #[allow(dead_code)]
            fn ww_safe_value<'b>(
                at: &[UNib32],
                safe: &impl SerializeShrinkWrap,
                path: &'b mut [UNib32],
                value: &'b mut [u8],
            ) -> Result<Option<wire_weaver::lifecycle::SafeValue<'b>>, ShrinkWrapError> {
                let Some(path) = path.get_mut(..at.len()) else {
                    return Err(ShrinkWrapError::OutOfBoundsWriteRawSlice);
                };
                path.copy_from_slice(at);
                let value = safe.to_ww_bytes(value)?;
                Ok(Some(wire_weaver::lifecycle::SafeValue { path, value }))
            }

            impl wire_weaver::lifecycle::Levels for #server {
                fn levels(&self) -> &'static [wire_weaver::lifecycle::Level] {
                    WW_LEVELS
                }

                #[allow(unused_variables)]
                fn step(
                    &mut self,
                    place: wire_weaver::lifecycle::Place,
                    event: wire_weaver::lifecycle::Event,
                    now: wire_weaver::lifecycle::Instant,
                ) -> wire_weaver::lifecycle::Step {
                    match place.number() {
                        #(#steps)*
                        _ => wire_weaver::lifecycle::Step::Done,
                    }
                }

                #[allow(unused_variables)]
                fn forget(&mut self, place: wire_weaver::lifecycle::Place) {
                    match place.number() {
                        #(#forget)*
                        _ => {}
                    }
                }

                #[allow(unused_imports, unused_variables, unused_mut, unused_assignments)]
                fn safe_value<'b>(
                    &mut self,
                    place: wire_weaver::lifecycle::Place,
                    event: wire_weaver::lifecycle::Event,
                    index: usize,
                    path: &'b mut [UNib32],
                    value: &'b mut [u8],
                ) -> Result<Option<wire_weaver::lifecycle::SafeValue<'b>>, ShrinkWrapError> {
                    use wire_weaver::lifecycle::Event;
                    // values of this event still to pass over
                    let mut left = index;
                    match place.number() {
                        #(#safe)*
                        _ => {}
                    }
                    Ok(None)
                }

                // without a property to decode every arm returns
                #[allow(unused_variables, unreachable_code)]
                fn check(
                    &self,
                    path: &[UNib32],
                    value: &[u8],
                ) -> Result<(), wire_weaver::lifecycle::CheckError> {
                    let decoded: Result<(), ShrinkWrapError> = match path {
                        #(#checks)*
                        _ => return Err(wire_weaver::lifecycle::CheckError::NotWritable),
                    };
                    decoded.map_err(wire_weaver::lifecycle::CheckError::Malformed)
                }
            }
        }
    }

    /// Whether a property has a value for the start of the device.
    pub(crate) fn has_start_values(&self) -> bool {
        let mut safe = self.levels.iter().flat_map(|level| &level.safe);
        safe.any(|safe| safe.start.is_some())
    }

    /// What writes the values of the start, for a server without holds.
    fn start_values(
        &self,
        api_bundle: &CodegenBundle,
        cx: &ApiServerCGContext<'_>,
        server: &syn::Path,
    ) -> TokenStream {
        // a parent's before its children's, as a table of holds does at the start
        let levels: Vec<_> = self
            .levels
            .iter()
            .rev()
            .map(|level| StartLevel {
                names: level
                    .names
                    .split('.')
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect(),
                array: level.array.as_ref(),
                cfg_attrs: &level.cfg_attrs,
                values: level.safe.iter().filter_map(|s| s.start.as_ref()).collect(),
            })
            .filter(|level| !level.values.is_empty())
            .collect();
        write_start_values(api_bundle, cx, server, &levels)
    }

    /// One arm for each type of the writable properties, so that a firmware decodes each type in one place.
    fn check_arms(
        &self,
        api_bundle: &CodegenBundle,
        cx: &ApiServerCGContext<'_>,
    ) -> Vec<TokenStream> {
        type Arm<'a> = (
            String,
            &'a TokenStream,
            Option<TokenStream>,
            Vec<TokenStream>,
        );
        let mut by_type: Vec<Arm<'_>> = vec![];
        for property in &self.writable {
            // the type of a value that is refused unread doesn't matter
            let ty = property
                .by_itself
                .then(|| cx.value_ty(api_bundle, &property.ty, TyPos::Expr));
            let ids = property.path.iter().map(|id| match id {
                Some(id) => quote! { UNib32(#id) },
                None => quote! { _ },
            });
            let pattern = quote! { [#(#ids),*] };
            let of = ty.as_ref().map(TokenStream::to_string);
            let key = format!("{} {}", property.cfg_attrs, of.unwrap_or_default());
            match by_type.iter_mut().find(|(other, ..)| *other == key) {
                Some((.., patterns)) => patterns.push(pattern),
                None => by_type.push((key, &property.cfg_attrs, ty, vec![pattern])),
            }
        }
        by_type
            .iter()
            .map(|(_, cfg_attrs, ty, patterns)| {
                let Some(ty) = ty else {
                    return quote! {
                        #cfg_attrs
                        #(#patterns)|* => return Err(wire_weaver::lifecycle::CheckError::NotByItself),
                    };
                };
                let des_value = cx.des_value(ty);
                quote! {
                    #cfg_attrs
                    #(#patterns)|* => {
                        let mut rd = BufReader::new(value);
                        #des_value(&mut rd).map(|_| ())
                    }
                }
            })
            .collect()
    }
}

impl Walk<'_> {
    fn level(
        &mut self,
        level: &ApiLevelOwned,
        decl: Option<&LifecycleDeclOwned>,
        mut at: At,
    ) -> Result<(), String> {
        let api_bundle = self.api_bundle;
        let slot = self.declare(level, decl, &mut at)?;
        if let Some(guard) = at.guard {
            self.guards.insert(at.names.clone(), guard);
        }
        let omitted = self.omissions.level(&at.names);
        for item in &level.items {
            let mut under = at.clone();
            match omitted.get(&item.id.0) {
                Some(Omission::Always) => continue,
                Some(Omission::When(cfg)) => under.cfg_attrs.extend(quote! { #[cfg(not(#cfg))] }),
                None => {}
            }
            under.path.push(Some(item.id.0));
            if item.is_array() {
                under.path.push(None);
                let chain: String = at.names.iter().map(|name| format!("_{name}")).collect();
                let array = item.ident.to_case(Case::Snake);
                under
                    .arrays
                    .push(format_ident!("valid_indices_root{chain}_{array}"));
                under.labels = item.meta.as_ref().map_or(0, |meta| meta.labels.len());
            }
            if let ApiItemKindOwned::Trait { .. } = item.kind {
                let child = item
                    .get_as_level(api_bundle)
                    .map_err(|e| format!("`{}`: {e}", item.ident))?;
                if arming::is_arming(api_bundle, child) {
                    self.armed(item, child, slot, &at)?;
                    continue;
                }
                under.names.push(item.ident.clone());
                self.level(child, item.lifecycle(api_bundle), under)?;
            } else {
                self.item(item, &under);
            }
        }
        // children first: their actions run before their parent's
        self.order.extend(slot);
        Ok(())
    }

    /// Notes that the level `slot` at `at` has the trait `Arming` as its `item`.
    fn armed(
        &mut self,
        item: &ApiItemOwned,
        child: &ApiLevelOwned,
        slot: Option<usize>,
        at: &At,
    ) -> Result<(), String> {
        let path = dotted(&at.names, &item.ident);
        if item.is_array() {
            return Err(format!(
                "`{path}` is an array of ww_arming::Arming: a level has one program, so mount it once in the level \
                 it arms"
            ));
        }
        let mount = Mount::new(item, child, &at.names, self.omissions);
        let level = slot
            .map(|slot| &mut self.levels[slot])
            .filter(|level| level.hold.is_some());
        let Some(level) = level else {
            return Err(format!(
                "`{path}` is ww_arming::Arming in a level that doesn't say for how long a program has it: add \
                 #[lifecycle(hold = required, time = \"..\")] to the level"
            ));
        };
        if level.arming.is_some() {
            return Err(format!(
                "`{path}` is a second ww_arming::Arming of its level: a level has one program, so mount it once"
            ));
        }
        level.arming = Some(mount);
        Ok(())
    }

    /// Of an API with the trait `Arming`: every level that can be held has it, and none of the levels with places is
    /// inside another one, for one deadline has to say when an output goes safe.
    fn check_arming(&self) -> Result<(), String> {
        if self.levels.iter().all(|level| level.arming.is_none()) {
            return Ok(());
        }
        let name = |level: &Level| match level.names.as_str() {
            "" => "the root".to_string(),
            names => format!("`{names}`"),
        };
        for level in &self.levels {
            if level.hold.is_some() && level.arming.is_none() {
                return Err(format!(
                    "{} says for how long a program has it, and has no way to arm it, unlike other levels of the API: \
                     add ww_impl!(arming: ww_arming::Arming) to it",
                    name(level)
                ));
            }
            let inside = self.levels.iter().find(|inside| {
                inside.path.len() > level.path.len() && inside.path.starts_with(&level.path)
            });
            if let Some(inside) = inside {
                return Err(format!(
                    "{} declares what it does without its program, and is inside {}, which does too: with \
                     ww_arming::Arming a level has one deadline, so declare all of it on one of them",
                    name(inside),
                    name(level)
                ));
            }
        }
        Ok(())
    }

    /// Gives `level` a place when it declares something, and `at` its guard. Answers where it is in `levels`.
    fn declare(
        &mut self,
        level: &ApiLevelOwned,
        decl: Option<&LifecycleDeclOwned>,
        at: &mut At,
    ) -> Result<Option<usize>, String> {
        if decl.is_some_and(|decl| decl.none.is_some()) {
            at.guard = None;
            return Ok(None);
        }
        let hold = decl.and_then(|decl| decl.hold);
        let limit = decl.and_then(|decl| decl.steps.as_ref().map(|steps| steps.limit.get().0));
        let safe = self.safe_values(level, at)?;
        if hold.is_none() && limit.is_none() && safe.is_empty() {
            return Ok(None);
        }
        let name = if at.names.is_empty() {
            "root".into()
        } else {
            at.names.join("_")
        };
        if at.arrays.len() > 1 {
            return Err(format!(
                "the level `{}` declares what it does without its host, and is under two arrays: a place has one \
                 index at most; declare it on the inner array's parent, or say #[lifecycle(none = \"..\")] here",
                at.names.join(".")
            ));
        }
        let elements = if at.arrays.is_empty() {
            1
        } else {
            self.elements
        };
        if self.holds && at.labels > elements {
            return Err(format!(
                "the level `{}` is an array of {} elements by its labels, and has {elements} places: the elements past \
                 them could not be held and would refuse everything that changes something; set `hold_elements = {}` \
                 in ww_codegen!",
                at.names.join("."),
                at.labels,
                at.labels
            ));
        }
        let slot = self.levels.len();
        // steps, a limit and safe values say nothing of a hold: the parent's terms go on
        let required = match &hold {
            Some(hold) => hold.required,
            None => at.guard.is_some_and(|parent| parent.required),
        };
        at.guard = Some(Guard {
            level: slot,
            elements,
            in_array: !at.arrays.is_empty(),
            required,
        });
        self.levels.push(Level {
            name,
            names: at.names.join("."),
            path: at.path.clone(),
            first: 0,
            elements,
            array: at.arrays.first().cloned(),
            hold,
            limit,
            cfg_attrs: at.cfg_attrs.clone(),
            safe,
            staged: vec![],
            sinks: vec![],
            arming: None,
        });
        Ok(Some(slot))
    }

    /// The safe values of the properties of `level`, in API order.
    fn safe_values(&self, level: &ApiLevelOwned, at: &At) -> Result<Vec<Safe>, String> {
        let omitted = self.omissions.level(&at.names);
        let module = self.api_bundle.trait_module_path(level);
        let mut values = vec![];
        for item in &level.items {
            let Some(safe) = item.safe() else { continue };
            let cfg_attrs = match omitted.get(&item.id.0) {
                Some(Omission::Always) => continue,
                Some(Omission::When(cfg)) => quote! { #[cfg(not(#cfg))] },
                None => quote! {},
            };
            let name = dotted(&at.names, &item.ident);
            if item.is_array() {
                return Err(format!(
                    "#[safe] on `{name}`: a property that is an array has no safe value, the device can't know its \
                     indices; put it into a trait of its own and make that the array, or switch it off in `steps`"
                ));
            }
            if item.effects().contains(Effects::RESET) {
                return Err(format!(
                    "#[safe] on `{name}`: its write has the effect `reset`, which is refused while a level is held; \
                     a safe value must not restart the device"
                ));
            }
            let mut path = at.path.clone();
            path.push(Some(item.id.0));
            if path.len() > SAFE_PATH_LEN_MAX {
                return Err(format!(
                    "#[safe] on `{name}`: its path has {} parts, {SAFE_PATH_LEN_MAX} at most",
                    path.len()
                ));
            }
            let value = |event| {
                let name = safe_const_name(&level.trait_name, &item.ident, event);
                let name = Ident::new(&name, Span::call_site());
                quote! { #module::#name }
            };
            let start = match &item.kind {
                ApiItemKindOwned::Property {
                    ty, write_err_ty, ..
                } if safe.at(SafeEvent::Start).is_some() => Some(StartValue {
                    ident: item.ident.clone(),
                    ty: ty.clone(),
                    write_err_ty: write_err_ty.clone(),
                    value: value(const_event(safe, SafeEvent::Start)),
                    cfg_attrs: cfg_attrs.clone(),
                }),
                _ => None,
            };
            values.push(Safe {
                path,
                cfg_attrs,
                arms: safe_event_arms(safe, value),
                start,
            });
        }
        Ok(values)
    }

    /// Notes what a guarded item adds: a holder's own value for a property, what the level's action forgets.
    fn item(&mut self, item: &ApiItemOwned, at: &At) {
        let Some(guard) = at.guard else { return };
        let prefix: String = at.names.iter().map(|name| format!("{name}_")).collect();
        let prefixed = format!("{prefix}{}", item.ident);
        let cfg_attrs = at.cfg_attrs.clone();
        match &item.kind {
            ApiItemKindOwned::Property {
                ty,
                access: PropertyAccess::ReadWrite { .. } | PropertyAccess::WriteOnly,
                ..
            } => {
                if item.is_staged() {
                    self.levels[guard.level].staged.push(Staged {
                        field: format_ident!("{prefixed}"),
                        at: at.path.clone(),
                        cfg_attrs: cfg_attrs.clone(),
                    });
                }
                // the device writes a holder's value by itself, past the person a tool would ask
                let not_by_itself = [Effects::RESET, Effects::UNPROTECT, Effects::PERMANENT];
                let effects = item.effects();
                self.writable.push(Writable {
                    by_itself: !not_by_itself.iter().any(|effect| effects.contains(*effect)),
                    path: at.path.clone(),
                    ty: ty.clone(),
                    cfg_attrs,
                });
            }
            ApiItemKindOwned::FlowSink {
                flow: FlowControl::Credit,
                ..
            } => self.levels[guard.level].sinks.push(Sink {
                credit: format_ident!("credit_{prefixed}"),
                arrays: at.arrays.clone(),
                cfg_attrs,
            }),
            _ => {}
        }
    }

    /// Numbers the places and turns the guards' levels into them.
    fn number(self) -> Result<Lifecycle, String> {
        let Walk {
            levels,
            order,
            mut guards,
            writable,
            elements,
            holds,
            ..
        } = self;
        let mut first = vec![0; levels.len()];
        let mut places = 0;
        for slot in &order {
            first[*slot] = places;
            places += levels[*slot].elements;
        }
        if holds && places > PLACES_MAX {
            return Err(format!(
                "the levels that can be held or have safe values take {places} places, {PLACES_MAX} at most: lower \
                 `hold_elements` in ww_codegen!, now {elements}, the places of each level under an array, or say \
                 #[lifecycle(none = \"..\")] on levels that drive nothing"
            ));
        }
        check_keys(levels.iter().map(|level| level.names.as_str()))?;
        for guard in guards.values_mut() {
            guard.level = first[guard.level];
        }
        let mut levels: Vec<Level> = levels
            .into_iter()
            .zip(first)
            .map(|(level, first)| Level { first, ..level })
            .collect();
        levels.sort_by_key(|level| level.first);
        Ok(Lifecycle {
            levels,
            guards,
            writable,
            holds,
        })
    }
}

/// What finds the elements of an array of levels.
fn nth_index_fn() -> TokenStream {
    quote! {
        /// The `n`th index of an array.
        #[allow(dead_code)]
        fn ww_nth_index(indices: &wire_weaver::ValidIndices<'_>, n: usize) -> Option<u32> {
            match indices {
                wire_weaver::ValidIndices::Range(range) => {
                    let index = range.start.0.checked_add(u32::try_from(n).ok()?)?;
                    (index < range.end.0).then_some(index)
                }
                wire_weaver::ValidIndices::List(list) => {
                    list.iter().nth(n)?.ok().map(|index| index.0)
                }
                wire_weaver::ValidIndices::Unknown(_) => None,
            }
        }
    }
}

/// `wire_weaver::lifecycle::LevelKey` of the level with these names. Devices store it: never change it.
fn level_key(names: &str) -> u32 {
    ww_crc::CRC32C.checksum(names.as_bytes())
}

/// Refuses two levels with one key: what a device stored for one would count for the other.
fn check_keys<'a>(levels: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut seen = BTreeMap::new();
    for names in levels {
        if let Some(other) = seen.insert(level_key(names), names) {
            return Err(format!(
                "the levels `{other}` and `{names}` have the same key, which a device stores the choices of a person \
                 by: rename one of them"
            ));
        }
    }
    Ok(())
}

/// The event whose const has the value of `event`: `#[safe(value)]` has one for all of them.
fn const_event(safe: &SafeDeclOwned, event: SafeEvent) -> SafeEvent {
    let own = match event {
        SafeEvent::Lost => true,
        SafeEvent::Closed => safe.closed.is_some(),
        SafeEvent::GoingDown => safe.going_down.is_some(),
        SafeEvent::Start => safe.start != safe.lost,
    };
    if own { event } else { SafeEvent::Lost }
}

/// `match event` arms answering the const of each event, whose path `value` gives.
fn safe_event_arms(safe: &SafeDeclOwned, value: impl Fn(SafeEvent) -> TokenStream) -> TokenStream {
    let arms = SafeEvent::NAMED.map(|(event, _)| {
        let pattern = match event {
            SafeEvent::Lost => quote! { Event::Lost },
            SafeEvent::Closed => quote! { Event::Closed },
            SafeEvent::GoingDown => quote! { Event::GoingDown(_) },
            SafeEvent::Start => quote! { Event::Start(_) },
        };
        match safe.at(event) {
            Some(_) => {
                let value = value(const_event(safe, event));
                quote! { #pattern => Some(&#value), }
            }
            None => quote! { #pattern => None, },
        }
    });
    arms.into_iter().collect()
}

/// `<level>_lifecycle`, what the server struct hands a level's driver out with.
fn accessor(level: &Level) -> Ident {
    format_ident!("{}_lifecycle", level.name)
}

fn at_tokens(at: &[Option<u32>]) -> TokenStream {
    let ids = at.iter().map(|id| match id {
        Some(id) => quote! { Some(#id) },
        None => quote! { None },
    });
    quote! { &[#(#ids),*] }
}

/// `first..=last` of a level's places, and `element` from the place.
fn places_pattern(level: &Level) -> (TokenStream, TokenStream) {
    let (first, last) = (level.first, level.first + level.elements - 1);
    if level.array.is_none() {
        return (quote! { #first }, quote! {});
    }
    (
        quote! { #first..=#last },
        quote! { let element = (place.number() - #first) as u32; },
    )
}

/// The level's entry in the table.
fn level_tokens(level: &Level) -> TokenStream {
    let cfg_attrs = &level.cfg_attrs;
    let path = at_tokens(&level.path);
    let key = level_key(&level.names);
    let (first, elements) = (level.first as u8, level.elements as u8);
    let millis = |time: u32| quote! { ww_client_server::ww_si::Millis::new(#time) };
    let hold = match &level.hold {
        Some(hold) => {
            let ms = |time: exact_units::Millis<UNib32>| millis(time.get().0);
            let (required, keep_going) = (hold.required, hold.keep_going);
            let (time, time_max) = (ms(hold.time), ms(hold.longest()));
            quote! {
                Some(wire_weaver::lifecycle::HoldRule {
                    required: #required,
                    keep_going: #keep_going,
                    time: #time,
                    time_max: #time_max,
                })
            }
        }
        None => quote! { None },
    };
    let limit = match level.limit {
        Some(limit) => {
            let limit = millis(limit);
            quote! { Some(#limit) }
        }
        None => quote! { None },
    };
    quote! {
        #cfg_attrs
        wire_weaver::lifecycle::Level {
            key: wire_weaver::lifecycle::LevelKey::new(#key),
            path: #path,
            first: ww_place(#first),
            elements: ww_client_server::ww_si::Fixed::new(#elements),
            hold: #hold,
            limit: #limit,
        }
    }
}

/// Returns `done` from the arm of a level under an array when the device has fewer elements than places. A server
/// forwarding to the local traits can't be asked here: its valid indices are async.
fn absent_element(level: &Level, async_valid_indices: bool, done: &TokenStream) -> TokenStream {
    match &level.array {
        Some(valid) if !async_valid_indices => quote! {
            if !self.#valid().contains(element) {
                return #done;
            }
        },
        _ => quote! {},
    }
}

/// The level's arm in `step`: one step of its driver.
fn step_arm(level: &Level, async_valid_indices: bool) -> TokenStream {
    if level.limit.is_none() {
        return quote! {};
    }
    let cfg_attrs = &level.cfg_attrs;
    let (places, element) = places_pattern(level);
    let accessor = accessor(level);
    let done = quote! { wire_weaver::lifecycle::Step::Done };
    let absent = absent_element(level, async_valid_indices, &done);
    let index_chain = level
        .array
        .as_ref()
        .map(|_| quote! { ww_client_server::resource_path([element]) });
    quote! {
        #cfg_attrs
        #places => {
            #element
            #absent
            ww_lifecycle_step(self.#accessor(#index_chain), event, now)
        }
    }
}

/// The level's arm in `forget`: drops the values that wait for a commit there and closes its credit sinks, those of
/// the levels under it that declare nothing included.
fn forget_arm(level: &Level, async_valid_indices: bool) -> TokenStream {
    // the elements of a server forwarding to the local traits aren't known here
    let sinks: Vec<_> = level
        .sinks
        .iter()
        .filter(|sink| sink.arrays.is_empty() || !async_valid_indices)
        .map(|sink| close_sink(sink, usize::from(level.array.is_some())))
        .collect();
    if level.staged.is_empty() && sinks.is_empty() {
        return quote! {};
    }
    let cfg_attrs = &level.cfg_attrs;
    let (places, element) = places_pattern(level);
    let path = level.path.iter().map(|id| match id {
        Some(id) => quote! { #id },
        None => quote! { element },
    });
    let path = quote! { [#(#path),*] };
    let staged = level.staged.iter().map(|staged| {
        let Staged {
            field,
            at,
            cfg_attrs,
        } = staged;
        let at = at_tokens(at);
        quote! {
            #cfg_attrs
            {
                let path = ww_client_server::resource_path(#path);
                while self.staged_state().#field.take(&path, #at).is_some() {}
            }
        }
    });
    let absent = if sinks.is_empty() {
        quote! {}
    } else {
        absent_element(level, async_valid_indices, &quote! {})
    };
    quote! {
        #cfg_attrs
        #places => {
            #element
            #(#staged)*
            #absent
            #(#sinks)*
        }
    }
}

/// Closes the session of `sink`, for every index of the arrays the place doesn't name: the first `known` of them are
/// the place's own `element`.
fn close_sink(sink: &Sink, known: usize) -> TokenStream {
    let Sink {
        credit,
        arrays,
        cfg_attrs,
    } = sink;
    let index = |i: usize| {
        if i < known {
            format_ident!("element")
        } else {
            format_ident!("index_{i}")
        }
    };
    let chain = |len: usize| {
        let indices = (0..len).map(index);
        (len != 0).then(|| quote! { ww_client_server::resource_path([#(#indices),*]) })
    };
    let all = chain(arrays.len());
    let close = quote! { self.#credit(#all).close(); };
    let close = (known..arrays.len()).rev().fold(close, |inner, i| {
        let (valid, outer, index) = (&arrays[i], chain(i), index(i));
        quote! {
            for n in 0usize.. {
                let Some(#index) = ww_nth_index(&self.#valid(#outer), n) else {
                    break;
                };
                #inner
            }
        }
    });
    quote! {
        #cfg_attrs
        { #close }
    }
}

/// The level's arm in `safe_value`: its values in API order, those without one for the event passed over.
fn safe_arm(level: &Level, async_valid_indices: bool) -> TokenStream {
    if level.safe.is_empty() {
        return quote! {};
    }
    let cfg_attrs = &level.cfg_attrs;
    let (places, element) = places_pattern(level);
    let absent = absent_element(level, async_valid_indices, &quote! { Ok(None) });
    let values = level.safe.iter().map(|safe| {
        let Safe {
            path,
            cfg_attrs,
            arms,
            start: _,
        } = safe;
        let ids = path.iter().map(|id| match id {
            Some(id) => quote! { UNib32(#id) },
            None => quote! { UNib32(element) },
        });
        quote! {
            #cfg_attrs
            {
                let safe = match event { #arms };
                if let Some(safe) = safe {
                    if left == 0 {
                        return ww_safe_value(&[#(#ids),*], safe, path, value);
                    }
                    left -= 1;
                }
            }
        }
    });
    quote! {
        #cfg_attrs
        #places => {
            #element
            #absent
            #(#values)*
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen::api_server::tests::{server_code_of, server_code_with};
    use crate::transform::api::tests::{load_src, load_src_with};

    /// The server of a root with `root` in it, beside a trait `Motor` with `motor`.
    fn code(name: &str, root: &str, motor: &str, hold_elements: Option<usize>) -> String {
        let src = format!(
            "#[ww_api_root] #[effect(edit)] pub trait Api {{ {root} }}\n\
             #[ww_trait] #[effect(actuate)] pub trait Motor {{ {motor} }}\n\
             #[ww_trait] #[effect(actuate)] pub trait Rack {{ ww_impl!(motor[]: Motor); }}"
        );
        server_code_of(&load_src(name, &src).unwrap(), hold_elements)
    }

    /// Two names with one CRC-32C.
    const COLLIDING: (&str, &str) = ("m_jofsdkozio", "m_yipaolackd");

    const HELD: &str = "#[lifecycle(hold = required, time = \"1 s\")]";

    /// The server is refused, and the message has each of `says`.
    #[track_caller]
    fn refused(code: &str, says: &[&str]) {
        assert!(code.starts_with("compile_error !"), "{code}");
        for part in says {
            assert!(code.contains(part), "{part}: {code}");
        }
    }

    /// `holds = false`: an API whose holds are optional costs nothing, a level that requires one stays closed.
    #[test]
    fn a_server_without_holds_has_no_checks() {
        let motor = "#[safe(false)] property!(rw on: bool);";
        let code = |name: &str, terms: &str, holds| {
            let src = format!(
                "#[ww_api_root] #[effect(edit)] pub trait Api {{ {terms} ww_impl!(motor[]: Motor); }}\n\
                 #[ww_trait] #[effect(actuate)] pub trait Motor {{ {motor} }}"
            );
            server_code_with(&load_src(name, &src).unwrap(), None, holds)
        };
        let optional = "#[lifecycle(hold = optional, time = \"1 s\")]";
        let without = code("no_holds_optional", optional, false);
        for absent in ["PLACES", "lifecycle", "ww_closed", "needs_hold"] {
            assert!(!without.contains(absent), "{absent}");
        }
        let required = code("no_holds_required", HELD, false);
        assert!(required.contains("write_needs_hold"));
        for absent in [
            "PLACES",
            "lifecycle_gate",
            "ww_closed",
            "__ww_require_lifecycle",
        ] {
            assert!(!required.contains(absent), "{absent}");
        }
        assert!(code("holds_optional", optional, true).contains("ww_closed"));
    }

    /// Without holds a level that requires one refuses exactly what needs it with them: calls, streams, sinks and
    /// writes that actuate, in every arm.
    #[test]
    fn without_holds_the_same_items_need_one() {
        let crate_path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/lifecycle_api");
        for (root, at_least) in [("Machine", 8), ("Bench", 1), ("Rack", 2)] {
            let bundle = crate::load(&crate_path, Some(root.into()), false).unwrap();
            let with = server_code_with(&bundle, None, true);
            let needed = with
                .split("ww_closed (self")
                .skip(1)
                .filter(|call| {
                    let end = call.find("{ return").expect("the refusal");
                    call[..end].trim_end().ends_with("true)")
                })
                .count();
            let without = server_code_with(&bundle, None, false);
            assert_eq!(without.matches("write_needs_hold (wr").count(), needed);
            assert!(needed >= at_least, "{root}: {needed}");
        }
    }

    #[test]
    fn no_declaration_generates_nothing() {
        let crate_path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/flash_budget_api");
        for root in [
            "Floor", "BaseOnly", "Staged8", "Streams8", "Arrayed", "Keyed",
        ] {
            let bundle = crate::load(&crate_path, Some(root.into()), false).unwrap();
            let code = server_code_of(&bundle, None);
            assert!(!code.starts_with("compile_error"), "{root}: {code}");
            for part in [
                "wire_weaver :: lifecycle",
                "__ww_require_lifecycle",
                "lifecycle_gate",
                "PLACES",
                "ww_closed",
                "ww_hold_refused",
            ] {
                assert!(!code.contains(part), "{root}: {part}");
            }
            assert_eq!(code, server_code_of(&bundle, Some(9)), "{root}");
        }
    }

    #[test]
    fn too_many_places_are_refused() {
        let root = format!("{HELD} ww_impl!(motor[]: Motor); {HELD} ww_impl!(fan: Motor);");
        let run = "fn run();";
        let code = code("places", &root, run, Some(32));
        refused(&code, &["33 places, 32 at most", "hold_elements", "now 32"]);
        let code = self::code("places_fit", &root, run, Some(31));
        assert!(
            code.contains("pub const PLACES : usize = 32usize"),
            "{code}"
        );
        // 4 without the argument
        let code = self::code("places_default", &root, run, None);
        assert!(code.contains("pub const PLACES : usize = 5usize"), "{code}");
    }

    #[test]
    fn more_labelled_elements_than_places_are_refused() {
        let root = "#[label(\"A\", \"B\", \"C\")] ww_impl!(motor[]: Motor);";
        let safe = "#[safe(false)] property!(rw on: bool);";
        let code = code("labels", root, safe, Some(2));
        refused(
            &code,
            &["`motor`", "3 elements", "2 places", "hold_elements = 3"],
        );
        let code = self::code("labels_fit", root, safe, Some(3));
        assert!(code.contains("pub const PLACES : usize = 3usize"), "{code}");
        // without places nothing is refused
        let code = self::code("labels_free", root, "fn run();", Some(2));
        assert!(!code.starts_with("compile_error"), "{code}");
    }

    /// Stored on devices: a key that changes loses what a person chose.
    #[test]
    fn the_key_of_a_level_is_the_crc_of_its_names() {
        assert_eq!(
            level_key("123456789"),
            0xe306_9283,
            "the check value of CRC-32C"
        );
        let motor = "#[safe(false)] property!(rw on: bool);";
        let code = code("keys", "ww_impl!(rack: Rack);", motor, None);
        let key = format!("LevelKey :: new ({}u32)", level_key("rack.motor"));
        assert!(code.contains(&key), "{key}: {code}");
    }

    #[test]
    fn two_levels_with_one_key_are_refused() {
        let (a, b) = COLLIDING;
        assert_eq!(level_key(a), level_key(b));
        let root = format!("ww_impl!({a}: Motor); ww_impl!({b}: Motor);");
        let motor = "#[safe(false)] property!(rw on: bool);";
        let code = code("one_key", &root, motor, None);
        refused(&code, &[&format!("`{a}`"), &format!("`{b}`"), "rename one"]);
    }

    #[test]
    fn a_place_under_two_arrays_is_refused() {
        let motor = "#[safe(false)] property!(rw on: bool);";
        let code = code("two_arrays", "ww_impl!(rack[]: Rack);", motor, None);
        refused(&code, &["`rack.motor`", "under two arrays"]);
    }

    #[test]
    fn a_property_that_cannot_have_a_safe_value_is_refused() {
        let root = "ww_impl!(motor: Motor);";
        let array = "#[safe(false)] property!(rw on[]: bool);";
        refused(
            &code("safe_array", root, array, None),
            &["`motor.on`", "is an array"],
        );
        let reset = "#[safe(false)] #[effect(reset)] property!(rw boot: bool);";
        let code = code("safe_reset", root, reset, None);
        refused(&code, &["`motor.boot`", "must not restart the device"]);
    }

    #[test]
    fn what_changes_something_is_guarded() {
        let run = "fn run(); property!(rw on: bool);";
        let held = code(
            "guarded",
            &format!("{HELD} ww_impl!(motor: Motor);"),
            run,
            None,
        );
        // the call and the write, and the fn itself
        assert_eq!(held.matches("ww_closed (").count(), 3, "{held}");
        let none = "#[lifecycle(none = \"drives nothing\")] ww_impl!(motor: Motor);";
        let none = code("not_guarded", none, run, None);
        assert!(!none.contains("ww_closed"), "{none}");
    }

    /// The server of a root with `root` in it, beside a trait `Motor` with `motor`, which can mount `Arming`.
    fn arming_code(name: &str, root: &str, motor: &str) -> String {
        let src = format!(
            "use ww_arming::Arming;\n\
             #[ww_api_root] #[effect(edit)] pub trait Api {{ {root} }}\n\
             #[ww_trait] #[effect(actuate)] pub trait Motor {{ {motor} }}"
        );
        let deps =
            "publish = false\n[dependencies]\nww_arming = { path = \"../../../ww_arming\" }\n";
        server_code_of(&load_src_with(name, deps, &src).unwrap(), None)
    }

    const ARMED: &str =
        "ww_impl!(arming: ww_arming::Arming); #[safe(false)] property!(rw on: bool);";

    #[test]
    fn a_level_without_the_trait_generates_nothing_of_it() {
        let root = format!("{HELD} ww_impl!(motor: Motor);");
        let armed = arming_code("arming_on", &root, ARMED);
        assert!(armed.contains("ARMING"), "{armed}");
        let held = arming_code(
            "arming_off",
            &root,
            "#[safe(false)] property!(rw on: bool);",
        );
        assert!(held.contains("PLACES"), "{held}");
        for absent in ["ARMING", "ww_arming", "arming"] {
            assert!(!held.contains(absent), "{absent}: {held}");
        }
    }

    #[test]
    fn an_arming_that_cannot_work_is_refused() {
        let held = format!("{HELD} ww_impl!(motor: Motor);");
        let code = arming_code("arming_no_time", "ww_impl!(motor: Motor);", ARMED);
        refused(&code, &["`motor.arming`", "#[lifecycle(hold = required"]);
        let motor = "ww_impl!(arming[]: ww_arming::Arming); #[safe(false)] property!(rw on: bool);";
        let code = arming_code("arming_array", &held, motor);
        refused(&code, &["`motor.arming`", "is an array"]);
        let motor = format!("{ARMED} ww_impl!(again: ww_arming::Arming);");
        let code = arming_code("arming_twice", &held, &motor);
        refused(&code, &["`motor.again`", "is a second"]);
    }

    /// A trait of a library offers the arming, and each API that mounts it decides.
    #[test]
    fn an_optional_arming_is_left_out_where_no_program_can_have_the_level() {
        let motor = "#[optional] ww_impl!(arming: ww_arming::Arming); property!(rw on: bool);";
        let none = "#[lifecycle(none = \"drives nothing\")] ww_impl!(motor: Motor);";
        for (name, root) in [("plain", "ww_impl!(motor: Motor);"), ("none", none)] {
            let left_out = arming_code(&format!("arming_optional_{name}"), root, motor);
            assert!(left_out.contains("fn process_request_from"), "{left_out}");
            for absent in ["compile_error", "static ARMING", "arming_state", "PLACES"] {
                assert!(!left_out.contains(absent), "{absent}: {left_out}");
            }
        }
        // the same trait, once with a time and once without
        let root = format!("{HELD} ww_impl!(motor: Motor); ww_impl!(idle: Motor);");
        let one = arming_code("arming_optional_one", &root, motor);
        assert!(one.contains("static ARMING"), "{one}");
        assert!(one.contains("get_motor_arming_state"), "{one}");
        assert!(!one.contains("idle_arming_state"), "{one}");
    }

    /// Two programs would drive the same outputs.
    #[test]
    fn an_armed_level_inside_another_is_refused() {
        let root = format!("{HELD} ww_impl!(motor: Motor);");
        let motor = format!("{ARMED} {HELD} ww_impl!(brake: Brake);");
        let brake = format!("{motor} }} #[ww_trait] #[effect(actuate)] pub trait Brake {{ {ARMED}");
        let code = arming_code("arming_inside", &root, &brake);
        refused(
            &code,
            &["`motor.brake`", "is inside `motor`", "one deadline"],
        );
    }

    #[test]
    fn a_level_nobody_can_arm_is_refused_beside_armed_ones() {
        let root = format!("{HELD} ww_impl!(motor: Motor); {HELD} ww_impl!(fan: Fan);");
        let motor = format!(
            "{ARMED} }} #[ww_trait] #[effect(actuate)] pub trait Fan {{ \
             #[safe(false)] property!(rw on: bool);"
        );
        let code = arming_code("arming_missing", &root, &motor);
        refused(&code, &["`fan`", "ww_impl!(arming: ww_arming::Arming)"]);
    }

    #[test]
    fn names_of_the_safe_values() {
        let name = safe_const_name("Motor", "enabled", SafeEvent::GoingDown);
        assert_eq!(name, "MOTOR_SAFE_ENABLED_GOING_DOWN");
    }
}
