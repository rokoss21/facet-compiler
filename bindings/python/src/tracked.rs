use super::*;
use facet_compiler::{ConfirmedOutcome, OperationLedger, WriteSession};

#[pyclass(name = "WriteSession", module = "facet_runtime")]
pub(super) struct Session {
    pub(super) session: WriteSession,
    pub(super) callbacks: Option<(Py<PyAny>, Py<PyAny>)>,
    pub(super) cancel: Cancellation,
}

#[pymethods]
impl Session {
    #[getter]
    fn cancellation(&self) -> Stop {
        Stop(self.cancel.clone())
    }

    fn execution_bytes<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyBytes>> {
        let bytes = self.session.execution_bytes().map_err(diagnostic)?;
        Ok(PyBytes::new(py, &bytes))
    }

    #[pyo3(signature=(name, arguments, *, recording=None))]
    fn guarded_invoke<'py>(
        &mut self,
        py: Python<'py>,
        name: &str,
        arguments: &Bound<'py, PyBytes>,
        recording: Option<&Bound<'py, PyBytes>>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let (record, confirm) = self.callbacks.take().ok_or_else(consumed)?;
        let bytes = arguments.as_bytes();
        let recording = recording.map(|raw| raw.as_bytes());
        let result = py
            .detach(|| {
                let log = |event: &facet_compiler::GuardDecision| acknowledge(&record, event);
                let receipt = |key: &str, attempt: i64| {
                    Python::try_attach(|py| {
                        let receipt = confirm.call1(py, (key, attempt)).ok()?;
                        match receipt.extract::<String>(py).ok()?.as_str() {
                            "succeeded" => Some(ConfirmedOutcome::Succeeded),
                            "failed_confirmed" => Some(ConfirmedOutcome::FailedConfirmed),
                            _ => None,
                        }
                    })
                    .flatten()
                };
                match recording {
                    Some(raw) => self
                        .session
                        .guarded_invoke_recorded(name, bytes, raw, log, receipt),
                    None => self.session.guarded_invoke(name, bytes, log, receipt),
                }
            })
            .map_err(diagnostic)?;
        encode(py, &result)
    }
}

#[pyfunction]
#[pyo3(signature=(path, *, scope_hash, budget))]
fn create_ledger(py: Python<'_>, path: PathBuf, scope_hash: &str, budget: i64) -> PyResult<()> {
    py.detach(|| OperationLedger::create(&path, scope_hash, budget).map(drop))
        .map_err(|e| diagnostic(e.into()))
}

/// Only after the host has stopped all workers using this store.
#[pyfunction]
#[pyo3(signature=(path, *, scope_hash, budget))]
fn recover_quiescent(
    py: Python<'_>,
    path: PathBuf,
    scope_hash: &str,
    budget: i64,
) -> PyResult<usize> {
    py.detach(|| OperationLedger::open(&path, scope_hash, budget)?.recover_quiescent())
        .map_err(|e| diagnostic(e.into()))
}

#[pyfunction]
#[pyo3(signature=(path, *, scope_hash, budget, operation_id))]
fn ledger_attempts<'py>(
    py: Python<'py>,
    path: PathBuf,
    scope_hash: &str,
    budget: i64,
    operation_id: &str,
) -> PyResult<Bound<'py, PyBytes>> {
    let attempts = py
        .detach(|| OperationLedger::open(&path, scope_hash, budget)?.attempts(operation_id))
        .map_err(|e| diagnostic(e.into()))?;
    let items = attempts.into_iter().map(|a| serde_json::json!({
        "id": a.id, "charge": a.charge, "states": a.states, "outcome": a.outcome, "denial": a.denial,
    })).collect();
    encode(py, &serde_json::Value::Array(items))
}

#[pyfunction]
#[pyo3(signature=(path, *, scope_hash, budget, run_id, turn, call_id))]
fn attempt_evidence<'py>(
    py: Python<'py>,
    path: PathBuf,
    scope_hash: &str,
    budget: i64,
    run_id: &str,
    turn: u64,
    call_id: &str,
) -> PyResult<Bound<'py, PyBytes>> {
    let bytes = py
        .detach(|| {
            OperationLedger::open(&path, scope_hash, budget)?
                .attempt_evidence_bytes(run_id, turn, call_id)
        })
        .map_err(|e| diagnostic(e.into()))?;
    Ok(PyBytes::new(py, &bytes))
}

pub(super) fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Session>()?;
    m.add_function(wrap_pyfunction!(create_ledger, m)?)?;
    m.add_function(wrap_pyfunction!(recover_quiescent, m)?)?;
    m.add_function(wrap_pyfunction!(ledger_attempts, m)?)?;
    m.add_function(wrap_pyfunction!(attempt_evidence, m)?)?;
    Ok(())
}
