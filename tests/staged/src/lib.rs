//! Tests of `#[staged]` properties (API-66): writes wait in the device's shadows, a commit runs the handlers, at
//! once or at a shared time.

#[cfg(test)]
mod client_tests;
#[cfg(test)]
mod device_tests;
#[cfg(test)]
mod servers;
