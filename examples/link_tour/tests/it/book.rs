//! What the book shows of the link layer and the framer, checked against `docs/generated/link_tour/`: every byte
//! comes from a real framer and a real hello.

#[test]
fn book_output_packing() {
    book_outputs::check("link_tour/packing.txt", &link_tour::packing());
}

#[test]
fn book_output_hellos() {
    book_outputs::check("link_tour/hellos.txt", &link_tour::hellos());
}

#[test]
fn book_output_mismatch() {
    book_outputs::check("link_tour/mismatch.txt", &link_tour::mismatch());
}

#[test]
fn book_output_udp_prefix() {
    book_outputs::check("link_tour/udp_prefix.txt", &link_tour::udp_prefix());
}

#[test]
fn book_output_frames_svg() {
    book_outputs::check("link_tour/frames.svg", &link_tour::frames_svg());
}

#[test]
fn book_output_can_split() {
    book_outputs::check("link_tour/can_split.txt", &link_tour::can_split());
}
