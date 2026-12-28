//! Waiting for a time on the bus's clock.

use std::future::poll_fn;
use std::pin::pin;
use std::time::Duration;

use crate::{attach, classic_bus, frame};

#[tokio::test(start_paused = true)]
async fn a_sleeper_wakes_only_at_its_time() {
    let bus = classic_bus();
    let sender = attach(&bus);
    let _receiver = attach(&bus);
    let traffic = tokio::spawn(async move {
        for n in 0..50 {
            sender.send(frame(0x100, &[n])).await.unwrap();
        }
    });
    let others = bus.clone();
    let others = tokio::spawn(async move {
        for _ in 0..500 {
            others.sleep(Duration::from_micros(7)).await;
        }
    });
    let mut polls = 0;
    let mut sleep = pin!(bus.sleep(Duration::from_micros(4321)));
    poll_fn(|cx| {
        polls += 1;
        sleep.as_mut().poll(cx)
    })
    .await;
    assert_eq!(bus.now(), Duration::from_micros(4321));
    assert!(others.is_finished() && traffic.is_finished());
    // to start and at the end; the runtime polls the main task of a test some more times by itself
    assert!(polls < 100, "{polls} polls beside 550 events of others");
}

#[tokio::test(start_paused = true)]
async fn sleepers_of_one_time_wake_in_the_order_they_began() {
    let bus = classic_bus();
    let (woken, mut order) = tokio::sync::mpsc::unbounded_channel();
    for n in 0..5 {
        let (bus, woken) = (bus.clone(), woken.clone());
        tokio::spawn(async move {
            bus.sleep(Duration::from_micros(300)).await;
            woken.send((n, bus.now())).unwrap();
        });
    }
    for n in 0..5 {
        assert_eq!(order.recv().await, Some((n, Duration::from_micros(300))));
    }
}
