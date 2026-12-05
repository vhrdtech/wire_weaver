// the only argument is `root = ".."`
const WIRE: ww_api::ww_version::WireVersion = ww_api::wire_version!(line = "w1.0");

fn main() {
    let _ = WIRE;
}
