//! Observing the plant's properties by path (CLT-111): `PlantByPath` of a [LocalPlant] in this process and the client
//! of a served one give the same values, and no hook that refuses a read lets them be observed.

use crate::levels::LocalPlant;
use crate::levels_tests::{Recorder, api_model, served_plant};
use futures_lite::StreamExt;
use serve_trait_levels_api::{Level, PlantByPath};
use std::sync::Arc;
use wire_weaver::CallContext;
use wire_weaver::authorize::{Access, Authorized, Denied, Resource, Verdict, from_fn};
use wire_weaver::by_path::{ByPath, PathOp, observable};
use wire_weaver::call::{ErrorKind, ItemStream};
use wire_weaver::observe::{
    Observation, ObserveMode, ObserveProperty, ObserveRefusal, ObserveRefused, Observed,
};
use wire_weaver::shrink_wrap::SerializeShrinkWrapOwned;
use ww_si::Micros;

// resource indices of the plant: `desk.lamp` and `unit[].level`
fn index(level: &[u32], ident: &str) -> u32 {
    let api = api_model();
    let found = observable(&api, level).expect("a level");
    let property = found.iter().find(|p| p.ident == ident);
    property.unwrap_or_else(|| panic!("no {ident}")).index
}

fn root(ident: &str) -> u32 {
    let api = api_model();
    let item = api.root.items.iter().find(|item| item.ident == ident);
    item.unwrap_or_else(|| panic!("no {ident}")).id.0
}

const CHANGES: ObserveMode = ObserveMode::OnChange {
    min: Micros::new(0),
};

fn changes(index: u32) -> ObserveProperty {
    ObserveProperty {
        index,
        mode: CHANGES,
    }
}

async fn observe(
    plant: &dyn ByPath,
    level: &[u32],
    properties: Vec<ObserveProperty>,
) -> Result<Observation, wire_weaver::call::Error> {
    let op = PathOp::Observe(properties);
    let answer = plant.request(&CallContext::local(), level, op).await?;
    answer.into_observation()
}

async fn next_value(updates: &mut ItemStream<Observed>, of: u32) -> Vec<u8> {
    match updates.next().await {
        Some(Ok(Observed::Value { index, value, .. })) if index == of => value,
        other => panic!("{other:?}"),
    }
}

fn bytes(level: u32) -> Vec<u8> {
    Level(level).to_ww_bytes_owned().unwrap()
}

/// The value now, then each change, of a nested level's property and of one in an element of an array.
async fn observes(plant: &dyn ByPath) {
    let cx = &CallContext::local();
    for level in [vec![root("desk")], vec![root("unit"), 1]] {
        let ident = if level.len() == 1 { "lamp" } else { "level" };
        let property = index(&level, ident);
        let samples = ObserveProperty {
            index: property,
            mode: ObserveMode::Samples {
                every: Micros::new(0),
                max_age: Micros::new(0),
            },
        };
        let refused = observe(plant, &level, vec![samples]).await.unwrap();
        let reason = ObserveRefusal::ModeNotSupported;
        let refusal = ObserveRefused {
            index: property,
            reason,
        };
        assert_eq!(refused.refused, [refusal]);
        let mut nothing = refused.updates;
        assert!(nothing.next().await.is_none(), "nothing was granted");

        let asked = vec![changes(property), changes(99), changes(property)];
        let got = observe(plant, &level, asked).await.unwrap();
        // the served one's device has a shortest time between values of its own
        assert_eq!(got.granted.len(), 1);
        assert_eq!(got.granted[0].index, property);
        let reasons: Vec<_> = got.refused.iter().map(|r| (r.index, r.reason)).collect();
        assert_eq!(
            reasons,
            [
                (99, ObserveRefusal::NoSuchIndex),
                (property, ObserveRefusal::Duplicate)
            ]
        );
        let mut updates = got.updates;
        assert_eq!(next_value(&mut updates, property).await, bytes(0));
        let path = [level.as_slice(), &[property]].concat();
        for n in [4, 9] {
            let write = PathOp::Write(bytes(n));
            plant.request(cx, &path, write).await.unwrap();
            assert_eq!(next_value(&mut updates, property).await, bytes(n));
        }
    }
}

/// What the book shows: the properties of a level from the model, one observed on change.
#[tokio::test]
async fn a_level_is_observed_from_its_model() {
    let api = api_model();
    let plant = PlantByPath::new(LocalPlant::default()).with_api(api.clone());
    let (cx, desk) = (&CallContext::local(), [root("desk")]);
    // --8<-- [start:observe]
    let properties = observable(&api, &desk).expect("the desk's level");
    let on_change = ObserveMode::OnChange {
        min: Micros::new(1_000),
    };
    let asked = properties.iter().map(|property| ObserveProperty {
        index: property.index,
        mode: on_change,
    });
    let op = PathOp::Observe(asked.collect());
    let answer = plant.request(cx, &desk, op).await.unwrap();
    let mut observation = answer.into_observation().unwrap();
    let first = observation.updates.next().await.unwrap().unwrap();
    let Observed::Value { index, value, .. } = first else {
        panic!("a value comes first: {first:?}");
    };
    // --8<-- [end:observe]
    assert_eq!((index, value), (properties[0].index, bytes(0)));
}

#[tokio::test]
async fn a_local_plant_is_observed_by_path() {
    observes(&PlantByPath::new(LocalPlant::default()).with_api(api_model())).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_served_plant_is_observed_by_path() {
    let (client, _plant, _stop) = served_plant("serve_trait/observe_path", |server| server).await;
    observes(&client.cmd).await;
}

/// Only the model tells what can be observed; a method listed in a request is refused, as is a level that isn't there.
#[tokio::test]
async fn only_properties_with_observe_are_observed() {
    let api = api_model();
    let desk = [root("desk")];
    assert_eq!(observable(&api, &desk).unwrap().len(), 1);
    assert!(observable(&api, &[root("unit")]).is_none(), "no element");
    assert!(observable(&api, &[99]).is_none());
    let plant = PlantByPath::new(LocalPlant::default()).with_api(api.clone());
    let level = wire_weaver::by_path::level_at(&api, &desk).unwrap();
    let ping = level
        .items
        .iter()
        .find(|item| item.ident == "ping")
        .unwrap();
    let got = observe(&plant, &desk, vec![changes(ping.id.0)])
        .await
        .unwrap();
    assert_eq!(got.refused[0].reason, ObserveRefusal::NotObservable);
    assert!(got.granted.is_empty());
}

/// A policy that allows observing a level but refuses reading the lamp.
fn no_reads(_: &CallContext, resource: &Resource<'_>) -> Verdict {
    match resource.access {
        Access::Read => Verdict::Deny(Denied::because("not to be read")),
        _ => Verdict::Allow,
    }
}

/// A refused read refuses observing: through `Authorized` in this process and by a server's hook.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_read_is_not_observed() {
    let desk = [root("desk")];
    let lamp = index(&desk, "lamp");
    let local = PlantByPath::new(Authorized::new(LocalPlant::default(), from_fn(no_reads)));
    let (client, _plant, _stop) = served_plant("serve_trait/observe_refused", |server| {
        server.authorize(from_fn(no_reads), Some(api_model()))
    })
    .await;
    let plants: [&dyn ByPath; 2] = [&local, &client.cmd];
    for plant in plants {
        let denied = observe(plant, &desk, vec![changes(lamp)]).await;
        let denied = denied.expect_err("a refused read");
        assert_eq!(denied.kind(), ErrorKind::Denied);
        assert_eq!(denied.deny_reason(), Some("not to be read"));
    }
}

/// What a hook is asked for an observe: the level, then the read of the property, the same locally and on a server.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hook_sees_the_read_of_what_is_observed() {
    let desk = [root("desk")];
    let lamp = index(&desk, "lamp");
    let here = Arc::new(Recorder::default());
    let local = PlantByPath::new(Authorized::new(LocalPlant::default(), here.clone()));
    let there = Arc::new(Recorder::default());
    let hook = there.clone();
    let (client, _plant, _stop) = served_plant("serve_trait/observe_asked", move |server| {
        server.authorize(hook, Some(api_model()))
    })
    .await;
    let plants: [(&dyn ByPath, &Recorder); 2] = [(&local, &here), (&client.cmd, &there)];
    for (plant, hook) in plants {
        hook.0.lock().unwrap().clear();
        let _observation = observe(plant, &desk, vec![changes(lamp)]).await.unwrap();
        let asked: Vec<_> = hook
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|a| (a.0, a.1.clone()))
            .collect();
        assert_eq!(
            asked,
            [
                (Access::Observe, desk.to_vec()),
                (Access::Read, vec![desk[0], lamp])
            ]
        );
    }
}
