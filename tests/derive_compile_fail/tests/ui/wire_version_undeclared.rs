// trybuild's project declares no wire line: the macro refuses to make one up
const WIRE: ww_api::ww_version::WireVersion = ww_api::wire_version!();

fn main() {
    let _ = WIRE;
}
