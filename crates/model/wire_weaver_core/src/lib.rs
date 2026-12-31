//! The codegen pipeline behind `ww_codegen!`/`ww_impl!`: [`transform`] turns a trait's source into an AST,
//! walking and re-parsing dependency crates on the way; [`codegen`] emits server, client and type code from it;
//! [`method_model`]/[`property_model`] parse the `"pattern=keyword"` DSL. [`gen_client`]/[`gen_server`] are the
//! entry points a `build.rs` calls, as is [`encode_answers!`] for constant answers.
// `proc_macro::is_available`: whether the walker runs inside a proc macro (its parse cache)
extern crate proc_macro;

pub mod answers;
pub mod codegen;
pub mod const_model;
pub mod handler_model;
pub mod layout;
mod local_registry;
pub mod method_model;
#[cfg(test)]
mod model_syntax_tests;
pub mod pattern_model;
pub mod property_model;
pub mod receiver_model;
pub mod transform;

pub use transform::{
    CrateCache, CratePaths, FullEnum, MovedFrom, SourceNotes, UnitHint, UnreasonedSilence,
    api_roots, declared_wire, dependency_dir, load, load_crate, load_crate_inlined,
    load_crate_with_notes, load_dep, load_dep_with_paths, load_own_with_paths, load_root,
    load_root_with_notes, load_type_inlined, load_with_hints, publishable, removed_with,
    root_of_crate_snapshot,
};

pub use codegen::api_client::{ClientModel, GenClientConfig, gen_client};
pub use codegen::api_server::{GenServerConfig, gen_server};
pub use codegen::server::scaffold::{ServerScaffoldConfig, gen_server_scaffold};

// for convenience in build.rs scripts
pub mod prelude {
    pub use crate::codegen::api_client::{ClientModel, GenClientConfig, gen_client};
    pub use crate::codegen::api_server::{GenServerConfig, gen_server};
    pub use crate::const_model::{ConstModel, ConstModelItem, ConstModelKind};
    pub use crate::handler_model::{HandlerKind, HandlerModel, HandlerModelItem};
    pub use crate::property_model::{PropertyModel, PropertyModelItem, PropertyModelKind};
    pub use crate::receiver_model::{ReceiverKind, ReceiverModel, ReceiverModelItem};
    pub use crate::transform::{load, load_crate, load_dep};
}

pub mod internal {
    pub use crate::codegen::server::levels::safe_const_name;
    pub use crate::transform::{
        DetailError, ErrorListError, KeyedMacroArgs, MountMacroArgs, PropertyMacroArgs, RootArgs,
        StreamAndImplMacroArgs, array_index_ty, keys_ident, parse_local_arg, parse_root_args,
    };
    pub use ww_self;
    pub use ww_self::PropertyAccess;
    pub use ww_version::WireVersion;
}
