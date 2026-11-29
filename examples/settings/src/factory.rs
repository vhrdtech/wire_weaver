//! The factory group of the settings example: [FactorySettings] under [Key::FACTORY], written once by a production
//! station and kept by a factory reset of the user settings ([Device::factory_reset](crate::Device::factory_reset)).

use embedded_storage_async::nor_flash::NorFlash;
use settings_api::FactorySettings;
use ww_settings::{Debounce, Error, Key, LoadReport, Persisted, Settings, Store};

/// Largest record of [FactorySettings]: its header and every field set, with a full serial number.
pub const FACTORY_RECORD_MAX: usize = 64;

// --8<-- [start:production]
/// What a production station does once per board, through a debug API: write the factory group, and know that it
/// is in flash before it says so.
pub async fn write_factory<S: NorFlash, const B: usize, const K: usize>(
    store: &mut Store<S, B, K>,
    data: FactorySettings,
) -> Result<Persisted, Error<S::Error>> {
    let mut factory: Settings<FactorySettings, FACTORY_RECORD_MAX> =
        Settings::new(Key::FACTORY, Debounce::default());
    factory.load(store).await?;
    factory.set(0, |f| *f = data);
    factory.persist(store).await
}
// --8<-- [end:production]

/// The factory group as a device reads it at boot, with what the load found.
pub async fn read_factory<S: NorFlash, const B: usize, const K: usize>(
    store: &mut Store<S, B, K>,
) -> Result<(FactorySettings, LoadReport), Error<S::Error>> {
    let mut factory: Settings<FactorySettings, FACTORY_RECORD_MAX> =
        Settings::new(Key::FACTORY, Debounce::default());
    let report = factory.load(store).await?;
    Ok((factory.get().clone(), report))
}
