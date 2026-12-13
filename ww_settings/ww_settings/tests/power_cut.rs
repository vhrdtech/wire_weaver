//! A power cut at every step of every write: each word written and each byte erased, on STM32G0-like flash (8-byte
//! ECC words, 2 KiB pages), STM32H7-like words (32 bytes, ECC) and STM32F4-like flash (4-byte words, no ECC, big
//! sectors, sampled). After the cut and a reboot, every group must load as its value from before the write or the
//! one being written, never anything else, never an error, and the store must keep working. No word is ever
//! written twice between erases (the fake flash fails such a write).
//!
//! Each step is cut twice: half done, and cleanly before the next step starts. Pages of several erase sectors are
//! also cut between the sector erases of one page, done by `maintain`, by the write or by both.
//!
//! A debug build samples the steps (every 11th, and the first and last 16 of each write) to stay within the test
//! timeout; `just test-power-cut` runs every step in release.

use embassy_futures::block_on;
use ww_settings::fake_flash::{EraseOrder, FakeFlash, FlashOp};
use ww_settings::{Debounce, Key, Settings, Store};

#[derive(ww_settings::Settings, Clone, Debug, PartialEq)]
pub struct User {
    #[setting(slot = 0, default = 0)]
    pub n: u32,
    #[setting(slot = 1, default = [0; 24])]
    pub pad: [u8; 24],
}

#[derive(ww_settings::Settings, Clone, Debug, PartialEq)]
pub struct Factory {
    #[setting(slot = 0, default = 0)]
    pub cal: i32,
}

/// Every step in release builds, a sample in debug ones.
const EVERY_STEP: bool = !cfg!(debug_assertions);

/// Whether a cut at step `c` of `steps` is run: every one in release, the first and last 16 and every 11th in debug.
fn sampled(c: u64, steps: u64) -> bool {
    EVERY_STEP || c <= 16 || c + 16 > steps || c.is_multiple_of(11)
}

#[derive(Copy, Clone, Debug)]
enum Op {
    User(u32, bool),
    Factory(i32),
}

fn user_value(n: u32, big: bool) -> User {
    User {
        n,
        pad: if big { [n as u8 | 1; 24] } else { [0; 24] },
    }
}

/// What both groups hold.
#[derive(Clone, Debug, PartialEq)]
struct State {
    user: User,
    factory: Factory,
}

/// How the power is cut at a step.
#[derive(Copy, Clone, Debug, PartialEq)]
enum Cut {
    /// During the step: a word half written, a sector erase half done.
    Half,
    /// Between this step and the next: two words, or two sector erases.
    Between,
}

/// A store of `pages` pages of `N` erase sectors of `P` bytes.
struct Rig<const W: usize, const P: usize, const N: usize = 1> {
    base: u32,
    pages: usize,
    /// [Store::maintain] is called once after the writes of [Op::User] whose number is a multiple of this, 0: never.
    maintain_every: u32,
}

type St<const W: usize, const P: usize, const N: usize> = Store<FakeFlash<W, P>, 256, 8, N>;

/// What the errors of [Store::maintain] start with in [Rig::boot_and_apply]: the write before it is done.
const MAINTAIN: &str = "maintain";

/// What the run without cuts found out about an op.
struct Clean<const W: usize, const P: usize> {
    /// The flash before it.
    flash: FakeFlash<W, P>,
    state: State,
    steps: u64,
    /// The steps around the start and the end of each sector erase.
    edges: Vec<u64>,
    /// The last steps of the erases after which the page still has sectors to erase.
    between_sectors: Vec<u64>,
}

impl<const W: usize, const P: usize, const N: usize> Rig<W, P, N> {
    fn new(base: u32, pages: usize) -> Self {
        Self {
            base,
            pages,
            maintain_every: 0,
        }
    }

    fn store(&self, flash: FakeFlash<W, P>) -> St<W, P, N> {
        Store::new(flash, self.base..self.base + (self.pages * N * P) as u32).unwrap()
    }

    /// Boot: load both groups. Errors are returned (a cut while loading repairs something).
    async fn boot(
        &self,
        st: &mut St<W, P, N>,
    ) -> Result<(Settings<User, 64>, Settings<Factory, 16>), String> {
        let mut user = Settings::new(Key::USER, Debounce::default());
        let mut factory = Settings::new(Key::FACTORY, Debounce::default());
        let r = user
            .load(st)
            .await
            .map_err(|e| format!("load user: {e:?}"))?;
        assert!(r.unreadable.is_none(), "{r:?}");
        let r = factory
            .load(st)
            .await
            .map_err(|e| format!("load factory: {e:?}"))?;
        assert!(r.unreadable.is_none(), "{r:?}");
        Ok((user, factory))
    }

    async fn apply(
        &self,
        st: &mut St<W, P, N>,
        user: &mut Settings<User, 64>,
        factory: &mut Settings<Factory, 16>,
        op: Op,
    ) -> Result<(), String> {
        match op {
            Op::User(n, big) => {
                user.set(0, |u| *u = user_value(n, big));
                user.persist(st).await.map_err(|e| format!("{e:?}"))?;
                if self.maintain_every > 0 && n.is_multiple_of(self.maintain_every) {
                    st.maintain()
                        .await
                        .map_err(|e| format!("{MAINTAIN}: {e:?}"))?;
                }
            }
            Op::Factory(c) => {
                factory.set(0, |f| f.cal = c);
                factory.persist(st).await.map_err(|e| format!("{e:?}"))?;
            }
        }
        Ok(())
    }

    /// Boot and apply `op`.
    async fn boot_and_apply(&self, st: &mut St<W, P, N>, op: Op) -> Result<(), String> {
        let (mut user, mut factory) = self.boot(st).await?;
        self.apply(st, &mut user, &mut factory, op).await
    }

    async fn state(&self, st: &mut St<W, P, N>, ctx: &str) -> State {
        let (user, factory) = self.boot(st).await.unwrap_or_else(|e| panic!("{ctx}: {e}"));
        State {
            user: user.get().clone(),
            factory: factory.get().clone(),
        }
    }

    /// After a cut while going from `before` to `after`: each group is at one of the two.
    fn check(state: &State, before: &State, after: &State, ctx: &str) {
        assert!(
            state.user == before.user || state.user == after.user,
            "{ctx}: user {:?}, expected {:?} or {:?}",
            state.user,
            before.user,
            after.user
        );
        assert!(
            state.factory == before.factory || state.factory == after.factory,
            "{ctx}: factory {:?}, expected {:?} or {:?}",
            state.factory,
            before.factory,
            after.factory
        );
    }

    fn state_after(state: &State, op: Op) -> State {
        let mut s = state.clone();
        match op {
            Op::User(n, big) => s.user = user_value(n, big),
            Op::Factory(c) => s.factory.cal = c,
        }
        s
    }

    /// Run `ops` without cuts: what each one starts from and its steps.
    async fn clean_run(&self, flash: FakeFlash<W, P>, ops: &[Op]) -> (Vec<Clean<W, P>>, u64) {
        let mut runs = Vec::new();
        let mut st = self.store(flash);
        let mut state = self.state(&mut st, "clean").await;
        for &op in ops {
            let flash = st.flash().clone();
            // a fresh store per op: what the cut runs do
            let mut f = st.into_flash();
            let s0 = f.stats().steps;
            f.record_ops();
            let mut s = self.store(f);
            self.boot_and_apply(&mut s, op).await.unwrap();
            let steps = s.flash().stats().steps - s0;
            let mut f = s.into_flash();
            let (edges, between_sectors) = self.erase_steps(&f.take_ops());
            runs.push(Clean {
                flash,
                state: state.clone(),
                steps,
                edges,
                between_sectors,
            });
            st = self.store(f);
            state = Self::state_after(&state, op);
        }
        assert_eq!(self.state(&mut st, "clean").await, state);
        let stats = st.flash().stats();
        assert_eq!(stats.rewrites, 0, "a word written twice without a cut");
        (runs, stats.page_erases)
    }

    /// [Clean::edges] and [Clean::between_sectors] of what a run asked the flash for.
    fn erase_steps(&self, ops: &[FlashOp]) -> (Vec<u64>, Vec<u64>) {
        let (mut edges, mut between) = (Vec::new(), Vec::new());
        let mut at = 0;
        for op in ops {
            match op {
                FlashOp::Write { bytes, .. } => at += (bytes.len() / W) as u64,
                FlashOp::Erase { from, to } => {
                    assert_eq!((to - from) as usize, P, "one sector per erase");
                    edges.extend([at, at + 1]);
                    at += P as u64;
                    edges.push(at);
                    if !((to - self.base) as usize).is_multiple_of(N * P) {
                        between.push(at);
                    }
                }
            }
        }
        (edges, between)
    }

    /// Run `ops`, cutting the power at every step `cut_at(step, steps_of_op)` picks of each op, and always around
    /// the start and the end of each sector erase; at every `second_every`-th cut also cut the recovery at each of
    /// its steps.
    fn run(
        &self,
        ecc: bool,
        order: EraseOrder,
        ops: &[Op],
        cut_at: impl Fn(u64, u64) -> bool,
        second_every: usize,
    ) -> Report {
        block_on(async {
            let mut flash = FakeFlash::<W, P>::new(self.base, self.pages * N);
            flash.ecc = ecc;
            flash.erase_order = order;
            let (runs, erases) = self.clean_run(flash, ops).await;
            let mut report = Report {
                ops: ops.len(),
                erases,
                ..Default::default()
            };
            let second_every = if EVERY_STEP {
                second_every
            } else {
                second_every * 7
            };
            for (j, (&op, run)) in ops.iter().zip(&runs).enumerate() {
                for c in 1..=run.steps {
                    let edge = run.edges.contains(&c);
                    let picked = cut_at(c, run.steps) && sampled(c, run.steps);
                    if edge || picked {
                        self.cut_op(j, op, run, c, Cut::Half, second_every, &mut report)
                            .await;
                    }
                    // a debug build: at every 4th op, and around the erases
                    if edge || picked && (EVERY_STEP || j.is_multiple_of(4)) {
                        self.cut_op(j, op, run, c, Cut::Between, 0, &mut report)
                            .await;
                        if run.between_sectors.contains(&c) {
                            report.between_sectors += 1;
                        }
                    }
                }
            }
            report
        })
    }

    /// Cut `op`, the `j`-th, at step `c`, reboot, check what is there and that the store keeps working.
    #[expect(clippy::too_many_arguments, reason = "one cut is described by these")]
    async fn cut_op(
        &self,
        j: usize,
        op: Op,
        run: &Clean<W, P>,
        c: u64,
        cut: Cut,
        second_every: usize,
        report: &mut Report,
    ) {
        let ctx = format!("op {j} {op:?} cut {cut:?} at {c}/{}", run.steps);
        let (before, after) = (&run.state, Self::state_after(&run.state, op));
        report.cuts += 1;
        let mut f = run.flash.clone();
        f.seed(c * 7919 + j as u64);
        match cut {
            Cut::Half => f.cut_after(c),
            Cut::Between => f.cut_between(c),
        }
        let mut s = self.store(f);
        let r = self.boot_and_apply(&mut s, op).await;
        assert!(s.flash().is_off(), "{ctx}: {r:?}");
        // only after its last step an op is done
        assert!(
            r.is_err() || cut == Cut::Between && c == run.steps,
            "{ctx}: {r:?}"
        );
        let written = r
            .as_ref()
            .map_or_else(|e| e.starts_with(MAINTAIN), |_| true);
        let mut f = s.into_flash();
        f.power_on();

        if second_every > 0 && report.cuts.is_multiple_of(second_every as u64) {
            self.cut_recovery(&f, j, c, before, &after, &ctx, report)
                .await;
        }

        let mut s = self.store(f);
        let got = self.state(&mut s, &ctx).await;
        if written {
            assert_eq!(got, after, "{ctx}: the write was done");
        }
        Self::check(&got, before, &after, &ctx);
        // the store keeps working: write the op again and something else, reboot, both there
        self.boot_and_apply(&mut s, op)
            .await
            .unwrap_or_else(|e| panic!("{ctx}, redo: {e}"));
        let next = Op::User(2_000_000 + c as u32, c % 3 == 0);
        self.boot_and_apply(&mut s, next)
            .await
            .unwrap_or_else(|e| panic!("{ctx}, next: {e}"));
        let mut f = s.into_flash();
        f.power_on();
        let mut s = self.store(f);
        assert_eq!(
            self.state(&mut s, &ctx).await,
            Self::state_after(&after, next),
            "{ctx}, after recovery"
        );
    }

    /// A second cut while booting and writing again after the first one, at each step (sampled as the first).
    #[expect(clippy::too_many_arguments, reason = "one cut is described by these")]
    async fn cut_recovery(
        &self,
        f: &FakeFlash<W, P>,
        j: usize,
        c: u64,
        before: &State,
        after: &State,
        ctx: &str,
        report: &mut Report,
    ) {
        let next = Op::User(1_000_000 + j as u32, c % 2 == 0);
        // the steps of booting (and repairing) and writing again, uncut
        let mut s2 = self.store(f.clone());
        let s0 = s2.flash().stats().steps;
        self.boot_and_apply(&mut s2, next)
            .await
            .unwrap_or_else(|e| panic!("{ctx}, then {next:?}: {e}"));
        let steps2 = s2.flash().stats().steps - s0;
        for c2 in (1..=steps2).filter(|&c2| sampled(c2, steps2)) {
            let mut f2 = f.clone();
            f2.seed(c2 * 104729 + c);
            f2.cut_after(c2);
            let mut s2 = self.store(f2);
            let r = self.boot_and_apply(&mut s2, next).await;
            let ctx2 = format!("{ctx}, then {next:?} cut {c2}/{steps2}");
            assert!(r.is_err() && s2.flash().is_off(), "{ctx2}: {r:?}");
            let written = r.is_err_and(|e| e.starts_with(MAINTAIN));
            report.second_cuts += 1;
            let mut f2 = s2.into_flash();
            f2.power_on();
            let mut s2 = self.store(f2);
            let got = self.state(&mut s2, &ctx2).await;
            if written {
                let (before, after) = (
                    Self::state_after(before, next),
                    Self::state_after(after, next),
                );
                Self::check(&got, &before, &after, &ctx2);
            } else {
                // the first write may or may not have landed
                Self::check(&got, before, after, &ctx2);
            }
        }
    }
}

#[derive(Debug, Default)]
#[allow(dead_code, reason = "the fields are only printed")]
struct Report {
    ops: usize,
    erases: u64,
    cuts: u64,
    /// Cuts with a page half erased, between two of its sectors.
    between_sectors: u64,
    second_cuts: u64,
}

/// Enough writes to go around the pages twice, records of two sizes, the factory group written now and then.
fn ops(user_writes: u32) -> Vec<Op> {
    let mut ops = vec![Op::Factory(-5)];
    for n in 1..=user_writes {
        ops.push(Op::User(n, n % 3 == 0));
        if n % 37 == 0 {
            ops.push(Op::Factory(n as i32));
        }
    }
    ops
}

const G0_BASE: u32 = 0x0807_8000;

#[test]
fn g0_every_step_4_pages() {
    // 2 KiB pages hold about 50 of these records: 220 writes go around 4 pages more than once
    let rig = Rig::<8, 2048>::new(G0_BASE, 4);
    let r = rig.run(true, EraseOrder::Forward, &ops(600), |_, _| true, 97);
    println!("{r:?}");
    assert!(r.erases >= 4, "{r:?}");
}

#[test]
fn g0_every_step_2_pages_backward_erase() {
    let rig = Rig::<8, 2048>::new(G0_BASE, 2);
    let r = rig.run(true, EraseOrder::Backward, &ops(300), |_, _| true, 89);
    println!("{r:?}");
    assert!(r.erases >= if EVERY_STEP { 2 } else { 1 }, "{r:?}");
}

#[test]
fn g0_without_ecc_half_written_bits_read_as_they_are() {
    let rig = Rig::<8, 2048>::new(G0_BASE, 3);
    let r = rig.run(false, EraseOrder::Forward, &ops(400), |_, _| true, 0);
    println!("{r:?}");
}

#[test]
fn h7_words_every_step() {
    // 32-byte ECC words on small pages: every item is 2 words or more
    let rig = Rig::<32, 4096>::new(0x081e_0000, 2);
    let r = rig.run(
        true,
        EraseOrder::Backward,
        &ops(if EVERY_STEP { 400 } else { 260 }),
        |_, _| true,
        71,
    );
    println!("{r:?}");
    assert!(r.erases >= if EVERY_STEP { 2 } else { 1 }, "{r:?}");
}

#[test]
fn f4_16k_sectors_sampled() {
    // F4 sectors 1 and 2 (16 KiB each), 4-byte words, no ECC, random erase order; the erases are sampled: every
    // 97th byte and the ends of each write (a debug build only cuts the writes that start a page)
    let rig = Rig::<4, 16384>::new(0x0800_4000, 2);
    let r = rig.run(
        false,
        EraseOrder::Random,
        &ops(if EVERY_STEP { 1600 } else { 1300 }),
        |c, steps| {
            (EVERY_STEP || steps > 20) && (c <= 64 || c + 64 >= steps || c.is_multiple_of(97))
        },
        0,
    );
    println!("{r:?}");
    assert!(r.erases >= if EVERY_STEP { 2 } else { 1 }, "{r:?}");
}

#[test]
fn g0_random_erase_2_pages() {
    let rig = Rig::<8, 2048>::new(G0_BASE, 2);
    let r = rig.run(true, EraseOrder::Random, &ops(300), |_, _| true, 61);
    println!("{r:?}");
}

#[test]
fn g0_random_erase_4_pages() {
    let rig = Rig::<8, 2048>::new(G0_BASE, 4);
    let r = rig.run(true, EraseOrder::Random, &ops(600), |_, _| true, 0);
    println!("{r:?}");
}

/// A page of four small sectors: cuts at every word and byte, and between the sector erases of one page.
fn four_sectors(pages: usize, maintain_every: u32, ecc: bool, order: EraseOrder, writes: u32) {
    let rig = Rig::<8, 512, 4> {
        maintain_every,
        ..Rig::new(G0_BASE, pages)
    };
    let r = rig.run(ecc, order, &ops(writes), |_, _| true, 97);
    println!("{r:?}");
    // a page at least, and each of its sectors but the last is cut after
    assert!(r.erases >= 4, "{r:?}");
    assert!(r.between_sectors >= 3, "{r:?}");
}

#[test]
fn four_sectors_erased_by_the_write() {
    four_sectors(2, 0, true, EraseOrder::Forward, 260);
}

#[test]
fn four_sectors_erased_by_maintain() {
    four_sectors(2, 1, true, EraseOrder::Backward, 260);
}

#[test]
fn four_sectors_erased_by_maintain_and_the_write() {
    // about 50 records a page: maintain gets to two or three of its sectors, the write erases the rest
    four_sectors(2, 17, true, EraseOrder::Random, 260);
}

#[test]
fn four_sectors_4_pages() {
    four_sectors(
        4,
        1,
        true,
        EraseOrder::Random,
        if EVERY_STEP { 600 } else { 320 },
    );
}

#[test]
fn four_sectors_without_ecc() {
    four_sectors(3, 17, false, EraseOrder::Random, 300);
}

/// RP2350-like flash: 4 KiB sectors, no ECC, four pages of four sectors.
type Qspi = FakeFlash<4, 4096>;
const QSPI_BASE: u32 = 0x001f_0000;
const BIG: Key = Key(7);

fn qspi_store(flash: Qspi) -> Store<Qspi, 512, 8, 4> {
    Store::new(flash, QSPI_BASE..QSPI_BASE + 4 * 4 * 4096).unwrap()
}

/// The `n`-th record of 8 KiB, more than a sector.
fn big_record(n: u32) -> Vec<u8> {
    (0..8192u32).map(|i| (i * 7 + n * 31) as u8).collect()
}

/// Write the `n`-th records, the big one and a small one, then call [Store::maintain] once.
async fn write_both(st: &mut Store<Qspi, 512, 8, 4>, n: u32) -> Result<(), String> {
    st.store(BIG, &big_record(n))
        .await
        .map_err(|e| format!("{e:?}"))?;
    st.store(Key::USER, &n.to_le_bytes())
        .await
        .map_err(|e| format!("{e:?}"))?;
    st.maintain()
        .await
        .map_err(|e| format!("{MAINTAIN}: {e:?}"))?;
    Ok(())
}

/// Which records are current: the big one and the small one.
async fn read_both(st: &mut Store<Qspi, 512, 8, 4>, ctx: &str) -> (u32, u32) {
    let mut buf = vec![0; 8192];
    let len = st.fetch(Key::USER, &mut buf).await.unwrap();
    assert_eq!(len, Some(4), "{ctx}");
    let small = u32::from_le_bytes(buf[..4].try_into().unwrap());
    let len = st.fetch(BIG, &mut buf).await.unwrap();
    assert_eq!(len, Some(8192), "{ctx}");
    let big = [small, small + 1]
        .into_iter()
        .find(|n| buf == big_record(*n))
        .unwrap_or_else(|| {
            panic!("{ctx}: the big record is none that was written next to {small}")
        });
    (big, small)
}

#[test]
fn records_of_two_sectors_in_pages_of_four() {
    // one page a round: cuts around each sector erase, at both ends of a round and at a sample of the steps
    let every = if EVERY_STEP { 13 } else { 1499 };
    block_on(async {
        let rig = Rig::<4, 4096, 4>::new(QSPI_BASE, 4);
        let mut flash = Qspi::new(QSPI_BASE, 4 * 4);
        flash.erase_order = EraseOrder::Random;
        let mut st = qspi_store(flash);
        write_both(&mut st, 0).await.unwrap();
        let (mut cuts, mut between_sectors) = (0, 0);
        for n in 1..=10 {
            let before = st.flash().clone();
            let s0 = before.stats().steps;
            let mut f = st.into_flash();
            f.record_ops();
            st = qspi_store(f);
            write_both(&mut st, n).await.unwrap();
            let steps = st.flash().stats().steps - s0;
            let mut f = st.into_flash();
            let (edges, between) = rig.erase_steps(&f.take_ops());
            st = qspi_store(f);

            for c in 1..=steps {
                let picked = c <= 2 || c + 2 > steps || c.is_multiple_of(every);
                if !edges.contains(&c) && !picked {
                    continue;
                }
                for cut in [Cut::Half, Cut::Between] {
                    let ctx = format!("round {n} cut {cut:?} at {c}/{steps}");
                    let mut f = before.clone();
                    f.seed(c * 7919 + n as u64);
                    match cut {
                        Cut::Half => f.cut_after(c),
                        Cut::Between => f.cut_between(c),
                    }
                    let mut s = qspi_store(f);
                    let r = write_both(&mut s, n).await;
                    assert!(s.flash().is_off(), "{ctx}: {r:?}");
                    let mut f = s.into_flash();
                    f.power_on();
                    let mut s = qspi_store(f);
                    let got = read_both(&mut s, &ctx).await;
                    if r.is_ok() || r.is_err_and(|e| e.starts_with(MAINTAIN)) {
                        assert_eq!(got, (n, n), "{ctx}: the write was done");
                    }
                    assert!(
                        [(n - 1, n - 1), (n, n - 1), (n, n)].contains(&got),
                        "{ctx}: {got:?}"
                    );
                    write_both(&mut s, n + 1).await.unwrap();
                    assert_eq!(read_both(&mut s, &ctx).await, (n + 1, n + 1), "{ctx}");
                    cuts += 1;
                }
                between_sectors += between.contains(&c) as u32;
            }
        }
        println!("{cuts} cuts, {between_sectors} between the sectors of a page");
        assert!(between_sectors >= 3);
        assert_eq!(st.flash().stats().rewrites, 0);
    });
}
