//! `#[moved_from(w2.1, Thermo::self_test)]` on a resource (EVO-40): where it was on an earlier wire line. Read from
//! the source for the evolution checker, not part of the API model.
//!
//! `#[moved_from(old_crate::path::Name)]` on a type or on a marker line (EVO-97): where it was declared before, in
//! another crate or under another name. Kept in a snapshot's [moved_types](ww_self::ApiBundleOwned::moved_types).

use anyhow::{Result, anyhow};
use proc_macro2::{TokenStream, TokenTree};
use syn::{Attribute, Lit, Meta};
use ww_version::WireVersion;

/// A resource marked `#[moved_from(w2.1, Thermo::self_test)]`: the same resource as `self_test` of the trait
/// `Thermo` at wire version w2.1, moved to its place across a wire break. The evolution checker matches resources by
/// position within a line and only through this attribute across a break, verifies that the signature is the same,
/// and reports a move instead of a removal and an addition. It never takes a resource of the same name at another
/// place for the same one by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovedFrom {
    /// Crate of the trait the resource is in now.
    pub crate_id: String,
    /// The trait it is in now and its name, `Health` and `self_test`.
    pub trait_name: String,
    pub ident: String,
    /// The wire version it was at, `w2.1`.
    pub wire: WireVersion,
    /// The trait it was in and its name there, `Thermo` and `self_test`.
    pub from_trait: String,
    pub from_ident: String,
}

impl MovedFrom {
    /// Where it is now, `Health::self_test`.
    pub fn path(&self) -> String {
        format!("{}::{}", self.trait_name, self.ident)
    }

    /// Where it was, `Thermo::self_test`.
    pub fn from_path(&self) -> String {
        format!("{}::{}", self.from_trait, self.from_ident)
    }
}

impl std::fmt::Display for MovedFrom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "#[moved_from({}, {})] on {}",
            self.wire,
            self.from_path(),
            self.path()
        )
    }
}

const EXPECTED: &str = "expected #[moved_from(w<line>.<revision>, Trait::resource)], e.g. #[moved_from(w2.1, \
                        Thermo::self_test)]";

/// Every `#[moved_from(..)]` among `attrs` of the resource `ident` of `trait_name`: one per earlier line it was at
/// another place on (a chain over several breaks keeps its older links), two naming one line refused.
pub(crate) fn get_moved_from_attrs(
    attrs: &[Attribute],
    crate_id: &str,
    trait_name: &str,
    ident: &str,
) -> Result<Vec<MovedFrom>> {
    let context = |e: anyhow::Error| e.context(format!("#[moved_from] on {trait_name}::{ident}"));
    let mut found: Vec<MovedFrom> = vec![];
    for attr in attrs.iter().filter(|a| a.path().is_ident("moved_from")) {
        let Meta::List(list) = &attr.meta else {
            return Err(context(anyhow!(EXPECTED)));
        };
        let (wire, path) = parse_args(list.tokens.clone()).map_err(context)?;
        if let Some(other) = found.iter().find(|m| m.wire.same_line(&wire)) {
            return Err(context(anyhow!(
                "two on line {}, {} and {}: a resource was at one place on each earlier line",
                wire.line.0,
                other.wire,
                wire
            )));
        }
        found.push(MovedFrom {
            crate_id: crate_id.to_string(),
            trait_name: trait_name.to_string(),
            ident: ident.to_string(),
            wire,
            from_trait: path.0,
            from_ident: path.1,
        });
    }
    Ok(found)
}

/// `w2.1, Thermo::self_test` (the version also as a string, `"w2.1"`).
fn parse_args(tokens: TokenStream) -> Result<(WireVersion, (String, String))> {
    let mut parts: Vec<Vec<TokenTree>> = vec![vec![]];
    for token in tokens {
        match &token {
            TokenTree::Punct(p) if p.as_char() == ',' => parts.push(vec![]),
            _ => parts.last_mut().expect("one part").push(token),
        }
    }
    if parts.last().is_some_and(|p| p.is_empty()) {
        parts.pop();
    }
    let [version, path] = parts.as_slice() else {
        return Err(anyhow!(EXPECTED));
    };
    let version: TokenStream = version.iter().cloned().collect();
    let version = match syn::parse2::<Lit>(version.clone()) {
        Ok(Lit::Str(s)) => s.value(),
        _ => version.to_string().replace(' ', ""),
    };
    let wire = version
        .parse::<WireVersion>()
        .map_err(|e| anyhow!("`{version}`: {e}; {EXPECTED}"))?;
    let path: TokenStream = path.iter().cloned().collect();
    let path: syn::Path =
        syn::parse2(path.clone()).map_err(|_| anyhow!("`{path}` is not a path; {EXPECTED}"))?;
    let segments: Vec<String> = path
        .segments
        .iter()
        .map(|s| match s.arguments.is_none() {
            true => Ok(s.ident.to_string()),
            false => Err(anyhow!("`{}` has generic arguments; {EXPECTED}", s.ident)),
        })
        .collect::<Result<_>>()?;
    let [from_trait, from_ident] = <[String; 2]>::try_from(segments).map_err(|segments| {
        anyhow!(
            "`{}` names no resource of a trait: the path is the trait and the resource name, as the checker writes \
             them, `Thermo::self_test`",
            segments.join("::")
        )
    })?;
    Ok((wire, (from_trait, from_ident)))
}

const EXPECTED_TYPE: &str = "expected #[moved_from(old_crate::path::Name)], or #[moved_from(crate::OldName)] for a \
                             rename in this crate";

/// Every `#[moved_from(..)]` among `attrs` of the type or marker `name` (qualified, `units::Line`) of `crate_id`: one
/// per earlier place, in the order written. `crate::` names `crate_id` itself, so a type renamed in its crate says
/// `#[moved_from(crate::OldName)]`.
pub(crate) fn get_type_moved_from_attrs(
    attrs: &[Attribute],
    crate_id: &str,
    name: &str,
) -> Result<Vec<ww_self::MovedFromOwned>> {
    let context = |e: anyhow::Error| e.context(format!("#[moved_from] on {crate_id}::{name}"));
    let mut found: Vec<ww_self::MovedFromOwned> = vec![];
    for attr in attrs.iter().filter(|a| a.path().is_ident("moved_from")) {
        let Meta::List(list) = &attr.meta else {
            return Err(context(anyhow!(EXPECTED_TYPE)));
        };
        let from = parse_type_path(list.tokens.clone(), crate_id).map_err(context)?;
        if same_crate(&from.crate_id, crate_id) && from.name == name {
            return Err(context(anyhow!(
                "`{}` is where it is now: name an earlier place",
                from
            )));
        }
        if found.contains(&from) {
            return Err(context(anyhow!("`{from}` twice")));
        }
        found.push(from);
    }
    Ok(found)
}

/// Whether two crate names are one crate: a package name may have `-` where code names the crate with `_`.
pub fn same_crate(a: &str, b: &str) -> bool {
    a.replace('-', "_") == b.replace('-', "_")
}

/// `old_crate::path::Name` or `crate::path::Name` (the type's own crate).
fn parse_type_path(tokens: TokenStream, crate_id: &str) -> Result<ww_self::MovedFromOwned> {
    let path: syn::Path = syn::parse2(tokens.clone()).map_err(|_| match tokens.is_empty() {
        true => anyhow!(EXPECTED_TYPE),
        false => anyhow!("`{tokens}` is not a path; {EXPECTED_TYPE}"),
    })?;
    let mut segments = vec![];
    for s in &path.segments {
        if !s.arguments.is_none() {
            return Err(anyhow!(
                "`{}` has generic arguments: name the definition, `{}`; {EXPECTED_TYPE}",
                s.ident,
                s.ident
            ));
        }
        segments.push(s.ident.to_string());
    }
    let Some((first, rest)) = segments.split_first() else {
        return Err(anyhow!(EXPECTED_TYPE));
    };
    if rest.is_empty() {
        return Err(anyhow!(
            "`{first}` names no crate: write `crate::{first}` for a rename in this crate, `old_crate::{first}` for \
             a type of another crate"
        ));
    }
    if first == "self" || first == "super" {
        return Err(anyhow!(
            "`{first}::` is relative: name the earlier place from its crate root, `crate::..` or `old_crate::..`"
        ));
    }
    let from_crate = match first.as_str() {
        "crate" => crate_id.to_string(),
        other => other.to_string(),
    };
    Ok(ww_self::MovedFromOwned {
        crate_id: from_crate,
        name: rest.join("::"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;

    fn parse(attr: TokenStream) -> Result<Option<MovedFrom>> {
        let attrs = syn::parse::Parser::parse2(Attribute::parse_outer, attr).unwrap();
        get_moved_from_attrs(&attrs, "thermo_api", "Health", "self_test")
            .map(|m| m.into_iter().next())
    }

    #[test]
    fn moved_from_parses() {
        let moved = parse(quote!(#[moved_from(w2.1, Thermo::self_test)]))
            .unwrap()
            .unwrap();
        assert_eq!(moved.wire, WireVersion::new(2, 1));
        assert_eq!(moved.from_path(), "Thermo::self_test");
        assert_eq!(moved.path(), "Health::self_test");
        assert_eq!(
            moved.to_string(),
            "#[moved_from(w2.1, Thermo::self_test)] on Health::self_test"
        );
        let quoted = parse(quote!(#[moved_from("w12.10", Thermo::self_test,)]))
            .unwrap()
            .unwrap();
        assert_eq!(quoted.wire, WireVersion::new(12, 10));
        assert_eq!(parse(quote!(#[since = "w1.0"])).unwrap(), None);
        // a chain over two breaks: one per earlier line
        let attrs = syn::parse::Parser::parse2(
            Attribute::parse_outer,
            quote!(#[moved_from(w2.1, Thermo::self_test)] #[moved_from(w1.3, Sensor::check)]),
        )
        .unwrap();
        let chain = get_moved_from_attrs(&attrs, "thermo_api", "Health", "self_test").unwrap();
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[1].from_path(), "Sensor::check");
        assert_eq!(chain[1].wire, WireVersion::new(1, 3));
    }

    fn parse_type(attr: TokenStream) -> Result<Vec<ww_self::MovedFromOwned>> {
        let attrs = syn::parse::Parser::parse2(Attribute::parse_outer, attr).unwrap();
        get_type_moved_from_attrs(&attrs, "zyablik_passes", "ids::ChangeId")
    }

    #[test]
    fn type_moved_from_parses() {
        let moved = parse_type(quote!(#[moved_from(zyablik_records::ChangeId)])).unwrap();
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].crate_id, "zyablik_records");
        assert_eq!(moved[0].name, "ChangeId");
        assert_eq!(moved[0].to_string(), "zyablik_records::ChangeId");
        // a rename in its own crate, and a chain: one per earlier place
        let chain = parse_type(quote!(
            #[moved_from(crate::ids::RecordId)]
            #[moved_from(::zyablik_records::ids::Id)]
        ))
        .unwrap();
        assert_eq!(chain[0].to_string(), "zyablik_passes::ids::RecordId");
        assert_eq!(chain[1].to_string(), "zyablik_records::ids::Id");
        assert!(parse_type(quote!(#[doc = "x"])).unwrap().is_empty());
        assert!(same_crate("zyablik-records", "zyablik_records"));
    }

    #[test]
    fn type_moved_from_refuses_what_it_cant_read() {
        for (attr, error) in [
            (
                quote!(#[moved_from]),
                "expected #[moved_from(old_crate::path::Name)]",
            ),
            (quote!(#[moved_from()]), "expected #[moved_from(old_crate"),
            (quote!(#[moved_from(ChangeId)]), "`ChangeId` names no crate"),
            (
                quote!(#[moved_from(w2.1, Thermo::self_test)]),
                "is not a path",
            ),
            (quote!(#[moved_from(super::ChangeId)]), "is relative"),
            (
                quote!(#[moved_from(old::Wrap<u8>)]),
                "has generic arguments",
            ),
            (
                quote!(#[moved_from(crate::ids::ChangeId)]),
                "is where it is now",
            ),
            (
                quote!(#[moved_from(old::A)] #[moved_from(old::A)]),
                "`old::A` twice",
            ),
        ] {
            let e = format!("{:#}", parse_type(attr.clone()).unwrap_err());
            assert!(e.contains(error), "{attr}: {e}");
            assert!(e.contains("on zyablik_passes::ids::ChangeId"), "{e}");
        }
    }

    #[test]
    fn moved_from_refuses_what_it_cant_read() {
        for (attr, error) in [
            (quote!(#[moved_from]), "expected #[moved_from(w<line>"),
            (quote!(#[moved_from(Thermo::self_test)]), "expected"),
            (quote!(#[moved_from(2.1, Thermo::self_test)]), "`2.1`"),
            (
                quote!(#[moved_from(w2.1, self_test)]),
                "`self_test` names no resource",
            ),
            (
                quote!(#[moved_from(w2.1, wire_v2::Thermo::self_test)]),
                "names no resource",
            ),
            (
                quote!(#[moved_from(w2.1, Thermo::a)] #[moved_from(w2.0, Api::a)]),
                "two on line 2, w2.1 and w2.0",
            ),
        ] {
            let e = format!("{:#}", parse(attr.clone()).unwrap_err());
            assert!(e.contains(error), "{attr}: {e}");
            assert!(e.contains("on Health::self_test"), "{e}");
        }
    }
}
