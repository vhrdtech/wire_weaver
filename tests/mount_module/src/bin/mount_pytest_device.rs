//! `mount_pytest_device PATH`: serves the TV with a hub slot (SRV-81) on the local socket at PATH until it is killed,
//! for the tests of the Python module (TOOL-49), and says `listening` once a program can connect.
//!
//! Each line on its stdin changes the slot, answered `done` once the next request finds it so:
//!
//! - `load hub`, `load tv`, `load settings`, `load rig`: that module, in place of the one there;
//! - `overtake settings`: that module once the next call, read or write arrives, before it runs;
//! - `unload`: an empty slot;
//! - `tick N`: the loaded hub sends N on its open stream.

use std::io::{BufRead, Error, Write};
use std::sync::{Arc, Mutex, MutexGuard};

use mount_module::modules::{HubControl, HubModule, Loaded, SettingsTable, TvModule};
use mount_module::rig::RigModule;
use mount_module::tv::{Control, start_ipc};
use wire_weaver::prelude::DeserializeShrinkWrapOwned;
use ww_device::mount::ModelModule;
use ww_self::ApiBundleOwned;

fn locked<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared
        .lock()
        .expect("the device panicked holding the lock: the test sees it gone")
}

fn settings() -> Result<Loaded, Error> {
    let model = ApiBundleOwned::from_ww_bytes_owned(&mount_model_api::SETTINGS_BUNDLE)
        .map_err(|e| Error::other(format!("the template: {e:?}")))?;
    let module = ModelModule::new(model, SettingsTable::default())
        .map_err(|e| Error::other(format!("the template's module: {e:?}")))?;
    Ok(Loaded::Model(Box::new(module)))
}

fn main() -> std::io::Result<()> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or_else(|| Error::other("usage: mount_pytest_device PATH"))?;
    let control = Arc::new(Mutex::new(Control::default()));
    let hub = Arc::new(Mutex::new(HubControl::default()));
    let _device = start_ipc(path.as_ref(), control.clone());
    let mut out = std::io::stdout();
    writeln!(out, "listening")?;
    out.flush()?;
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let next = match line.as_str() {
            "load hub" => Some(Some(Loaded::Hub(HubModule::new(hub.clone())))),
            "load tv" => Some(Some(Loaded::Tv(Box::new(TvModule::linked())))),
            "load settings" => Some(Some(settings()?)),
            "load rig" => Some(Some(Loaded::Rig(RigModule::default()))),
            "overtake settings" => {
                locked(&control).overtake = Some(settings()?);
                None
            }
            "unload" => Some(None),
            other => {
                let tick = other.strip_prefix("tick ").and_then(|n| n.parse().ok());
                let tick = tick.ok_or_else(|| Error::other(format!("no command {other:?}")))?;
                locked(&hub).ticks.push(tick);
                None
            }
        };
        if next.is_some() {
            locked(&control).next = next;
            // the device takes it in the turn that applies it, and answers requests between its turns
            while locked(&control).next.is_some() {
                std::thread::yield_now();
            }
        }
        writeln!(out, "done")?;
        out.flush()?;
    }
    Ok(())
}
