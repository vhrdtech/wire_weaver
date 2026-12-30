//! A model built at run time served at the hub slot (SRV-92): `mount_model_api`'s bundle with a property renamed
//! and documented anew, its values in a table of the test's.

use std::sync::{Arc, Mutex};

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver_client::DynResource;
use wire_weaver_client::Error;
use wire_weaver_client::ww_numeric::NumericValue;
use wire_weaver_client::ww_self::{
    ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, FieldsValueOwned, Multiplicity, ValueOwned,
};
use ww_client_server::{ErrorKindOwned, RequestKindOwned};
use ww_device::mount::{ModelError, ModelModule, Module};

use super::{API, HUB, connect, hash_of, kind_of, raw};
use crate::modules::{Loaded, Settings, SettingsTable};
use crate::tv::{Control, start};

// the template's ids: `duty` 0, `run_time` 1, `start` 2
const DUTY: u32 = 0;
const RUN_TIME: u32 = 1;
const START: u32 = 2;

// --8<-- [start:built]
/// The template's model with `duty` renamed `duty_limit` and given a doc of its own: what a host builds from a
/// plugin's settings table.
fn built() -> ApiBundleOwned {
    let mut model = ApiBundleOwned::from_ww_bytes_owned(&mount_model_api::SETTINGS_BUNDLE)
        .expect("the template decodes");
    let duty = &mut model.root.items[DUTY as usize];
    duty.ident = "duty_limit".into();
    duty.docs = vec!["Duty cycle the solver may use.".into()];
    model
}

pub(super) fn module() -> (ModelModule<SettingsTable>, Arc<Mutex<Settings>>) {
    let table = SettingsTable::default();
    let settings = table.0.clone();
    (
        ModelModule::new(built(), table).expect("a model of properties"),
        settings,
    )
}
// --8<-- [end:built]

/// The model's presence names its hash, a view learns the renamed property with its new doc through the slot, and
/// a dynamic client reads and writes through the table.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_built_at_run_time_serves_the_slot() {
    let control = Arc::new(Mutex::new(Control::default()));
    let device = start("mount_module/model", control.clone());
    let tv = connect(&device).await;
    let (module, settings) = module();
    let module = Loaded::Model(Box::new(module));
    let api = super::reload::tag_of(&module);
    let hash = ww_self::hash::api_hash(Module::model(&module));
    control.lock().unwrap().next = Some(Some(module));

    let view = tv.hub().unwrap().view().await.unwrap();
    let mut status = view.status();
    let up = status
        .wait_for(|p| hash_of(p).is_some())
        .await
        .unwrap()
        .clone();
    assert_eq!(hash_of(&up), Some(hash.to_vec()));

    let vcmd = view.commander();
    assert_eq!(
        vcmd.device_api_info().user_api_version.crate_id,
        "mount_model_api"
    );
    let learned = vcmd
        .device_introspect()
        .expect("learned through the slot")
        .api_bundle
        .clone();
    let duty = &learned.root.items[DUTY as usize];
    assert_eq!(duty.ident, "duty_limit");
    assert_eq!(duty.docs, ["Duty cycle the solver may use."]);

    let root = DynResource::root(learned);
    let limit = root.child("duty_limit").unwrap();
    // a `Fixed` is a struct of its raw value
    let mut written = limit.read(vcmd).await.unwrap();
    let ValueOwned::Struct {
        fields: FieldsValueOwned::Named(fields),
    } = &mut written
    else {
        panic!("a Fixed: {written:?}");
    };
    assert_eq!(fields[0].1, ValueOwned::Numeric(NumericValue::U8(0)));
    fields[0].1 = ValueOwned::Numeric(NumericValue::U8(42));
    limit.write(vcmd, &written).await.unwrap();
    assert_eq!(settings.lock().unwrap().duty, 42);
    assert_eq!(limit.read(vcmd).await.unwrap(), written);

    settings.lock().unwrap().run_time = 1234;
    let run_time = root.child("run_time").unwrap().read(vcmd).await.unwrap();
    assert!(format!("{run_time:?}").contains("1234"), "{run_time:?}");
    root.child("start")
        .unwrap()
        .write(vcmd, &ValueOwned::Bool(true))
        .await
        .unwrap();
    assert_eq!(settings.lock().unwrap().starts, 1);

    // what a generated server answers: no such id, the wrong access, the table's refusal
    let cmd = tv.cmd.clone();
    let read = || RequestKindOwned::Read.in_mount(api);
    let missing = raw(&cmd, &[HUB, API, 9], read()).await;
    assert!(matches!(kind_of(missing), Some(ErrorKindOwned::BadPath)));
    let wo = raw(&cmd, &[HUB, API, START], read()).await;
    assert!(matches!(
        kind_of(wo),
        Some(ErrorKindOwned::OperationNotSupported)
    ));
    let ro = RequestKindOwned::Write {
        data: TailBytesOwned(vec![0, 0]),
    }
    .in_mount(api);
    let ro = raw(&cmd, &[HUB, API, RUN_TIME], ro).await;
    assert!(matches!(
        kind_of(ro),
        Some(ErrorKindOwned::OperationNotSupported)
    ));
    settings.lock().unwrap().busy = true;
    let busy = limit.read(vcmd).await;
    assert!(
        matches!(
            &busy,
            Err(Error::Common(c))
                if *c.common() == wire_weaver::ww_api::ww_error::CommonErrorOwned::Busy
        ),
        "{busy:?}"
    );
    assert_eq!(control.lock().unwrap().counters, Default::default());
}

/// A model whose root holds a method is refused, the error naming it.
#[test]
fn a_model_with_a_method_is_refused() {
    let mut model = built();
    let mut go: ApiItemOwned = model.root.items[START as usize].clone();
    go.id = UNib32(3);
    go.ident = "go".into();
    go.multiplicity = Multiplicity::Flat;
    go.kind = ApiItemKindOwned::Method {
        args: vec![],
        return_ty: None,
        errors: None,
    };
    model.root.items.push(go);
    let refused = ModelModule::new(model, SettingsTable::default()).err();
    assert_eq!(
        refused,
        Some(ModelError::NotAProperty {
            item: "go".into(),
            kind: "method"
        })
    );
}
