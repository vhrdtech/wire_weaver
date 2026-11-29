//! Link messages packed into USB packets and read back, the hello of each medium and the UDP frame prefix, on one
//! PC: `cargo run -p link_tour --example link_tour`.

fn main() {
    print!("{}", link_tour::transcript());
}
