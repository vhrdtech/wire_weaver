//! `Settings` on a `Store`: load, set, write-on-change, debounce, reset, and records written by an older or a
//! newer version of the struct read and written back without losing anything.

use embassy_futures::block_on;
use shrink_wrap::prelude::*;
use ww_settings::fake_flash::FakeFlash;
use ww_settings::record::Record;
use ww_settings::{
    Debounce, Error, Key, Persisted, Settings, SettingsGroup, Slot, Store, Version, WireLineError,
    WireVersion,
};

type G0 = FakeFlash<8, 2048>;
const BASE: u32 = 0x0807_8000;
const RANGE: core::ops::Range<u32> = BASE..BASE + 4 * 2048;

#[derive_shrink_wrap(borrowed, derive(Debug, PartialEq, Clone, Copy), ww_repr = u4)]
pub enum ButtonAction {
    Toggle,
    Cycle,
    Nothing,
}

#[derive(ww_settings::Settings, Clone, Debug, PartialEq)]
pub struct User {
    #[setting(slot = 0, default = 100)]
    pub window_ms: u16,
    #[setting(slot = 1, default = false)]
    pub vbus_at_boot: bool,
    #[setting(slot = 2, default = ButtonAction::Toggle)]
    pub button: ButtonAction,
}

fn store(flash: G0) -> Store<G0, 256> {
    Store::new(flash, RANGE).unwrap()
}

#[test]
fn defaults_when_nothing_stored() {
    block_on(async {
        let mut st = store(G0::new(BASE, 4));
        let mut s: Settings<User, 64> = Settings::new(Key::USER, Debounce::default());
        let report = s.load(&mut st).await.unwrap();
        assert!(!report.found);
        assert_eq!(*s.get(), User::default());
        assert_eq!(s.get().window_ms, 100);
        // nothing changed: nothing to write
        assert!(!s.is_dirty());
        assert_eq!(s.persist(&mut st).await.unwrap(), Persisted::Unchanged);
        assert_eq!(st.flash().stats().word_writes, 0);
    });
}

#[test]
fn set_persist_reload() {
    block_on(async {
        let mut st = store(G0::new(BASE, 4));
        let mut s: Settings<User, 64> = Settings::new(Key::USER, Debounce::default());
        s.load(&mut st).await.unwrap();
        assert!(s.set(0, |u| u.button = ButtonAction::Cycle));
        assert!(
            !s.set(1, |u| u.button = ButtonAction::Cycle),
            "same value is no change"
        );
        assert!(
            matches!(s.persist(&mut st).await.unwrap(), Persisted::Written(st) if st.fields == 1)
        );
        // only the field that isn't at its default is stored
        let rec = Record::parse(s.stored_record()).unwrap();
        let slots: Vec<u32> = rec.blobs().map(|b| b.unwrap().0).collect();
        assert_eq!(slots, [2]);
        // a reboot
        let flash = st.into_flash();
        let mut st = store(G0::from_image(BASE, flash.image()));
        let mut s: Settings<User, 64> = Settings::new(Key::USER, Debounce::default());
        let report = s.load(&mut st).await.unwrap();
        assert!(report.found);
        assert_eq!(report.stats.fields, 1);
        assert_eq!(s.get().button, ButtonAction::Cycle);
        assert_eq!(s.get().window_ms, 100);
    });
}

#[test]
fn write_on_change_only() {
    block_on(async {
        let mut st = store(G0::new(BASE, 4));
        let mut s: Settings<User, 64> = Settings::new(Key::USER, Debounce::default());
        s.load(&mut st).await.unwrap();
        s.set(0, |u| u.window_ms = 250);
        s.persist(&mut st).await.unwrap();
        let writes = st.flash().stats().word_writes;
        // changed and changed back before it was written: the record is the same, nothing written
        s.set(1, |u| u.window_ms = 300);
        s.set(2, |u| u.window_ms = 250);
        assert!(s.is_dirty());
        assert_eq!(s.persist(&mut st).await.unwrap(), Persisted::Unchanged);
        assert!(!s.is_dirty());
        assert_eq!(st.flash().stats().word_writes, writes);
        // back to the default: an empty record is written
        s.set(3, |u| u.window_ms = 100);
        assert!(
            matches!(s.persist(&mut st).await.unwrap(), Persisted::Written(st) if st.fields == 0)
        );
        assert_eq!(s.stored_record().len(), 4);
    });
}

#[test]
fn debounce() {
    block_on(async {
        let mut st = store(G0::new(BASE, 4));
        let deb = Debounce {
            quiet_ms: 1000,
            max_ms: 5000,
        };
        let mut s: Settings<User, 64> = Settings::new(Key::USER, deb);
        s.load(&mut st).await.unwrap();
        assert_eq!(s.due_at(), None);
        s.set(10_000, |u| u.window_ms = 1);
        assert_eq!(s.due_at(), Some(11_000));
        assert_eq!(s.persist_if_due(&mut st, 10_999).await.unwrap(), None);
        // a slider moved every 500 ms: written once max_ms passed since the first change
        for i in 1..20u16 {
            s.set(10_000 + i as u64 * 500, |u| u.window_ms = 1 + i);
        }
        assert_eq!(s.due_at(), Some(15_000));
        assert!(s.persist_if_due(&mut st, 15_000).await.unwrap().is_some());
        assert_eq!(s.due_at(), None);
    });
}

#[test]
fn keys_are_independent_and_reset_keeps_factory() {
    #[derive(ww_settings::Settings, Clone, Debug, PartialEq)]
    pub struct Factory {
        #[setting(slot = 0, default = 0)]
        pub offset_uv: i32,
    }
    block_on(async {
        let mut st = store(G0::new(BASE, 4));
        let mut user: Settings<User, 64> = Settings::new(Key::USER, Debounce::default());
        let mut fac: Settings<Factory, 64> = Settings::new(Key::FACTORY, Debounce::default());
        user.load(&mut st).await.unwrap();
        fac.load(&mut st).await.unwrap();
        user.set(0, |u| u.vbus_at_boot = true);
        fac.set(0, |f| f.offset_uv = -1234);
        user.persist(&mut st).await.unwrap();
        fac.persist(&mut st).await.unwrap();
        user.reset_to_defaults(1);
        assert!(matches!(
            user.persist(&mut st).await.unwrap(),
            Persisted::Written(_)
        ));
        let flash = st.into_flash();
        let mut st = store(G0::from_image(BASE, flash.image()));
        user.load(&mut st).await.unwrap();
        fac.load(&mut st).await.unwrap();
        assert_eq!(*user.get(), User::default());
        assert_eq!(fac.get().offset_uv, -1234);
    });
}

/// The derive states the crate's name, version and the wire version its `Cargo.toml` declares (EVO-99).
#[test]
fn the_derive_states_the_declared_wire_version() {
    assert_eq!(User::CRATE, "ww_settings");
    assert_eq!(User::VERSION, Version::parse(env!("CARGO_PKG_VERSION")));
    assert_eq!(User::WIRE, Some(WireVersion::new(1, 0)));
}

/// [User] as the derive makes it in a crate `design_api` 0.3.0 on `$wire`.
macro_rules! user_on {
    ($name:ident, $wire:expr) => {
        #[derive(Clone, Debug, PartialEq)]
        struct $name(User);

        impl SettingsGroup for $name {
            const CRATE: &'static str = "design_api";
            const VERSION: Version = Version::new(0, 3, 0);
            const WIRE: Option<WireVersion> = $wire;
            const SLOTS: &'static [Slot] = User::SLOTS;
            const RETIRED: &'static [u32] = User::RETIRED;

            fn defaults() -> Self {
                $name(User::defaults())
            }
            fn is_set(&self, slot: u32) -> bool {
                self.0.is_set(slot)
            }
            fn write_slot<'b>(
                &self,
                slot: u32,
                buf: &'b mut [u8],
            ) -> Result<&'b [u8], shrink_wrap::Error> {
                self.0.write_slot(slot, buf)
            }
            fn read_slot(&mut self, slot: u32, bytes: &[u8]) -> Result<(), shrink_wrap::Error> {
                self.0.read_slot(slot, bytes)
            }
            fn slot_eq(&self, slot: u32, bytes: &[u8]) -> bool {
                self.0.slot_eq(slot, bytes)
            }
            fn slot_decodes(slot: u32, bytes: &[u8]) -> bool {
                User::slot_decodes(slot, bytes)
            }
            fn reset_slot(&mut self, slot: u32) {
                self.0.reset_slot(slot)
            }
        }
    };
}

user_on!(DesignLine, Some(WireVersion::new(0, 3)));
user_on!(NoWire, None);

/// The error for `design_api` 0.3.0 on `wire`, and its text.
fn refused(wire: Option<WireVersion>) -> (WireLineError, String) {
    let stated = wire.map_or("with no wire version stated".to_owned(), |w| {
        format!("on wire {w}")
    });
    let error = WireLineError {
        krate: "design_api",
        version: Version::new(0, 3, 0),
        wire,
    };
    let text = format!(
        "settings of crate design_api 0.3.0 {stated}: a stored type comes from a crate on wire w1.0 or later \
         (WireWeaver's rule for stored types)"
    );
    (error, text)
}

/// `persist` of a group whose crate is on `w0` or declares no wire version fails with the crate and its wire
/// version, and writes nothing (EVO-99).
#[test]
fn a_group_on_the_design_line_is_never_stored() {
    /// The error of a `persist` after a change, and the words written.
    async fn persist<G: SettingsGroup>(set: impl FnOnce(&mut G)) -> (WireLineError, u64) {
        let mut st = store(G0::new(BASE, 4));
        let mut s: Settings<G, 64> = Settings::new(Key::USER, Debounce::default());
        assert!(s.set(0, set));
        let Err(Error::WireLine(error)) = s.persist(&mut st).await else {
            panic!("a group not on w1.0 or later is not stored");
        };
        assert!(s.is_dirty(), "the change is kept in RAM");
        (error, st.flash().stats().word_writes)
    }
    block_on(async {
        let cases = [
            (
                persist::<DesignLine>(|u| u.0.vbus_at_boot = true).await,
                Some(WireVersion::new(0, 3)),
            ),
            (persist::<NoWire>(|u| u.0.vbus_at_boot = true).await, None),
        ];
        for ((error, writes), wire) in cases {
            let (expected, text) = refused(wire);
            assert_eq!(error, expected);
            assert_eq!(error.to_string(), text);
            let wire = wire.map_or("None".to_owned(), |w| w.to_string());
            assert_eq!(
                format!("{error:?}"),
                format!("WireLineError(design_api 0.3.0 {wire})")
            );
            assert_eq!(writes, 0, "nothing is written");
        }
    });
}

/// `load` of a group whose crate is on `w0` or declares no wire version fails before it reads the record a build
/// on `w1.0` stored under the same key, and leaves every field at its default (EVO-99).
#[test]
fn a_group_on_the_design_line_is_never_loaded() {
    block_on(async {
        let mut st = store(G0::new(BASE, 4));
        let mut user: Settings<User, 64> = Settings::new(Key::USER, Debounce::default());
        user.load(&mut st).await.unwrap();
        user.set(0, |u| u.window_ms = 250);
        user.persist(&mut st).await.unwrap();

        let mut design: Settings<DesignLine, 64> = Settings::new(Key::USER, Debounce::default());
        let Err(Error::WireLine(error)) = design.load(&mut st).await else {
            panic!("a group on w0 is not loaded");
        };
        assert_eq!(error, refused(Some(WireVersion::new(0, 3))).0);
        assert_eq!(design.get().0, User::default());
        assert!(design.stored_record().is_empty(), "the record is not read");

        let mut none: Settings<NoWire, 64> = Settings::new(Key::USER, Debounce::default());
        let Err(Error::WireLine(error)) = none.load(&mut st).await else {
            panic!("a group without a wire version is not loaded");
        };
        assert_eq!(error, refused(None).0);
        assert_eq!(none.get().0, User::default());
    });
}

#[test]
fn many_writes_wrap_around_the_pages() {
    block_on(async {
        let mut st = store(G0::new(BASE, 4));
        let mut s: Settings<User, 64> = Settings::new(Key::USER, Debounce::default());
        s.load(&mut st).await.unwrap();
        for i in 0..2000u16 {
            s.set(i as u64, |u| u.window_ms = i);
            s.persist(&mut st).await.unwrap();
        }
        let stats = st.flash().stats();
        let flash = st.into_flash();
        let mut st = store(G0::from_image(BASE, flash.image()));
        s.load(&mut st).await.unwrap();
        assert_eq!(s.get().window_ms, 1999);
        // 2000 records of 3 words: 2032 / 24 = 84 per page, so about 24 page erases
        assert!(
            stats.page_erases >= 20 && stats.page_erases <= 30,
            "{stats:?}"
        );
    });
}

mod evolution {
    use super::*;

    #[derive_shrink_wrap(borrowed, derive(Debug, PartialEq, Clone))]
    pub struct LimitsV1 {
        pub max_ma: u16,
    }

    /// LimitsV1 with a field appended
    #[derive_shrink_wrap(borrowed, derive(Debug, PartialEq, Clone))]
    pub struct LimitsV2 {
        pub max_ma: u16,
        #[default = 0]
        pub max_mv: u16,
    }

    #[derive(ww_settings::Settings, Clone, Debug, PartialEq)]
    pub struct V1 {
        #[setting(slot = 0, default = 100)]
        pub window_ms: u16,
        #[setting(slot = 1, default = false)]
        pub old_flag: bool,
        #[setting(slot = 3, default = LimitsV1 { max_ma: 500 })]
        pub limits: LimitsV1,
    }

    /// V1 with `old_flag` removed, a field in the gap at slot 2, `limits` evolved, a field appended.
    #[derive(ww_settings::Settings, Clone, Debug, PartialEq)]
    #[settings(retired(1))]
    pub struct V2 {
        #[setting(slot = 0, default = 100)]
        pub window_ms: u16,
        #[setting(slot = 2, default = 7)]
        pub gap_field: u32,
        #[setting(slot = 3, default = LimitsV2 { max_ma: 500, max_mv: 0 })]
        pub limits: LimitsV2,
        #[setting(slot = 4, default = [0; 3])]
        pub levels: [u8; 3],
    }

    fn reboot(st: Store<G0, 256>) -> Store<G0, 256> {
        let flash = st.into_flash();
        store(G0::from_image(BASE, flash.image()))
    }

    #[test]
    fn old_record_read_by_newer_struct_and_back() {
        block_on(async {
            let mut st = store(G0::new(BASE, 4));

            // V1 firmware
            let mut v1: Settings<V1, 64> = Settings::new(Key::USER, Debounce::default());
            v1.load(&mut st).await.unwrap();
            v1.set(0, |s| {
                s.window_ms = 5;
                s.old_flag = true;
                s.limits.max_ma = 1500;
            });
            v1.persist(&mut st).await.unwrap();

            // upgrade to V2: the retired slot is skipped, `limits` reads with its new field at its default
            let mut st = reboot(st);
            let mut v2: Settings<V2, 64> = Settings::new(Key::USER, Debounce::default());
            let report = v2.load(&mut st).await.unwrap();
            assert_eq!(report.stats.fields, 2);
            assert_eq!(report.stats.retired, 1);
            assert_eq!(v2.get().window_ms, 5);
            assert_eq!(
                v2.get().limits,
                LimitsV2 {
                    max_ma: 1500,
                    max_mv: 0
                }
            );
            assert_eq!(v2.get().gap_field, 7);
            v2.set(0, |s| {
                s.gap_field = 42;
                s.limits.max_mv = 5000;
                s.levels = [1, 2, 3];
            });
            assert!(matches!(
                v2.persist(&mut st).await.unwrap(),
                Persisted::Written(w) if w.retired_dropped == 1 && w.fields == 4
            ));

            // downgrade to V1: slots 2 and 4 are unknown, `limits` reads its first field
            let mut st = reboot(st);
            let mut v1: Settings<V1, 64> = Settings::new(Key::USER, Debounce::default());
            let report = v1.load(&mut st).await.unwrap();
            assert_eq!(report.stats.unknown, 2);
            assert_eq!(v1.get().window_ms, 5);
            assert!(!v1.get().old_flag, "dropped by V2");
            assert_eq!(v1.get().limits.max_ma, 1500);
            // V1 changes something else and writes: the unknown slots and V2's `limits` bytes are kept
            v1.set(0, |s| s.window_ms = 6);
            assert!(matches!(
                v1.persist(&mut st).await.unwrap(),
                Persisted::Written(w) if w.unknown_kept == 2
            ));

            // and up to V2 again: nothing lost
            let mut st = reboot(st);
            let mut v2: Settings<V2, 64> = Settings::new(Key::USER, Debounce::default());
            v2.load(&mut st).await.unwrap();
            assert_eq!(
                *v2.get(),
                V2 {
                    window_ms: 6,
                    gap_field: 42,
                    limits: LimitsV2 {
                        max_ma: 1500,
                        max_mv: 5000
                    },
                    levels: [1, 2, 3],
                }
            );
        });
    }

    #[test]
    fn changed_field_of_newer_type_drops_its_newer_part() {
        block_on(async {
            let mut st = store(G0::new(BASE, 4));
            let mut v2: Settings<V2, 64> = Settings::new(Key::USER, Debounce::default());
            v2.load(&mut st).await.unwrap();
            v2.set(0, |s| {
                s.limits = LimitsV2 {
                    max_ma: 900,
                    max_mv: 3300,
                }
            });
            v2.persist(&mut st).await.unwrap();
            let mut st = reboot(st);
            let mut v1: Settings<V1, 64> = Settings::new(Key::USER, Debounce::default());
            v1.load(&mut st).await.unwrap();
            // V1 changes `limits` itself: it can only write what it knows, max_mv goes back to its default
            v1.set(0, |s| s.limits.max_ma = 1000);
            v1.persist(&mut st).await.unwrap();
            let mut st = reboot(st);
            v2.load(&mut st).await.unwrap();
            assert_eq!(
                v2.get().limits,
                LimitsV2 {
                    max_ma: 1000,
                    max_mv: 0
                }
            );
        });
    }

    #[test]
    fn unknown_format_is_left_alone() {
        block_on(async {
            let mut st = store(G0::new(BASE, 4));
            st.store(Key::USER, &[2, 0xaa, 0xbb]).await.unwrap();
            let mut v2: Settings<V2, 64> = Settings::new(Key::USER, Debounce::default());
            let report = v2.load(&mut st).await.unwrap();
            assert!(report.unreadable.is_some());
            assert!(v2.is_read_only());
            v2.set(0, |s| s.window_ms = 1);
            assert!(matches!(
                v2.persist(&mut st).await,
                Err(ww_settings::Error::ReadOnly)
            ));
            // a factory reset overwrites it
            v2.reset_to_defaults(1);
            v2.persist(&mut st).await.unwrap();
            let mut st = reboot(st);
            let report = v2.load(&mut st).await.unwrap();
            assert!(report.unreadable.is_none());
        });
    }

    #[test]
    fn slot_table() {
        assert_eq!(
            V2::SLOTS.iter().map(|s| s.id).collect::<Vec<_>>(),
            [0, 2, 3, 4]
        );
        assert_eq!(V2::SLOTS[1].name, "gap_field");
        assert_eq!(V2::RETIRED, &[1]);
        assert_eq!(
            V2::VERSION,
            ww_settings::Version::parse(env!("CARGO_PKG_VERSION"))
        );
    }
}

mod newer_variant {
    use super::*;

    // an evolvable enum reads a newer variant as `Unknown(n)` and writes it back as is; without one, it fails to
    // decode, the case this test is about
    #[derive_shrink_wrap(borrowed, derive(Debug, PartialEq, Clone, Copy), ww_repr = u4, no_future_version)]
    pub enum ModeV1 {
        Off,
        On,
    }

    /// ModeV1 with a variant added
    #[derive_shrink_wrap(borrowed, derive(Debug, PartialEq, Clone, Copy), ww_repr = u4)]
    pub enum ModeV2 {
        Off,
        On,
        Auto,
    }

    #[derive(ww_settings::Settings, Clone, Debug, PartialEq)]
    pub struct V1 {
        #[setting(slot = 0, default = 1)]
        pub level: u8,
        #[setting(slot = 1, default = ModeV1::Off)]
        pub mode: ModeV1,
    }

    #[derive(ww_settings::Settings, Clone, Debug, PartialEq)]
    pub struct V2 {
        #[setting(slot = 0, default = 1)]
        pub level: u8,
        #[setting(slot = 1, default = ModeV2::Off)]
        pub mode: ModeV2,
    }

    #[test]
    fn a_value_an_older_firmware_cannot_read_is_kept() {
        block_on(async {
            let mut st = store(G0::new(BASE, 4));
            let mut v2: Settings<V2, 64> = Settings::new(Key::USER, Debounce::default());
            v2.load(&mut st).await.unwrap();
            v2.set(0, |s| s.mode = ModeV2::Auto);
            v2.persist(&mut st).await.unwrap();

            // V1 doesn't know `Auto`: the field reads as its default
            let mut v1: Settings<V1, 64> = Settings::new(Key::USER, Debounce::default());
            let report = v1.load(&mut st).await.unwrap();
            assert_eq!(report.stats.bad_fields, 1);
            assert_eq!(v1.get().mode, ModeV1::Off);
            // V1 writes another field: `Auto` is kept
            v1.set(0, |s| s.level = 7);
            assert!(matches!(
                v1.persist(&mut st).await.unwrap(),
                Persisted::Written(w) if w.undecodable_kept == 1
            ));
            v2.load(&mut st).await.unwrap();
            assert_eq!(
                *v2.get(),
                V2 {
                    level: 7,
                    mode: ModeV2::Auto
                }
            );

            // V1 sets the field itself: its value replaces it
            v1.load(&mut st).await.unwrap();
            v1.set(0, |s| s.mode = ModeV1::On);
            v1.persist(&mut st).await.unwrap();
            v2.load(&mut st).await.unwrap();
            assert_eq!(v2.get().mode, ModeV2::On);
        });
    }
}
