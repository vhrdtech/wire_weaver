//! What the book's page "One board calls another" shows: the statics and the tasks of a board that follows another.

use std::cell::RefCell;
use std::rc::Rc;

use board_sim::tasks::SimClock;
use client_routes_api::Reading;
use wire_weaver::shrink_wrap::nib32::UNib32;
use ww_client_server::observe::ObserveMode;
use ww_device::Clock;
use ww_device::client::observe::ObserveError;
use ww_device::client::sink::SinkError;
use ww_device::client::stream::{OpenError, StreamError};
use ww_device::client::{Peer, Route, RouteError};
use ww_si::{Micros, Millis};

use crate::device::{Board, Do, WIRE};
use crate::harness::client::request;
use crate::harness::{Thermo, on_line};

/// The image that the other board gets.
static FLASH: [u8; 500] = [0x5a; 500];

// --8<-- [start:statics]
use ww_device::client::{Observed, SinkFrom, Stream};

/// Readings that wait for their task, in 256 bytes.
static READINGS: Stream<request::readings::Open, 256> = Stream::new();
/// The newest position.
static POSITION: Observed<i32> = Observed::new();
/// Copies a piece of the image, from a position on.
type ReadImage = fn(u64, &mut [u8]) -> usize;
/// Reads the image from flash, so that 64 bytes for one message are enough.
static IMAGE: SinkFrom<request::image::Sink, ReadImage, 64> = SinkFrom::new(read_flash);

/// All that is open on the other board, for the loop.
static ROUTES: [&dyn Route; 3] = [&READINGS, &POSITION, &IMAGE];
// --8<-- [end:statics]

// --8<-- [start:read_flash]
/// Copies the image from position `at` on, and returns how many bytes that were.
fn read_flash(at: u64, out: &mut [u8]) -> usize {
    let rest = usize::try_from(at).ok().and_then(|at| FLASH.get(at..));
    let rest = rest.unwrap_or(&[]);
    let len = rest.len().min(out.len());
    out[..len].copy_from_slice(&rest[..len]);
    len
}
// --8<-- [end:read_flash]

/// What the tasks saw.
#[derive(Default)]
struct Log {
    readings: Vec<Reading>,
    lost: u32,
    positions: Vec<i32>,
}

// --8<-- [start:stream]
async fn follow_readings(
    thermo: Thermo<'_, impl Clock + Sync>,
    log: &RefCell<Log>,
) -> Result<(), RouteError> {
    let mut readings = thermo.readings(&READINGS, Millis::new(10))?;
    match readings.opened().await {
        // the board can choose another period than the one asked for
        Ok(_every) => {}
        Err(OpenError::Ended(why)) => return Err(why),
        Err(_refused) => return Ok(()),
    }
    loop {
        match readings.next().await {
            Ok(reading) => log.borrow_mut().readings.push(reading),
            Err(StreamError::Missed(missed)) => {
                log.borrow_mut().lost += missed.units.unwrap_or(1);
            }
            Err(StreamError::Malformed) => log.borrow_mut().lost += 1,
            Err(StreamError::Ended(why)) => return Err(why),
        }
    }
}
// --8<-- [end:stream]

// --8<-- [start:observe]
async fn follow_position(
    thermo: Thermo<'_, impl Clock + Sync>,
    log: &RefCell<Log>,
) -> Result<(), ObserveError> {
    let on_change = ObserveMode::OnChange {
        min: Micros::new(UNib32(1000)),
    };
    let mut position = thermo
        .axis()
        .observe_position(&POSITION, on_change)
        .map_err(ObserveError::Ended)?;
    loop {
        let newest = position.changed().await?;
        log.borrow_mut().positions.push(newest);
    }
}
// --8<-- [end:observe]

// --8<-- [start:sink]
async fn send_image(thermo: Thermo<'_, impl Clock + Sync>) -> Result<(), SinkError> {
    let mut image = thermo.image_from(&IMAGE).map_err(SinkError::Ended)?;
    // returns when the other board has all of it
    image.send_until(FLASH.len() as u64).await
}
// --8<-- [end:sink]

#[test]
fn the_tasks_of_the_page_work() {
    let clock = SimClock::default();
    let peer = Peer::with_clock(clock.clone());
    let log = Rc::new(RefCell::new(Log::default()));
    let mut on = on_line(&peer, &ROUTES, &clock, WIRE, Board::new());
    let (thermo, of_task) = (on.thermo, log.clone());
    on.world.spawn(async move {
        follow_readings(thermo, &of_task).await.unwrap();
    });
    let of_task = log.clone();
    on.world.spawn(async move {
        follow_position(thermo, &of_task).await.unwrap();
    });
    assert_eq!(on.world.run(send_image(thermo)), Ok(()));
    assert_eq!(on.board.seen().image, FLASH);
    on.board.ask(Do::Reading(Reading::new(7)));
    on.board.ask(Do::Position(3));
    on.world.pass(std::time::Duration::from_millis(50));
    let log = log.borrow();
    assert_eq!((&log.readings[..], log.lost), (&[Reading::new(7)][..], 0));
    assert_eq!(log.positions.last(), Some(&3));
}
