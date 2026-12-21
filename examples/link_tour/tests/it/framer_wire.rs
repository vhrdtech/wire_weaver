//! The bytes of the chapter "The framer on the wire", checked against `docs/generated/framer_wire/`.

use link_tour::{can_wire, wire};

#[test]
fn book_output_head_short() {
    book_outputs::check("framer_wire/head_short.txt", &wire::head_short());
}

#[test]
fn book_output_head_long() {
    book_outputs::check("framer_wire/head_long.txt", &wire::head_long());
}

#[test]
fn book_output_head_extended() {
    book_outputs::check("framer_wire/head_extended.txt", &wire::head_extended());
}

#[test]
fn book_output_small() {
    book_outputs::check("framer_wire/small.txt", &wire::small());
}

#[test]
fn book_output_split_timeline() {
    book_outputs::check("framer_wire/split_timeline.txt", &wire::split_timeline());
}

#[test]
fn book_output_split_receive() {
    book_outputs::check("framer_wire/split_receive.txt", &wire::split_receive());
}

#[test]
fn book_output_marked_small() {
    book_outputs::check("framer_wire/marked_small.txt", &wire::marked_small());
}

#[test]
fn book_output_prefixed_small() {
    book_outputs::check("framer_wire/prefixed_small.txt", &wire::prefixed_small());
}

#[test]
fn book_output_split() {
    for n in [0, 1, 3] {
        book_outputs::check(&format!("framer_wire/split_{n}.txt"), &wire::split(n));
    }
}

#[test]
fn book_output_split_small() {
    book_outputs::check("framer_wire/split_small_1.txt", &wire::split_small(1));
}

#[test]
fn book_output_marked_split() {
    book_outputs::check("framer_wire/marked_split_3.txt", &wire::marked_split(3));
}

#[test]
fn book_output_marked_twelve() {
    for n in [1, 2] {
        book_outputs::check(
            &format!("framer_wire/marked_twelve_{n}.txt"),
            &wire::marked_twelve(n),
        );
    }
}

#[test]
fn book_output_prefixed_split() {
    book_outputs::check("framer_wire/prefixed_split_1.txt", &wire::prefixed_split(1));
}

#[test]
fn book_output_udp() {
    for n in 0..3 {
        book_outputs::check(&format!("framer_wire/udp_{n}.txt"), &wire::udp(n));
    }
}

#[test]
fn book_output_can() {
    for (n, name) in ["full", "start", "continue", "end"].iter().enumerate() {
        book_outputs::check(&format!("framer_wire/can_{name}.txt"), &can_wire::data(n));
    }
    book_outputs::check("framer_wire/can_identifier.txt", &can_wire::identifier(1));
    book_outputs::check("framer_wire/can_frames.txt", &can_wire::frame_list());
}

#[test]
fn book_output_can_fd() {
    book_outputs::check("framer_wire/can_fd_frames.txt", &can_wire::fd_frame_list());
    for n in 0..2 {
        book_outputs::check(
            &format!("framer_wire/can_fd_{n}.txt"),
            &can_wire::fd_pieces(n),
        );
    }
}

#[test]
fn book_output_can_calls() {
    book_outputs::check("can/calls.txt", &can_wire::call_frames());
}
