// what `#[ww_trait]` makes of `#[safe(Voltage::bounded(6000))] property!(rw voltage: Voltage)`: a value out of the
// property's bounds (API-85)
use lifecycle_api::Voltage;

pub const SUPPLY_SAFE_VOLTAGE_LOST: Voltage = Voltage::bounded(6000);

fn main() {}
