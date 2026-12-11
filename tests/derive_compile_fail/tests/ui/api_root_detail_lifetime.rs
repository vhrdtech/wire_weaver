// a common-error detail type takes no lifetime (API-80)
use ww_api::prelude::*;

#[ww_api_root(detail = Holder<'static>)]
pub trait Api {}

fn main() {}
