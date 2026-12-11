// trybuild's project declares no wire line: a settings record needs a crate on w1.0 or later
#[derive(ww_settings::Settings)]
pub struct User {
    #[setting(slot = 0, default = false)]
    pub led_on: bool,
}

fn main() {}
