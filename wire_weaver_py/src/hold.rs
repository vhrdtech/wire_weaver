//! Holds on trait levels (SRV-118): `with dev.motor.hold("bench") as hold: ...`.

use crate::convert::to_value;
use crate::locked::Locked;
use crate::tree::Property;
use crate::{Conn, HoldLost, WireWeaverError, client_err};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};
use std::sync::{Arc, Mutex};
use wire_weaver_client::ww_client_server::hold::{HoldEnd, HoldEvent, HoldStateOwned, Millis};
use wire_weaver_client::{DynResource, PreparedHold};

/// `HoldLost` with when and why.
pub(crate) fn lost_error(py: Python<'_>, lost: &wire_weaver_client::HoldLost) -> PyErr {
    let err = HoldLost::new_err(lost.to_string());
    let value = err.value(py);
    // `setattr` on a freshly made exception can't fail
    _ = value.setattr("level", lost.level());
    _ = value.setattr("ago", lost.ago().as_secs_f64());
    err
}

/// A hold on a level, from `node.hold(who)`: taken by `with` or `take()`.
///
/// Once it is lost, the next call or write on the level raises `HoldLost`, and so do `feed()` and `check()`. Dropped
/// without `close()` or `leave()`, it ends as lost.
#[pyclass(module = "wire_weaver", frozen)]
pub struct Hold {
    res: DynResource,
    conn: Arc<Conn>,
    who: String,
    time: Option<Millis<u32>>,
    auto_feed: bool,
    taken: Mutex<Option<Arc<wire_weaver_client::Hold>>>,
}

impl Hold {
    pub(crate) fn new(
        res: DynResource,
        conn: Arc<Conn>,
        who: String,
        time: Option<f64>,
        auto_feed: bool,
    ) -> PyResult<Self> {
        Ok(Hold {
            res,
            conn,
            who,
            time: time.map(millis).transpose()?,
            auto_feed,
            taken: Mutex::new(None),
        })
    }

    fn prepared(&self) -> PyResult<PreparedHold> {
        let cmd = self.conn.client.cmd();
        self.res.prepare_hold(cmd, &self.who).map_err(client_err)
    }

    fn held(&self, py: Python<'_>) -> PyResult<Arc<wire_weaver_client::Hold>> {
        let held = self.taken.locked(py).clone();
        held.ok_or_else(|| {
            WireWeaverError::new_err(format!(
                "the hold on '{}' is not taken: use `with`, or take()",
                self.res.path()
            ))
        })
    }

    /// Lets go of a taken hold: no sign of life goes out from here on, also while another thread still uses it.
    fn let_go(&self, py: Python<'_>) -> Option<Arc<wire_weaver_client::Hold>> {
        let hold = self.taken.locked(py).take()?;
        hold.stop_feeding();
        Some(hold)
    }

    /// Ends a taken hold as `how`. One that another thread uses at this moment ends as lost instead: once that thread is
    /// done, or its time ran out.
    fn end(&self, py: Python<'_>, how: HoldEnd) -> PyResult<()> {
        let Some(hold) = self.let_go(py) else {
            return Ok(());
        };
        let Some(hold) = Arc::into_inner(hold) else {
            return Err(WireWeaverError::new_err(format!(
                "another thread used the hold on '{}' at its end, so it ends as lost: let that thread finish first",
                self.res.path()
            )));
        };
        let ended = py.detach(|| {
            hold.check()?;
            hold.end(how).blocking_send()
        });
        match ended.map_err(client_err)? {
            HoldStateOwned::Ended { record }
                if matches!(record.event, HoldEvent::Closed | HoldEvent::Left) =>
            {
                Ok(())
            }
            // it was over before the end arrived
            _ => Err(HoldLost::new_err(format!(
                "the hold on '{}' was lost before it was ended",
                self.res.path()
            ))),
        }
    }
}

/// Seconds as a hold time.
fn millis(seconds: f64) -> PyResult<Millis<u32>> {
    let millis = (seconds * 1000.0).round();
    if !(1.0..=f64::from(u32::MAX)).contains(&millis) {
        return Err(PyValueError::new_err(format!(
            "time: {seconds} s is no hold time, it takes seconds from 0.001"
        )));
    }
    // in the range of a u32, checked above
    Ok(Millis::new(millis as u32))
}

fn seconds(time: u32) -> f64 {
    f64::from(time) / 1000.0
}

#[pymethods]
impl Hold {
    /// Take the hold. Raises `RemoteError` with `common["InUse"]` while another program has it.
    fn take(&self, py: Python<'_>) -> PyResult<()> {
        if self.taken.locked(py).is_some() {
            return Err(WireWeaverError::new_err(format!(
                "the hold on '{}' is taken already",
                self.res.path()
            )));
        }
        let mut hold = self.prepared()?;
        if let Some(time) = self.time {
            hold = hold.time(time);
        }
        if self.auto_feed {
            hold = hold.auto_feed();
        }
        let hold = py.detach(|| hold.blocking_take()).map_err(client_err)?;
        *self.taken.locked(py) = Some(Arc::new(hold));
        Ok(())
    }

    /// The hold time in force, in seconds.
    #[getter]
    fn time(&self, py: Python<'_>) -> PyResult<f64> {
        Ok(seconds(self.held(py)?.time().get()))
    }

    /// A sign of life, every quarter of `time` for a hold with `auto_feed=False`. Raises `HoldLost` once it is lost.
    fn feed(&self, py: Python<'_>) -> PyResult<()> {
        let hold = self.held(py)?;
        py.detach(move || hold.blocking_alive()).map_err(client_err)
    }

    /// Raises `HoldLost` when the hold is lost. Sends nothing.
    fn check(&self, py: Python<'_>) -> PyResult<()> {
        self.held(py)?.check().map_err(client_err)
    }

    /// This program's own values for its loss: `hold.values([(dev.channel[0].voltage, Q("0 V"))])`. The device writes
    /// them, in this order, when it takes the program for lost; the values the API declares come after them and win. An
    /// empty list takes them back. Raises `WireWeaverError` naming the ones the device doesn't keep.
    fn values(
        &self,
        py: Python<'_>,
        writes: Vec<(PyRef<'_, Property>, Bound<'_, PyAny>)>,
    ) -> PyResult<()> {
        let hold = self.held(py)?;
        let cmd = self.conn.client.cmd();
        let mut held = Vec::with_capacity(writes.len());
        let mut paths = Vec::with_capacity(writes.len());
        for (property, value) in &writes {
            let value = to_value(value, &property.ty(), property.res.bundle())?;
            let write = property.res.held_write(cmd, &hold, &value);
            held.push(write.map_err(client_err)?);
            paths.push(property.res.path().to_string());
        }
        let kept = py.detach(move || hold.values(held).blocking_send());
        let kept = kept.map_err(client_err)?;
        if kept.refused.is_empty() && kept.more.get().0 == 0 {
            return Ok(());
        }
        let mut refused: Vec<String> = kept
            .refused
            .iter()
            .map(|refused| {
                let path = paths.get(refused.index.get().0 as usize);
                let path = path.map_or("a write that was not asked for", String::as_str);
                format!("{path}: {:?}", refused.error.kind)
            })
            .collect();
        if kept.more.get().0 > 0 {
            refused.push(format!("and {} more", kept.more.get().0));
        }
        Err(WireWeaverError::new_err(format!(
            "the device doesn't keep all the values: {}",
            refused.join(", ")
        )))
    }

    /// Who holds the level, on which terms, and what happened there last. Takes nothing. A `dict`: `holder`, `last`
    /// (`event`, `who`, `ago` in seconds, `progress`) and, where the level can be held, `required`, `keep_going`,
    /// `time`, `time_max`, `without_host`.
    fn describe<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let description = self.prepared()?.describe();
        let description = py
            .detach(|| description.blocking_send())
            .map_err(client_err)?;
        let out = PyDict::new(py);
        out.set_item("holder", description.holder)?;
        let last = match description.last {
            Some(record) => {
                let last = PyDict::new(py);
                last.set_item("event", format!("{:?}", record.event))?;
                last.set_item("who", record.who)?;
                last.set_item("ago", seconds(record.ago.get().0))?;
                last.set_item("progress", format!("{:?}", record.progress))?;
                Some(last)
            }
            None => None,
        };
        out.set_item("last", last)?;
        if let Some(terms) = description.terms {
            out.set_item("required", terms.required)?;
            out.set_item("keep_going", terms.keep_going)?;
            out.set_item("time", seconds(terms.time.get().0))?;
            out.set_item("time_max", seconds(terms.time_max.get().0))?;
            out.set_item("without_host", format!("{:?}", terms.without_host))?;
        }
        Ok(out)
    }

    /// End the hold: this program is done. Nothing happens when it isn't taken. Raises `HoldLost` when it was lost
    /// before.
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        self.end(py, HoldEnd::Closed)
    }

    /// End the hold and keep the outputs as they are, nobody watches them from here on. Raises where the API doesn't
    /// allow that; the hold is then lost.
    fn leave(&self, py: Python<'_>) -> PyResult<()> {
        self.end(py, HoldEnd::Leave)
    }

    fn __enter__(slf: Py<Self>, py: Python<'_>) -> PyResult<Py<Self>> {
        slf.get().take(py)?;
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
            self.close(py)?;
        }
        Ok(false)
    }

    /// The level and the time, never the token.
    fn __repr__(&self, py: Python<'_>) -> String {
        let state = match self.taken.locked(py).as_ref() {
            Some(_) => "taken",
            None => "not taken",
        };
        format!(
            "<hold on '{}' for {:?}, {state}>",
            self.res.path(),
            self.who
        )
    }
}
