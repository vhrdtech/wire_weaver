use crate::ww_impl_args::ApiArgs;
use convert_case::Casing;
use proc_macro2::{Span, TokenStream};
use quote::{TokenStreamExt, quote};
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use syn::Ident;
use wire_weaver_core::codegen::api_client::GenClientConfigRaw;
use wire_weaver_core::codegen::api_server::{
    GenServerConfigRaw, GlobalPaths, IntrospectCompression, IntrospectMode,
};
use wire_weaver_core::codegen::bundle::{BundleDocs, gen_bundle};
use wire_weaver_core::codegen::local_trait::{gen_local_trait, gen_local_trait_client_impl};
use wire_weaver_core::codegen::promise_client::gen_promise_client;
use wire_weaver_core::codegen::serve_trait::{ServeTraitConfig, gen_serve_trait};
use wire_weaver_core::const_model::ConstModel;
use wire_weaver_core::handler_model::HandlerModel;
use wire_weaver_core::method_model::{MethodModel, MethodModelKind};
use wire_weaver_core::property_model::{PropertyModel, PropertyModelKind};
use wire_weaver_core::receiver_model::ReceiverModel;
use wire_weaver_core::{ClientModel, gen_client, gen_server};
use wire_weaver_core::{load_dep_with_paths, load_own_with_paths};

pub fn ww_api(args: ApiArgs) -> TokenStream {
    api_inner(args).unwrap_or_else(|e| syn::Error::new(Span::call_site(), e).to_compile_error())
}

pub fn ww_impl(args: ApiArgs) -> TokenStream {
    api_inner(args).unwrap_or_else(|e| syn::Error::new(Span::call_site(), e).to_compile_error())
}

fn api_inner(mut args: ApiArgs) -> Result<TokenStream, String> {
    let manifest_dir = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("env variable CARGO_MANIFEST_DIR should be set"),
    );
    let own_crate = args.dep_name == "crate";
    // `Trait`, or `module::Trait` for a crate with several roots (EVO-37)
    let root = args
        .modules
        .iter()
        .chain([&args.trait_name])
        .map(Ident::to_string)
        .collect::<Vec<_>>()
        .join("::");
    let (api_bundle, crate_paths) = if own_crate {
        // the API crate itself (local_trait, CLT-57): its types are named through `crate::`
        load_own_with_paths(&manifest_dir, Some(root)).map_err(|e| format!("{e:?}"))?
    } else {
        load_dep_with_paths(args.dep_name.to_string(), Some(root)).map_err(|e| format!("{e:?}"))?
    };
    if own_crate && (args.ext.server || !args.ext.client.is_empty()) {
        return Err("`crate :: Trait` only generates `local_trait` and `bundle`, server and client code is \
                    generated from another crate depending on the API crate"
            .into());
    }
    let context_ident = || {
        args.context_ident.clone().ok_or_else(|| {
            "server and client code need `for <struct>`: ww_codegen!(api :: Trait for Struct, ..)".to_string()
        })
    };

    let property_model = if args.ext.property_model.is_empty() {
        PropertyModel {
            default: Some(PropertyModelKind::GetSet),
            items: vec![],
        }
    } else {
        PropertyModel::parse(&args.ext.property_model)
            .map_err(|e| format!("failed to parse property model: {e}"))?
    };
    let const_model = ConstModel::parse(&args.ext.const_model)
        .map_err(|e| format!("failed to parse const model: {e}"))?;
    let handler_model = HandlerModel::parse(&args.ext.handler_model)
        .map_err(|e| format!("failed to parse handler model: {e}"))?;
    let serve_trait = if args.ext.serve_trait.is_empty() {
        None
    } else {
        if !args.ext.server {
            return Err("serve_trait generates server handlers: add server = true".into());
        }
        let models = [
            ("no_alloc = true", args.ext.no_alloc),
            ("handler_model", !args.ext.handler_model.is_empty()),
            ("receiver_model", !args.ext.receiver_model.is_empty()),
            ("method_model", !args.ext.method_model.is_empty()),
            ("property_model", !args.ext.property_model.is_empty()),
            ("not_observed", !args.ext.not_observed.is_empty()),
        ];
        if let Some((name, _)) = models.iter().find(|(_, set)| *set) {
            return Err(format!(
                "serve_trait sets the handlers' shape itself (async, owned arguments, calls and reads \
                 shared, immediate methods, getters and setters): leave out {name}"
            ));
        }
        args.ext.use_async = true;
        args.ext.receiver_model = "_=shared".into();
        Some(
            syn::parse_str::<syn::Path>(&args.ext.serve_trait)
                .map_err(|e| format!("serve_trait must be a trait path: {e}"))?,
        )
    };
    let receiver_model = ReceiverModel::parse(&args.ext.receiver_model)
        .map_err(|e| format!("failed to parse receiver model: {e}"))?;
    let method_model = if args.ext.method_model.is_empty() {
        MethodModel {
            default: Some(MethodModelKind::Immediate),
            items: vec![],
        }
    } else {
        MethodModel::parse(&args.ext.method_model)
            .map_err(|e| format!("failed to parse method model: {e}"))?
    };

    // emit marker with correct spans to help IDEs navigate back to the source
    let dep_name = args.dep_name;
    let modules = &args.modules;
    let full_gid_const = Ident::new(
        format!("{}_FULL_GID", args.trait_name)
            .to_case(convert_case::Case::Constant)
            .as_str(),
        args.trait_name.span(),
    );
    let mut codegen_ts = if own_crate {
        quote! {}
    } else {
        quote! {
            // unused when the call comes from a `macro_rules!` whose module is not reachable from outside
            #[allow(unused_imports)]
            pub use #dep_name :: #(#modules ::)* #full_gid_const as _SOURCE_MARKER;
        }
    };

    let local_trait_send = args.ext.local_trait_send.unwrap_or(true);
    if args.ext.local_trait_send.is_some()
        && args.ext.local_trait.is_empty()
        && args.ext.impl_local_trait.is_empty()
    {
        return Err(
            "local_trait_send picks the form of the trait of local_trait or impl_local_trait: add one".into(),
        );
    }
    if !args.ext.local_trait.is_empty() {
        let ident = syn::parse_str::<Ident>(&args.ext.local_trait)
            .map_err(|e| format!("local_trait must be a trait name: {e}"))?;
        codegen_ts.append_all(gen_local_trait(
            &api_bundle,
            &crate_paths,
            &ident,
            local_trait_send,
        ));
        if !args.ext.promise_client.is_empty() {
            if !local_trait_send {
                return Err("promise_client runs calls on a runtime's threads: drop local_trait_send = false".into());
            }
            let name = syn::parse_str::<Ident>(&args.ext.promise_client)
                .map_err(|e| format!("promise_client must be a struct name: {e}"))?;
            codegen_ts.append_all(gen_promise_client(&api_bundle, &crate_paths, &ident, &name));
        }
    } else if !args.ext.promise_client.is_empty() {
        return Err(
            "promise_client wraps the trait of local_trait: add local_trait = \"Name\"".into(),
        );
    }

    if !args.ext.bundle.is_empty() {
        codegen_ts.append_all(gen_bundle(
            &api_bundle,
            BundleDocs::parse(&args.ext.bundle)?,
        ));
    }

    // generate server code if requested
    if args.ext.chorus.is_some() && !args.ext.server {
        return Err("chorus makes a server a node of the bus: add server = true".into());
    }
    if args.ext.server {
        let chorus = args.ext.chorus.as_ref().map(load_bus).transpose()?;
        let introspect_mode = match args.ext.introspect.as_str() {
            "disabled" => IntrospectMode::Disabled,
            "" => IntrospectMode::Disabled,
            "no_docs" => IntrospectMode::NoDocs,
            "with_docs" => IntrospectMode::WithDocs,
            u => {
                return Err(format!(
                    "Unknown introspect mode '{u}', supported: \"disabled\" or \"\", \"no_docs\" and \"with_docs\""
                ));
            }
        };
        let introspect_compression =
            IntrospectCompression::parse(&args.ext.introspect_compression)?;
        let global_paths = GlobalPaths::parse(&args.ext.global_paths)?;
        let medium = if args.ext.medium.is_empty() {
            None
        } else {
            Some(
                syn::parse_str::<syn::Path>(&args.ext.medium)
                    .map_err(|e| format!("failed to parse medium type path: {e}"))?,
            )
        };
        let ts = gen_server(
            &api_bundle,
            GenServerConfigRaw {
                no_alloc: args.ext.no_alloc,
                use_async: args.ext.use_async,
                handler_model,
                receiver_model,
                method_model,
                property_model,
                const_model,
                server_struct_path: context_ident()?,
                introspect_mode,
                introspect_compression,
                multi_req: args.ext.multi_req,
                medium: medium.clone(),
                omit: args.ext.omit.clone(),
                not_observed: args.ext.not_observed.clone(),
                observe_batch: (args.ext.observe_batch != 0).then_some(args.ext.observe_batch),
                observe_outbox: (args.ext.observe_outbox != 0).then_some(args.ext.observe_outbox),
                observe_elements: (args.ext.observe_elements != 0)
                    .then_some(args.ext.observe_elements),
                staged_elements: (args.ext.staged_elements != 0)
                    .then_some(args.ext.staged_elements),
                hold_elements: (args.ext.hold_elements != 0).then_some(args.ext.hold_elements),
                holds: args.ext.holds.unwrap_or(true),
                lock: args.ext.lock,
                observe_cells: args
                    .ext
                    .observe_cells
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
                observe_samples: args.ext.observe_samples.unwrap_or(true),
                crate_paths: crate_paths.clone(),
                global_paths,
                async_valid_indices: serve_trait.is_some(),
                keys_stream_handlers: serve_trait.is_some(),
                observe_watches: serve_trait.is_some(),
                positioned_stream_handlers: serve_trait.is_some(),
                chorus,
            },
        );
        codegen_ts.append_all(ts);
        if let Some(trait_path) = &serve_trait {
            codegen_ts.append_all(gen_serve_trait(
                &api_bundle,
                &crate_paths,
                &ServeTraitConfig {
                    trait_path,
                    server: &context_ident()?,
                    medium: medium.as_ref(),
                    full_gid: quote! { #dep_name :: #(#modules ::)* #full_gid_const },
                },
            ));
        }
    }

    // generate client code if requested
    if !args.ext.client.is_empty() {
        let client = args.ext.client.split(&['+', ' ']).collect::<Vec<_>>();
        let model = match client[0] {
            "std_client" => ClientModel::StdFullClient,
            "trait_client" => ClientModel::StdTraitClient,
            "sub_level" => ClientModel::StdSubLevelClient,
            "bus_client" => ClientModel::StdBusClient,
            "embedded_bus" if args.ext.use_async => ClientModel::EmbeddedBus,
            "embedded_bus" => {
                return Err("client = \"embedded_bus\" is async, it needs use_async = true".into());
            }
            "requests" => ClientModel::Requests,
            "embedded" if args.ext.use_async => ClientModel::EmbeddedAsync,
            "embedded" => ClientModel::EmbeddedBlocking,
            _ => {
                return Err(format!(
                    "client must be std_client, trait_client, sub_level, bus_client, embedded_bus, requests or embedded, got: '{}'",
                    args.ext.client
                ));
            }
        };
        let ts = gen_client(
            &api_bundle,
            GenClientConfigRaw {
                model,
                client_struct_path: match model {
                    ClientModel::Requests => None,
                    _ => Some(context_ident()?),
                },
                crate_paths: crate_paths.clone(),
                shared_sub_levels: args.ext.sub_levels.clone(),
                slot_len: args.ext.slot_len.map(|slot_len| slot_len.0),
            },
        );
        codegen_ts.append_all(ts);
        if !args.ext.impl_local_trait.is_empty() {
            if model == ClientModel::Requests {
                return Err(
                    "impl_local_trait needs a client to implement it on, client = \"requests\" has none".into(),
                );
            }
            if matches!(model, ClientModel::StdBusClient | ClientModel::EmbeddedBus) {
                return Err(
                    "impl_local_trait: a call of a local trait has one answer, a bus client gets one per node".into(),
                );
            }
            if matches!(
                model,
                ClientModel::EmbeddedBlocking | ClientModel::EmbeddedAsync
            ) {
                return Err(
                    "impl_local_trait: a local trait is of the std client, client = \"embedded\" has none"
                        .into(),
                );
            }
            let trait_path = syn::parse_str::<syn::Path>(&args.ext.impl_local_trait)
                .map_err(|e| format!("impl_local_trait must be a trait path: {e}"))?;
            codegen_ts.append_all(gen_local_trait_client_impl(
                &api_bundle,
                &crate_paths,
                &trait_path,
                &context_ident()?,
                local_trait_send,
            ));
        }
    } else if args.ext.slot_len.is_some() {
        return Err("slot_len is of a generated client: add client = \"requests\"".into());
    } else if !args.ext.sub_levels.is_empty() {
        return Err(
            "sub_levels name shared clients for a generated client: add client = \"std_client\""
                .into(),
        );
    } else if !args.ext.impl_local_trait.is_empty() {
        return Err(
            "impl_local_trait is implemented on the generated client: add client = \"std_client\""
                .into(),
        );
    }

    // save debug output to file if requested
    if !args.ext.debug_to_file.is_empty() {
        let path = manifest_dir.join(&args.ext.debug_to_file);
        if let Some(p) = path.parent()
            && !p.exists()
        {
            _ = std::fs::create_dir_all(p);
        }
        match File::create(&path) {
            Ok(mut f) => {
                let ts_formatted = crate::util::format_rust(format!("{codegen_ts}"));
                f.write_all(ts_formatted.as_bytes())
                    .map_err(|e| e.to_string())?;
            }
            Err(e) => {
                eprintln!("Debug file create failed: {path:?} {:?}", e);
            }
        }
    }

    Ok(codegen_ts)
}

/// The model of the bus API `robot_bus_api::Robot` names (CBUS-3).
fn load_bus(
    path: &syn::Path,
) -> Result<wire_weaver_core::internal::ww_self::ApiBundleOwned, String> {
    let mut segments = path.segments.iter().map(|s| s.ident.to_string());
    let crate_name = segments.next().unwrap_or_default();
    let root = segments.collect::<Vec<_>>().join("::");
    let (bundle, _) =
        load_dep_with_paths(crate_name, Some(root)).map_err(|e| format!("chorus: {e:?}"))?;
    Ok(bundle)
}
