//! `#[staged]` on a property (API-66): its writes wait for a commit. Read by [get_meta](super::meta::get_meta) into
//! `Meta::staged`, checked per trait by [check].

use anyhow::{Result, anyhow};
use ww_self::{ApiItemKindOwned, ApiItemOwned, PropertyAccess};

/// Refuses `#[staged]` on an item of trait `trait_name` that isn't a writable property.
pub(crate) fn check(trait_name: &str, items: &[ApiItemOwned]) -> Result<()> {
    let writable = |item: &ApiItemOwned| {
        matches!(
            item.kind,
            ApiItemKindOwned::Property {
                access: PropertyAccess::ReadWrite { .. } | PropertyAccess::WriteOnly,
                ..
            }
        )
    };
    match items.iter().find(|i| i.is_staged() && !writable(i)) {
        Some(item) => Err(anyhow!(
            "#[staged] on `{trait_name}::{}`: only the writes of an rw or wo property! wait for a commit",
            item.ident
        )),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use crate::transform::api::tests::load_src;

    fn api(items: &str) -> String {
        format!(
            "#[ww_api_root] #[effect(edit)] pub trait Api {{ {items} }}\n\
             #[ww_trait] #[effect(edit)] pub trait P {{ fn f(); }}"
        )
    }

    #[test]
    fn staged_is_kept_per_property() {
        let src = api(
            "#[staged] property!(rw duty: u16); #[staged] property!(wo phase[]: u16); property!(rw mode: u8);",
        );
        let bundle = load_src("staged", &src).unwrap();
        let staged: Vec<_> = bundle.root.items.iter().map(|i| i.is_staged()).collect();
        assert_eq!(staged, [true, true, false]);
    }

    #[test]
    fn staged_only_on_writable_properties() {
        for (items, expected) in [
            (
                "#[staged] property!(ro t: u8);",
                "`Api::t`: only the writes",
            ),
            ("#[staged] const T: u8;", "only the writes"),
            ("#[staged] fn f();", "`Api::f`: only the writes"),
            ("#[staged] sink!(s: u8);", "only the writes"),
            ("#[staged] ww_impl!(p: P);", "not on a trait or a ww_impl!"),
            ("#[staged(4)] property!(rw t: u8);", "without arguments"),
            (
                "#[staged] #[staged] property!(rw t: u8);",
                "more than one #[staged]",
            ),
        ] {
            let e = format!("{:?}", load_src("staged_bad", &api(items)).unwrap_err());
            assert!(e.contains(expected), "{items}: {e}");
        }
    }
}
