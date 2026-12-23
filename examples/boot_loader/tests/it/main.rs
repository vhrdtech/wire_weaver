//! The bootloader against a simulated main board: over packets, and over a serial line with noise.

mod main_board;

use std::cell::Cell;
use std::rc::Rc;

use boot_loader::{Slot, UpdateError, update};
use tests_common::blocking_line::{Medium, Packets, Reply, Sim, Uart};
use ww_si::Bytes;

use main_board::MainBoard;

/// An image of a length that is no multiple of a piece.
fn image() -> Vec<u8> {
    (0..8_300u32).map(|i| (i ^ (i >> 7)) as u8).collect()
}

/// Flash that takes the image front to back.
#[derive(Default)]
struct Flash {
    written: Vec<u8>,
    size: usize,
}

impl Flash {
    fn of(size: usize) -> Self {
        Self {
            written: vec![],
            size,
        }
    }
}

/// The image is longer than the slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Full;

impl Slot for Flash {
    type Error = Full;

    fn write(&mut self, at: Bytes<u32>, piece: &[u8]) -> Result<(), Full> {
        assert_eq!(at.get() as usize, self.written.len(), "pieces in order");
        if self.written.len() + piece.len() > self.size {
            return Err(Full);
        }
        self.written.extend_from_slice(piece);
        Ok(())
    }
}

fn token() -> u64 {
    0x5EED_0000_0000_0001
}

fn main_board<M: Medium>(image: Vec<u8>) -> Sim<M, MainBoard> {
    Sim::new(main_board::link_config(), MainBoard::new(image))
}

fn run<M: Medium>(
    main: &Sim<M, MainBoard>,
    flash: &mut Flash,
) -> Result<Bytes<u32>, UpdateError<Full>> {
    update(main.line(), main.clone(), token, flash)
}

/// Damages one byte in `every`, counted over everything sent; returns how many so far.
fn noise(every: usize) -> (impl FnMut(&mut Vec<u8>) -> bool + 'static, Rc<Cell<usize>>) {
    let damaged = Rc::new(Cell::new(0));
    let count = damaged.clone();
    let mut sent = 0;
    let noise = move |bytes: &mut Vec<u8>| {
        for byte in bytes {
            sent += 1;
            if sent % every == 0 {
                *byte ^= 0x10;
                count.set(count.get() + 1);
            }
        }
        true
    };
    (noise, damaged)
}

#[test]
fn fetches_an_image_over_packets() {
    let main = main_board::<Packets>(image());
    let mut flash = Flash::of(16 * 1024);
    assert_eq!(run(&main, &mut flash), Ok(Bytes::new(8_300)));
    assert_eq!(flash.written, image());
    // the info, 64 whole pieces and the rest
    assert_eq!(main.device().requests.len(), 1 + 64 + 1);
}

#[test]
fn fetches_an_image_over_a_serial_line() {
    let main = main_board::<Uart>(image());
    let mut flash = Flash::of(16 * 1024);
    assert_eq!(run(&main, &mut flash), Ok(Bytes::new(8_300)));
    assert_eq!(flash.written, image());
}

#[test]
fn fetches_an_image_over_a_serial_line_with_noise() {
    let main = main_board::<Uart>(image());
    let (to_main, requests_damaged) = noise(311);
    let (to_boot, answers_damaged) = noise(1_009);
    main.device().to_device.set_noise(to_main);
    main.device().to_host.set_noise(to_boot);

    let mut flash = Flash::of(16 * 1024);
    assert_eq!(run(&main, &mut flash), Ok(Bytes::new(8_300)));
    assert_eq!(flash.written, image());
    assert!(requests_damaged.get() > 5, "{requests_damaged:?}");
    assert!(answers_damaged.get() > 5, "{answers_damaged:?}");
}

#[test]
fn a_piece_whose_answer_got_lost_is_read_again() {
    let main = main_board::<Packets>(image());
    main.set_replies([Reply::Never, Reply::AtOnce, Reply::Never, Reply::Never]);
    let mut flash = Flash::of(16 * 1024);
    assert_eq!(run(&main, &mut flash), Ok(Bytes::new(8_300)));
    assert_eq!(flash.written, image());
    assert_eq!(main.device().requests.len(), 1 + 64 + 1 + 3);
}

#[test]
fn gives_up_when_the_main_board_stops_answering() {
    let main = main_board::<Packets>(image());
    let never = [Reply::Never; 20];
    main.set_replies([Reply::AtOnce, Reply::AtOnce].into_iter().chain(never));
    let mut flash = Flash::of(16 * 1024);
    assert_eq!(run(&main, &mut flash), Err(UpdateError::NoAnswer));
    assert_eq!(flash.written.len(), 128, "the piece before");
}

#[test]
fn gives_up_without_a_main_board() {
    let main = main_board::<Uart>(image());
    main.device().is_on = false;
    let mut flash = Flash::of(16 * 1024);
    assert_eq!(run(&main, &mut flash), Err(UpdateError::NoAnswer));
}

#[test]
fn an_image_with_a_wrong_crc_is_not_taken() {
    let main = main_board::<Packets>(image());
    main.device().backend.damage();
    let mut flash = Flash::of(16 * 1024);
    assert_eq!(run(&main, &mut flash), Err(UpdateError::Corrupt));
}

#[test]
fn an_image_longer_than_the_slot_is_an_error_of_the_slot() {
    let main = main_board::<Packets>(image());
    let mut flash = Flash::of(1_000);
    assert_eq!(run(&main, &mut flash), Err(UpdateError::Slot(Full)));
}
