// `Bounded::unbounded` takes a list of any length: there is no longest request to compute (CLT-117)
wire_weaver::ww_codegen!(bounded_api :: Bounded, client = "requests", slot_len = "auto");

fn main() {
    let _ = SLOT_LEN;
}
