//! Typed common-error details for the client (API-80): the renderer that turns a device's detail into text, the
//! registry the event loop picks it from by request path, and [CommonReply], the common error a request is
//! answered with.

use std::fmt::{self, Debug, Display, Formatter};
use std::sync::{Arc, RwLock};
use wire_weaver::shrink_wrap::DeserializeShrinkWrapOwned;
use ww_client_server::{ErrorKindOwned, ErrorOwned, PathKind, ResourceIndex, err_seq};
use ww_error::{CommonErrorOwned, RawCommonErrorOwned, RawDetailOwned};

/// Text of a typed common-error detail of one device's detail type, the `#[ww_api_root(detail = D)]` of its API.
///
/// A generated client registers the one of its `D` ([DetailRenderer::of]), so `Display` of a [CommonReply] prints
/// the variant's doc line instead of the detail's bytes. `None` from the function means the bytes are not a `D`
/// this host reads: the bytes are shown then.
#[derive(Clone)]
pub struct DetailRenderer {
    render: Arc<RenderFn>,
    /// The detail type as introspection data has it, for a renderer made from a bundle.
    dynamic: Option<Arc<DetailType>>,
}

/// A device's detail type as introspection data describes it: what a dynamic client decodes a detail's bytes with.
#[derive(Debug)]
struct DetailType {
    ty: ww_self::TypeOwned,
    bundle: Arc<ww_self::ApiBundleOwned>,
}

/// A typed detail decoded by the type from introspection data (CLT-93): the value, and what shows it to a program,
/// e.g. Python converts it with `ty` and `bundle`.
#[derive(Clone, Debug)]
pub struct DetailValue {
    pub value: ww_self::ValueOwned,
    pub ty: ww_self::TypeOwned,
    pub bundle: Arc<ww_self::ApiBundleOwned>,
}

/// The function of a [DetailRenderer]: the detail's text, `None` when its bytes are not of the renderer's type.
type RenderFn = dyn Fn(&RawDetailOwned) -> Option<String> + Send + Sync;

impl DetailRenderer {
    /// The renderer of a detail type known at build time: decodes the bytes as a `D` and prints its `Display`.
    pub fn of<D: DeserializeShrinkWrapOwned + Display>() -> Self {
        Self::new(|raw| raw.decode::<D>().ok().map(|d| d.to_string()))
    }

    /// A renderer of any other kind, e.g. one that reads the detail with the type from introspection data.
    pub fn new(f: impl Fn(&RawDetailOwned) -> Option<String> + Send + Sync + 'static) -> Self {
        DetailRenderer {
            render: Arc::new(f),
            dynamic: None,
        }
    }

    /// The renderer of the detail type `bundle` declares (`ApiBundle::detail`), read through introspection data: the
    /// variant's doc line, with a nested enum field by its own (the variant's name where the bundle has no docs).
    /// `None` when the bundle declares none.
    pub fn from_bundle(bundle: &Arc<ww_self::ApiBundleOwned>) -> Option<Self> {
        let ty = bundle.detail.clone()?;
        let detail = Arc::new(DetailType {
            ty,
            bundle: bundle.clone(),
        });
        let read = detail.clone();
        let mut renderer = Self::new(move |raw| {
            let DetailType { ty, bundle } = &*read;
            let value = ww_self::ValueOwned::des_shrink_wrap_dyn(&raw.0, ty, bundle).ok()?;
            // a device sending its introspection data without docs has no doc lines: the variant's name then
            value.doc_message(ty, bundle).or(match value {
                ww_self::ValueOwned::Enum { variant, .. } => Some(variant),
                _ => None,
            })
        });
        renderer.dynamic = Some(detail);
        Some(renderer)
    }

    /// The value of `raw` read with the detail type from introspection data: `None` for a renderer made from a
    /// Rust type, and for bytes that are not of the type.
    pub fn decode(&self, raw: &RawDetailOwned) -> Option<DetailValue> {
        let detail = self.dynamic.as_ref()?;
        let value =
            ww_self::ValueOwned::des_shrink_wrap_dyn(&raw.0, &detail.ty, &detail.bundle).ok()?;
        Some(DetailValue {
            value,
            ty: detail.ty.clone(),
            bundle: detail.bundle.clone(),
        })
    }

    /// The text of `raw`, `None` when the bytes are not a detail this renderer reads.
    pub fn render(&self, raw: &RawDetailOwned) -> Option<String> {
        (self.render)(raw)
    }
}

impl Debug for DetailRenderer {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("DetailRenderer")
    }
}

/// Renderers of one connection by the path prefix of the API they belong to: the connected device's at the root,
/// a mounted API's at its slot (CLT-84). Shared by a Commander, its clones and views, and the event loop.
#[derive(Debug, Default)]
pub struct DetailRenderers {
    /// An API at a prefix with no renderer doesn't take a shorter prefix's either.
    by_prefix: RwLock<Vec<(Vec<ResourceIndex>, Renderers)>>,
}

/// The renderers of one API: the client's, made at build time, wins over the one read from the device's introspection
/// data (CLT-93).
#[derive(Debug, Default)]
struct Renderers {
    client: Option<DetailRenderer>,
    device: Option<DetailRenderer>,
}

impl Renderers {
    fn get(&self) -> Option<DetailRenderer> {
        self.client.clone().or_else(|| self.device.clone())
    }
}

impl DetailRenderers {
    /// Renders the details of requests under `prefix` with `renderer`, or shows their bytes when `None`.
    pub(crate) fn set(&self, prefix: &[ResourceIndex], renderer: Option<DetailRenderer>) {
        self.update(prefix, |r| r.client = renderer);
    }

    /// Renders the details of requests under `prefix` with `renderer`, read from the introspection data of the API
    /// there, unless the client has its own ([Self::set]).
    pub(crate) fn set_device(&self, prefix: &[ResourceIndex], renderer: Option<DetailRenderer>) {
        self.update(prefix, |r| r.device = renderer);
    }

    fn update(&self, prefix: &[ResourceIndex], change: impl FnOnce(&mut Renderers)) {
        let mut by_prefix = self
            .by_prefix
            .write()
            .expect("a renderer lookup does not panic");
        match by_prefix.iter_mut().find(|(p, _)| p == prefix) {
            Some((_, r)) => change(r),
            None => {
                let mut r = Renderers::default();
                change(&mut r);
                by_prefix.push((prefix.to_vec(), r));
            }
        }
    }

    /// Whether any API of the connection has a renderer: without one, requests are not looked up.
    pub(crate) fn any(&self) -> bool {
        self.by_prefix
            .read()
            .expect("a renderer registration does not panic")
            .iter()
            .any(|(_, r)| r.get().is_some())
    }

    /// The renderer of a request on `path`: the longest prefix's. A trait path (API-20) is the connected device's.
    pub(crate) fn for_path(&self, path: &PathKind<'_>) -> Option<DetailRenderer> {
        let by_prefix = self
            .by_prefix
            .read()
            .expect("a renderer registration does not panic");
        let longest = |under: &dyn Fn(&[ResourceIndex]) -> bool| {
            by_prefix
                .iter()
                .filter(|(p, _)| under(p))
                .max_by_key(|(p, _)| p.len())
                .and_then(|(_, r)| r.get())
        };
        match path {
            PathKind::Absolute { path } => longest(&|prefix| {
                prefix.len() <= path.len()
                    && path
                        .iter()
                        .zip(prefix)
                        .all(|(index, p)| index.is_ok_and(|index| index == *p))
            }),
            _ => longest(&|prefix| prefix.is_empty()),
        }
    }
}

/// A common error (`ww_error::CommonError`, STD-16) a request was answered with, and the renderer of its typed
/// detail when the client knows the device's detail type (API-80).
///
/// `Display` prints the error with the detail's text, a variant's doc line; [Self::common] is the error as it came,
/// and [Self::typed] decodes the detail as `D`.
#[derive(Clone, Debug)]
pub struct CommonReply {
    /// Which site of the server raised it ([ErrorOwned::err_seq]).
    err_seq: u32,
    common: RawCommonErrorOwned,
    renderer: Option<DetailRenderer>,
}

impl std::error::Error for CommonReply {}

impl CommonReply {
    /// The common error of `error`, `Err(error)` for any other kind.
    ///
    /// # Errors
    ///
    /// `error` is not a common error.
    pub fn new(error: ErrorOwned, renderer: Option<DetailRenderer>) -> Result<Self, ErrorOwned> {
        let err_seq = error.err_seq();
        match error.kind {
            ErrorKindOwned::Common(common) => Ok(CommonReply {
                err_seq,
                common,
                renderer,
            }),
            kind => Err(ErrorOwned::new(err_seq, kind)),
        }
    }

    /// The common error as the device sent it, a typed detail as its bytes.
    pub fn common(&self) -> &RawCommonErrorOwned {
        &self.common
    }

    /// The error with its typed detail decoded as the device's detail type `D`.
    ///
    /// # Errors
    ///
    /// The bytes of the detail are not a `D` of any version this one reads.
    pub fn typed<D: DeserializeShrinkWrapOwned>(
        &self,
    ) -> Result<CommonErrorOwned<D>, wire_weaver::shrink_wrap::Error> {
        self.common.typed()
    }

    /// Which site of the server raised it: with the firmware build and the request's path, one place (SRV-22).
    pub fn site(&self) -> err_seq::Site {
        err_seq::Site::of(self.err_seq)
    }

    /// The protocol's error the common error came in.
    pub fn to_remote(&self) -> ErrorOwned {
        ErrorOwned::new(self.err_seq, ErrorKindOwned::Common(self.common.clone()))
    }

    /// A typed detail of this error as a value of the device's detail type, when the client read the type from
    /// introspection data (CLT-93).
    pub fn decode_detail(&self, raw: &RawDetailOwned) -> Option<DetailValue> {
        self.renderer.as_ref()?.decode(raw)
    }

    /// The common error for a local trait's light error, with the text of its detail (CLT-93).
    pub fn to_call(&self) -> wire_weaver::call::CommonCall {
        wire_weaver::call::CommonCall::rendered(self.common.clone(), self.to_string())
    }

    /// The common error alone.
    pub fn into_common(self) -> RawCommonErrorOwned {
        self.common
    }
}

impl From<RawCommonErrorOwned> for CommonReply {
    /// A common error that came without a site, e.g. from a hub or a test.
    fn from(common: RawCommonErrorOwned) -> Self {
        CommonReply {
            err_seq: 0,
            common,
            renderer: None,
        }
    }
}

impl PartialEq for CommonReply {
    /// Compares the errors, not their renderers.
    fn eq(&self, other: &Self) -> bool {
        self.err_seq == other.err_seq && self.common == other.common
    }
}

impl Display for CommonReply {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let renderer = self.renderer.as_ref();
        Display::fmt(
            &self
                .common
                .clone()
                .map_detail(|raw| Rendered { raw, renderer }),
            f,
        )
    }
}

/// A typed detail with its renderer: its text, or its bytes when the renderer doesn't read it.
struct Rendered<'r> {
    raw: RawDetailOwned,
    renderer: Option<&'r DetailRenderer>,
}

impl Display for Rendered<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self.renderer.and_then(|r| r.render(&self.raw)) {
            Some(text) => f.write_str(&text),
            None => Display::fmt(&self.raw, f),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire_weaver::prelude::UNib32;
    use ww_error::DetailOwned;

    fn index(i: u32) -> ResourceIndex {
        ResourceIndex::new(UNib32(i))
    }

    fn named(name: &'static str) -> DetailRenderer {
        DetailRenderer::new(move |_| Some(name.to_owned()))
    }

    #[test]
    fn the_longest_prefix_renders() {
        let renderers = DetailRenderers::default();
        renderers.set(&[], Some(named("root")));
        renderers.set(&[index(3), index(0)], Some(named("mount")));
        let raw = RawDetailOwned::default();
        let render = |path: Vec<ResourceIndex>| {
            let path = PathKind::absolute(&path);
            renderers.for_path(&path).and_then(|r| r.render(&raw))
        };
        assert_eq!(render(vec![index(1)]).as_deref(), Some("root"));
        assert_eq!(render(vec![index(3)]).as_deref(), Some("root"));
        assert_eq!(
            render(vec![index(3), index(0), index(2)]).as_deref(),
            Some("mount")
        );
        renderers.set(&[index(3), index(0)], None);
        assert_eq!(
            render(vec![index(3), index(0), index(2)]),
            None,
            "a view without a renderer"
        );
        renderers.set(&[], None);
        assert_eq!(render(vec![index(1)]), None);
    }

    #[test]
    fn display_renders_the_detail_or_shows_its_bytes() {
        let common = CommonErrorOwned::InUse {
            by: DetailOwned::Typed(RawDetailOwned::default()),
        };
        let error = || ErrorOwned::new(7, ErrorKindOwned::Common(common.clone()));
        let rendered = CommonReply::new(error(), Some(named("the LEDs"))).expect("common");
        assert_eq!(rendered.to_string(), "In use by the LEDs");
        let raw = CommonReply::new(error(), None).expect("common");
        assert_eq!(raw.to_string(), common.to_string());
        assert_eq!(rendered, raw);
    }
}
