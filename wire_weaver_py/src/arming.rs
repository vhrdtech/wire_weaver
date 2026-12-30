//! `with level.arm("name")`: a level this program has armed (SRV-122), through
//! [Arming](wire_weaver_client::ww_arming::Arming).

use crate::locked::Locked;
use crate::{ArmingLost, Conn, WireWeaverError, client_err};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyTuple;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use wire_weaver_client::ww_arming::{End, Ended};
use wire_weaver_client::ww_client_server::ErrorKindOwned;
use wire_weaver_client::ww_si::Millis;
use wire_weaver_client::{ArmingLoss, DynResource, Error};

/// `ArmingLost` with when and why.
pub(crate) fn lost_error(py: Python<'_>, lost: &wire_weaver_client::ArmingLost) -> PyErr {
    let err = ArmingLost::new_err(lost.to_string());
    let value = err.value(py);
    let (why, failed) = match lost.why() {
        ArmingLoss::Ended(end) => (ended_name(end.why), Some(end.failed.get().0)),
        ArmingLoss::Unknown => ("unknown_id", None),
        ArmingLoss::Silent { .. } => ("silent", None),
        _ => ("other", None),
    };
    // `setattr` on a freshly made exception can't fail
    _ = value.setattr("level", lost.level());
    _ = value.setattr("ago", lost.ago().as_secs_f64());
    _ = value.setattr("why", why);
    _ = value.setattr("failed", failed);
    err
}

fn ended_name(why: Ended) -> &'static str {
    match why {
        Ended::Closed => "closed",
        Ended::TimeOver => "time_over",
        Ended::Lost => "lost",
        Ended::Stopped => "stopped",
        Ended::Left => "left",
        Ended::GoingDown => "going_down",
        Ended::Start => "start",
        Ended::Unknown(_) => "other",
    }
}

/// A level for people, the API's root by name.
fn name(res: &DynResource) -> &str {
    match res.path() {
        "" => "the API root",
        path => path,
    }
}

/// Refuses a hold on a level that the device arms instead. Where the level mounts the trait, the device is asked: a
/// firmware that still serves holds there goes on serving them. The link answers that, also for a level in a slot that is
/// empty now: the level itself says whether it is there.
pub(crate) fn refuse_hold(py: Python<'_>, res: &DynResource, conn: &Conn) -> PyResult<()> {
    if !res.can_arm() {
        return Ok(());
    }
    let armed = || {
        WireWeaverError::new_err(format!(
            "'{}' is armed through the trait Arming, it takes no hold: use arm(who)",
            name(res)
        ))
    };
    let cmd = conn.client.cmd();
    let described = res.prepare_hold(cmd, "").map_err(client_err)?.describe();
    match py.detach(|| described.blocking_send()) {
        Ok(description) if description.terms.is_some() => return Ok(()),
        Ok(_) => {}
        Err(Error::RemoteError(e)) if matches!(e.kind, ErrorKindOwned::OperationNotSupported) => {}
        Err(e) => return Err(client_err(e)),
    }
    // an API that only names the trait has no such property
    let state = res.arming().and_then(|arming| arming.child("state").ok());
    if let Some(state) = state {
        py.detach(|| state.read_blocking(cmd, None))
            .map_err(client_err)?;
    }
    Err(armed())
}

/// Seconds as the time of an arming.
fn millis(seconds: f64) -> PyResult<Millis<u32>> {
    let millis = (seconds * 1000.0).round();
    if !(1.0..=f64::from(u32::MAX)).contains(&millis) {
        return Err(PyValueError::new_err(format!(
            "time: {seconds} s is no arming time, it takes seconds from 0.001"
        )));
    }
    // in the range of a u32, checked above
    Ok(Millis::new(millis as u32))
}

/// How [Armed::disarm] ends an arming.
fn end(how: &str) -> PyResult<End> {
    match how {
        "closed" => Ok(End::Closed),
        "leave" => Ok(End::Leave),
        "lost" => Ok(End::Lost),
        _ => Err(PyValueError::new_err(format!(
            "how: {how:?} is no end of an arming, it takes \"closed\", \"leave\" or \"lost\""
        ))),
    }
}

/// A level this program has armed, from `node.arm(who)`.
///
/// Once it is lost, the next call or write on the level raises `ArmingLost`, and so do `ping()` and `check()`. Dropped
/// without `disarm()`, it ends as lost.
#[pyclass(module = "wire_weaver", frozen)]
pub struct Armed {
    level: String,
    who: String,
    armed: Mutex<Option<Arc<wire_weaver_client::Armed>>>,
    /// A `with` block is open
    entered: AtomicBool,
    /// Keeps the link for as long as this lives; after `armed`, whose drop still has to send over it
    _conn: Arc<Conn>,
}

impl Armed {
    /// Arms the level of `res` for the program named `who`.
    pub(crate) fn arm(
        py: Python<'_>,
        res: &DynResource,
        conn: &Arc<Conn>,
        who: &str,
        time: Option<f64>,
        auto_ping: bool,
    ) -> PyResult<Self> {
        if !res.can_arm() {
            let held = res
                .item()
                .and_then(|item| item.lifecycle(res.bundle()))
                .is_some_and(|decl| decl.hold.is_some());
            let hint = if held {
                "; it takes holds: use hold(who)"
            } else {
                ""
            };
            return Err(WireWeaverError::new_err(format!(
                "'{}' can't be armed, the device serves no ww_arming::Arming there{hint}",
                name(res)
            )));
        }
        let time = time.map(millis).transpose()?;
        let mut prepared = res
            .prepare_arm(conn.client.cmd(), who)
            .map_err(client_err)?;
        if let Some(time) = time {
            prepared = prepared.time(time);
        }
        if auto_ping {
            prepared = prepared.auto_ping();
        }
        let armed = py.detach(|| prepared.blocking_send()).map_err(client_err)?;
        Ok(Armed {
            level: name(res).to_owned(),
            who: who.to_owned(),
            armed: Mutex::new(Some(Arc::new(armed))),
            entered: AtomicBool::new(false),
            _conn: conn.clone(),
        })
    }

    fn get(&self, py: Python<'_>) -> PyResult<Arc<wire_weaver_client::Armed>> {
        let armed = self.armed.locked(py).clone();
        armed.ok_or_else(|| {
            WireWeaverError::new_err(format!(
                "'{}' is disarmed: arm it again with arm(who)",
                self.level
            ))
        })
    }

    /// Lets go of the arming: no ping goes out from here on, also while another thread still uses it.
    fn let_go(&self, py: Python<'_>) -> Option<Arc<wire_weaver_client::Armed>> {
        let armed = self.armed.locked(py).take()?;
        armed.stop_pinging();
        Some(armed)
    }

    /// Ends the arming as `how`. One that another thread uses at this moment ends as lost instead: once that thread is
    /// done, or its time ran out.
    fn end(&self, py: Python<'_>, how: End) -> PyResult<()> {
        let Some(armed) = self.let_go(py) else {
            return Ok(());
        };
        let Some(armed) = Arc::into_inner(armed) else {
            return Err(WireWeaverError::new_err(format!(
                "another thread used the arming of '{}' at its end, so it ends as lost: let that thread finish first",
                self.level
            )));
        };
        py.detach(|| {
            armed.check()?;
            armed.disarm(how).blocking_send()
        })
        .map_err(client_err)
    }
}

#[pymethods]
impl Armed {
    /// The time in force, in seconds: the device waits this long for a ping.
    #[getter]
    fn time(&self, py: Python<'_>) -> PyResult<f64> {
        Ok(f64::from(self.get(py)?.time().get()) / 1000.0)
    }

    /// Whether the outputs stay on when this program is gone, as a person chose on the device.
    #[getter]
    fn keeps_going(&self, py: Python<'_>) -> PyResult<bool> {
        Ok(self.get(py)?.keeps_going())
    }

    /// A sign of life, every quarter of `time` for a level armed with `auto_ping=False`. Raises `ArmingLost` once it is
    /// lost.
    fn ping(&self, py: Python<'_>) -> PyResult<()> {
        let armed = self.get(py)?;
        py.detach(move || armed.blocking_alive())
            .map_err(client_err)
    }

    /// Raises `ArmingLost` when the arming is lost. Sends nothing.
    fn check(&self, py: Python<'_>) -> PyResult<()> {
        self.get(py)?.check().map_err(client_err)
    }

    /// End the arming: `how="closed"` when this program is done, `"leave"` to keep the outputs as they are, nobody
    /// watches them from here on, `"lost"` to have the device take the program for gone. Nothing happens when it is
    /// disarmed already. Raises `ArmingLost` when it was lost before, and `RemoteError` where the level must not run
    /// without a program and `how` is `"leave"`: the arming then ends as lost.
    #[pyo3(signature = (how="closed"))]
    fn disarm(&self, py: Python<'_>, how: &str) -> PyResult<()> {
        self.end(py, end(how)?)
    }

    fn __enter__(slf: Py<Self>, py: Python<'_>) -> PyResult<Py<Self>> {
        let this = slf.get();
        this.get(py)?;
        if this.entered.swap(true, Ordering::Relaxed) {
            return Err(WireWeaverError::new_err(format!(
                "'{}' is armed in a `with` block already",
                this.level
            )));
        }
        Ok(slf)
    }

    /// Closed at a normal end of the block, lost at an exception.
    #[pyo3(signature = (*args))]
    fn __exit__(&self, py: Python<'_>, args: &Bound<'_, PyTuple>) -> PyResult<bool> {
        let raised = args.get_item(0).is_ok_and(|ty| !ty.is_none());
        if raised {
            // dropped, it ends as lost
            drop(self.let_go(py));
        } else {
            self.end(py, End::Closed)?;
        }
        Ok(false)
    }

    /// The level and the program, never the id.
    fn __repr__(&self, py: Python<'_>) -> String {
        let state = match self.armed.locked(py).as_ref() {
            Some(_) => "armed",
            None => "disarmed",
        };
        format!("<arming of '{}' for {:?}, {state}>", self.level, self.who)
    }
}
