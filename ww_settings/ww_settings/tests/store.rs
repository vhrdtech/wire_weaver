//! `Store` on its own: erasing ahead with `maintain`, a full store, a range holding something else, the key limit,
//! records that end in ones, cuts between two words.

use embassy_futures::block_on;
use embedded_storage_async::nor_flash::NorFlash;
use ww_settings::fake_flash::{FakeFlash, FlashOp};
use ww_settings::{Key, Store, StoreError};

type G0 = FakeFlash<8, 2048>;
const BASE: u32 = 0x0807_8000;

fn store<const K: usize>(flash: G0, pages: u32) -> Store<G0, 256, K> {
    Store::new(flash, BASE..BASE + pages * 2048).unwrap()
}

async fn get<const K: usize>(st: &mut Store<G0, 256, K>, key: Key) -> Option<Vec<u8>> {
    let mut buf = [0u8; 1024];
    st.fetch(key, &mut buf)
        .await
        .unwrap()
        .map(|n| buf[..n].to_vec())
}

#[test]
fn config_is_checked() {
    use ww_settings::ConfigError;
    let r = Store::<G0, 256>::new(G0::new(BASE, 1), BASE..BASE + 2048);
    assert_eq!(r.err(), Some(ConfigError::TooFewPages));
    let r = Store::<G0, 256>::new(G0::new(BASE, 2), BASE + 8..BASE + 4096);
    assert_eq!(r.err(), Some(ConfigError::NotAligned));
    let r = Store::<G0, 20>::new(G0::new(BASE, 2), BASE..BASE + 4096);
    assert_eq!(r.err(), Some(ConfigError::BufferTooSmall));
}

#[test]
fn maintain_erases_ahead_so_a_write_never_does() {
    block_on(async {
        let mut st = store::<8>(G0::new(BASE, 2), 2);
        // 40-byte records: 52-byte items, 56 with padding, 36 per page
        let mut erases_in_writes = 0;
        for i in 0..200u32 {
            if st.erase_pending().await.unwrap() {
                assert!(st.maintain().await.unwrap());
                assert!(!st.erase_pending().await.unwrap());
            }
            let before = st.flash().stats().page_erases;
            st.store(Key::USER, &[i as u8; 40]).await.unwrap();
            erases_in_writes += st.flash().stats().page_erases - before;
        }
        assert_eq!(erases_in_writes, 0);
        assert!(st.flash().stats().page_erases >= 4);
        assert_eq!(get(&mut st, Key::USER).await, Some(vec![199; 40]));
    });
}

#[test]
fn without_maintain_the_write_erases() {
    block_on(async {
        let mut st = store::<8>(G0::new(BASE, 2), 2);
        for i in 0..200u32 {
            st.store(Key::USER, &[i as u8; 40]).await.unwrap();
        }
        assert!(st.flash().stats().page_erases >= 4);
        let flash = st.into_flash();
        let mut st = store::<8>(G0::from_image(BASE, flash.image()), 2);
        assert_eq!(get(&mut st, Key::USER).await, Some(vec![199; 40]));
    });
}

#[test]
fn full_store_keeps_what_it_has() {
    block_on(async {
        let mut st = store::<8>(G0::new(BASE, 2), 2);
        // a page holds 2032 bytes of items: 3 records of 600 take 1836, a 4th doesn't fit with them
        for k in 0..3 {
            st.store(Key(k), &[k; 600]).await.unwrap();
        }
        let r = st.store(Key(3), &[3; 600]).await;
        assert!(matches!(r, Err(StoreError::Full)), "{r:?}");
        // writes that replace a record still work, by compacting
        for i in 0..10 {
            st.store(Key(1), &[i; 600]).await.unwrap();
        }
        let flash = st.into_flash();
        let mut st = store::<8>(G0::from_image(BASE, flash.image()), 2);
        assert_eq!(get(&mut st, Key(0)).await, Some(vec![0; 600]));
        assert_eq!(get(&mut st, Key(1)).await, Some(vec![9; 600]));
        assert_eq!(get(&mut st, Key(2)).await, Some(vec![2; 600]));
        assert_eq!(get(&mut st, Key(3)).await, None);
    });
}

#[test]
fn a_range_of_something_else_reads_empty_and_is_taken_over() {
    block_on(async {
        // what an old firmware image looks like to the store
        let image: Vec<u8> = (0..4 * 2048u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        let mut st = store::<8>(G0::from_image(BASE, &image), 4);
        assert_eq!(get(&mut st, Key::USER).await, None);
        st.store(Key::USER, b"hello").await.unwrap();
        let flash = st.into_flash();
        let mut st = store::<8>(G0::from_image(BASE, flash.image()), 4);
        assert_eq!(get(&mut st, Key::USER).await, Some(b"hello".to_vec()));
    });
}

#[test]
fn key_limit() {
    block_on(async {
        let mut st = store::<2>(G0::new(BASE, 2), 2);
        st.store(Key(0), b"a").await.unwrap();
        st.store(Key(1), b"b").await.unwrap();
        assert!(matches!(
            st.store(Key(2), b"c").await,
            Err(StoreError::TooManyKeys)
        ));
        st.store(Key(1), b"bb").await.unwrap();
        assert_eq!(get(&mut st, Key(1)).await, Some(b"bb".to_vec()));
    });
}

#[test]
fn loading_never_writes() {
    block_on(async {
        let mut st = store::<8>(G0::new(BASE, 2), 2);
        for i in 0..100u32 {
            st.store(Key::USER, &i.to_le_bytes()).await.unwrap();
        }
        let flash = st.into_flash();
        let mut f = G0::from_image(BASE, flash.image());
        // any write or erase would be cut at once and fail
        f.cut_after(1);
        let mut st = store::<8>(f, 2);
        assert_eq!(
            get(&mut st, Key::USER).await,
            Some(99u32.to_le_bytes().to_vec())
        );
        assert!(!st.flash().is_off());
    });
}

/// Two pages of 2 KiB in words of `W` bytes, with or without ECC.
fn two_pages<const W: usize>(ecc: bool) -> FakeFlash<W, 2048> {
    let mut f = FakeFlash::new(BASE, 2);
    f.ecc = ecc;
    f
}

fn reboot<const W: usize>(flash: FakeFlash<W, 2048>) -> Store<FakeFlash<W, 2048>, 256> {
    Store::new(flash, BASE..BASE + 4096).unwrap()
}

async fn read<const W: usize>(
    st: &mut Store<FakeFlash<W, 2048>, 256>,
    key: Key,
) -> Option<Vec<u8>> {
    let mut buf = [0u8; 1024];
    let n = st.fetch(key, &mut buf).await.unwrap()?;
    Some(buf[..n].to_vec())
}

/// `before` after storing `record`, the power cut between two words: `words` words are written, the next one isn't
/// started. `None` when the write has no more than `words` words.
async fn cut_between_words<const W: usize>(
    before: &FakeFlash<W, 2048>,
    key: Key,
    record: &[u8],
    words: usize,
) -> Option<FakeFlash<W, 2048>> {
    let mut f = before.clone();
    f.record_ops();
    let mut st = reboot(f);
    st.store(key, record).await.unwrap();
    let mut cut = before.clone();
    let mut left = words;
    for op in st.into_flash().take_ops() {
        match op {
            FlashOp::Erase { from, to } => cut.erase(from, to).await.unwrap(),
            FlashOp::Write { offset, bytes } => {
                for (i, word) in bytes.chunks(W).enumerate() {
                    if left == 0 {
                        return Some(cut);
                    }
                    left -= 1;
                    cut.write(offset + (i * W) as u32, word).await.unwrap();
                }
            }
        }
    }
    None
}

async fn ones_survive_the_next_write<const W: usize>(ecc: bool) {
    for len in [1, 4, 28, 64, 100] {
        let ctx = format!("{W}-byte words, ecc {ecc}, {len} bytes");
        let ones = vec![0xff; len];
        let mut st = reboot(two_pages::<W>(ecc));
        st.store(Key::USER, &ones).await.unwrap();
        let mut st = reboot(st.into_flash());
        let r = st.store(Key::FACTORY, &[3; 8]).await;
        assert!(r.is_ok(), "{ctx}: {r:?}");
        let mut st = reboot(st.into_flash());
        assert_eq!(read(&mut st, Key::USER).await, Some(ones), "{ctx}");
        assert_eq!(read(&mut st, Key::FACTORY).await, Some(vec![3; 8]), "{ctx}");
        assert_eq!(st.flash().stats().rewrites, 0, "{ctx}");
    }
}

#[test]
fn a_record_ending_in_ones_is_not_overwritten_ecc() {
    block_on(async {
        ones_survive_the_next_write::<8>(true).await;
        ones_survive_the_next_write::<16>(true).await;
        ones_survive_the_next_write::<32>(true).await;
    });
}

#[test]
fn a_record_ending_in_ones_is_not_overwritten_no_ecc() {
    block_on(async {
        ones_survive_the_next_write::<1>(false).await;
        ones_survive_the_next_write::<4>(false).await;
        ones_survive_the_next_write::<8>(false).await;
    });
}

/// Cut a write between any two words, then the next one as well: the previous record stays, and the write after
/// them works.
async fn cuts_between_words<const W: usize>(ecc: bool) {
    let old = [7; 12];
    // ones in the middle: a cut there leaves written words that read erased
    let mut new = [0xff; 36];
    new[..8].fill(1);
    new[32..].fill(2);
    let mut st = reboot(two_pages::<W>(ecc));
    st.store(Key::USER, &old).await.unwrap();
    let start = st.into_flash();
    let mut first = 0;
    while let Some(cut) = cut_between_words(&start, Key::USER, &new, first).await {
        let mut second = 0;
        while let Some(cut) = cut_between_words(&cut, Key::USER, &new, second).await {
            let ctx = format!("{W}-byte words, ecc {ecc}, cut after {first}, then after {second}");
            let mut st = reboot(cut);
            assert_eq!(read(&mut st, Key::USER).await, Some(old.to_vec()), "{ctx}");
            let r = st.store(Key::USER, &new).await;
            assert!(r.is_ok(), "{ctx}: {r:?}");
            let mut st = reboot(st.into_flash());
            assert_eq!(read(&mut st, Key::USER).await, Some(new.to_vec()), "{ctx}");
            assert_eq!(st.flash().stats().rewrites, 0, "{ctx}");
            // single bytes: sampled
            second += if W == 1 { 7 } else { 1 };
        }
        first += 1;
    }
    assert_eq!(
        first,
        Store::<FakeFlash<W, 2048>, 256>::footprint(new.len()) / W
    );
}

#[test]
fn cuts_between_words_ecc() {
    block_on(async {
        // 8-byte words, a cut after word 4 of 6: what the power-cut rig found
        cuts_between_words::<8>(true).await;
        cuts_between_words::<16>(true).await;
        cuts_between_words::<32>(true).await;
    });
}

#[test]
fn cuts_between_words_no_ecc() {
    block_on(async {
        cuts_between_words::<1>(false).await;
        cuts_between_words::<4>(false).await;
        cuts_between_words::<8>(false).await;
    });
}

/// A cut copy whose data looks like the header of a long item takes its own space only: the records still to be
/// copied fit after it.
#[test]
fn a_cut_copy_of_header_lookalikes_leaves_room_for_the_rest() {
    block_on(async {
        // each 4 bytes: length 0x0640, key 0, the item tag
        let lookalike = [0x40, 0x06, 0x00, 0xa5].repeat(50);
        let mut st = reboot(two_pages::<8>(true));
        st.store(Key(0), &lookalike).await.unwrap();
        st.store(Key(1), &lookalike).await.unwrap();
        // the page header 16 bytes, the two 216 each, then 5 of 312: page 0 is full
        for _ in 0..5 {
            st.store(Key(2), &[1; 300]).await.unwrap();
        }
        let start = st.into_flash();
        // the next write moves on to page 1: 2 words of page header, then the copies of keys 0 and 1
        for words in [3, 4, 5, 20, 28, 29, 40] {
            let cut = cut_between_words(&start, Key(2), &[2; 300], words).await;
            let mut st = reboot(cut.unwrap());
            st.store(Key(2), &[2; 300]).await.unwrap();
            let mut st = reboot(st.into_flash());
            assert_eq!(read(&mut st, Key(0)).await, Some(lookalike.clone()));
            assert_eq!(read(&mut st, Key(1)).await, Some(lookalike.clone()));
            assert_eq!(read(&mut st, Key(2)).await, Some(vec![2; 300]));
        }
    });
}

#[test]
fn a_record_whose_crc_is_all_ones_is_valid() {
    block_on(async {
        // the first write of the key: its item's crc32 is 0xffff_ffff, as if it was never written
        let record = [0xb7, 0xd4, 0xd1, 0x22];
        let mut st = reboot(two_pages::<8>(true));
        st.store(Key::USER, &record).await.unwrap();
        assert_eq!(st.flash().image()[24..28], [0xff; 4]);
        let mut st = reboot(st.into_flash());
        st.store(Key::FACTORY, &[3; 8]).await.unwrap();
        let mut st = reboot(st.into_flash());
        assert_eq!(read(&mut st, Key::USER).await, Some(record.to_vec()));
        assert_eq!(read(&mut st, Key::FACTORY).await, Some(vec![3; 8]));
    });
}
