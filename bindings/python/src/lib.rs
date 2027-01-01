//! Thin native bindings. All policy, decoding, invocation and replay decisions stay in Rust.
use facet_compiler::{
    ActionLimit, ActionLimits, Cancellation, CompileOptions, ExecutionMode, ReadSession, Runtime,
    RuntimeError, TrustedScope,
};
use pyo3::{
    create_exception,
    exceptions::{PyException, PyTypeError, PyValueError},
    prelude::*,
    types::{PyBool, PyBytes},
};
use std::path::PathBuf;
mod tracked;

create_exception!(facet_runtime, FacetError, PyException);

fn diagnostic(error: RuntimeError) -> PyErr {
    let code = match error {
        RuntimeError::Compile { code } => code.unwrap_or("compile"),
        RuntimeError::Context => "invalid_context",
        RuntimeError::Tool => "unavailable_tool",
        RuntimeError::Schema => "invalid_schema",
        RuntimeError::Arguments => "invalid_arguments",
        RuntimeError::Result => "invalid_result",
        RuntimeError::Denied => "F454",
        RuntimeError::Undecidable => "F455",
        RuntimeError::Pure => "F801",
        RuntimeError::Limit(ActionLimit::Cancelled) => "cancelled",
        RuntimeError::Limit(_) => "action_limit",
        RuntimeError::Handler => "handler_failed",
        RuntimeError::Duplicate => "duplicate_operation",
        RuntimeError::Conflict => "operation_conflict",
        RuntimeError::Retry => "retry_rejected",
        RuntimeError::Budget => "insufficient_budget",
        RuntimeError::Ledger => "ledger_unavailable",
        RuntimeError::Unknown => "outcome_unknown",
        RuntimeError::FailedConfirmed => "failed_confirmed",
        RuntimeError::Evidence => "invalid_evidence",
        RuntimeError::Internal => "internal",
    };
    FacetError::new_err(code)
}

#[pyclass(name = "Contract", module = "facet_runtime")]
struct Contract(Option<Runtime>);

#[pyfunction]
#[pyo3(signature=(path, *, runtime_input=None, mode="pure"))]
fn compile(
    py: Python<'_>,
    path: PathBuf,
    runtime_input: Option<PathBuf>,
    mode: &str,
) -> PyResult<Contract> {
    let mode = match mode {
        "pure" => ExecutionMode::Pure,
        "exec" => ExecutionMode::Exec,
        _ => return Err(PyValueError::new_err("expected pure or exec")),
    };
    let options = CompileOptions {
        runtime_input: runtime_input.as_deref(),
        mode,
        ..Default::default()
    };
    let runtime = py
        .detach(|| facet_compiler::compile(&path, options))
        .map_err(diagnostic)?;
    Ok(Contract(Some(runtime)))
}

fn consumed() -> PyErr {
    FacetError::new_err("consumed")
}

fn synchronous(callbacks: &[&Bound<'_, PyAny>]) -> PyResult<()> {
    let inspect = callbacks[0].py().import("inspect")?;
    for callback in callbacks {
        if !callback.is_callable() {
            return Err(PyTypeError::new_err("expected synchronous callbacks"));
        }
        for test in [
            "iscoroutinefunction",
            "isasyncgenfunction",
            "isgeneratorfunction",
        ] {
            if inspect.call_method1(test, (callback,))?.is_truthy()?
                || inspect
                    .call_method1(test, (callback.getattr("__call__")?,))?
                    .is_truthy()?
            {
                return Err(PyTypeError::new_err("expected synchronous callbacks"));
            }
        }
    }

    Ok(())
}

fn invoke(
    handler: &Py<PyAny>,
    stopped: &Cancellation,
    args: serde_json::Value,
    key: Option<&str>,
) -> Result<serde_json::Value, RuntimeError> {
    let bytes = serde_json::to_vec(&args).map_err(|_| RuntimeError::Handler)?;
    Python::try_attach(|py| {
        if stopped.is_cancelled() {
            return Err(RuntimeError::Handler);
        }
        let data = PyBytes::new(py, &bytes);
        let returned = match key {
            Some(id) => handler.call1(py, (data, id)),
            None => handler.call1(py, (data,)),
        }
        .map_err(|_| RuntimeError::Handler)?;
        let raw = returned
            .bind(py)
            .cast::<PyBytes>()
            .map_err(|_| RuntimeError::Handler)?;
        if raw.as_bytes().len() > ActionLimits::default().max_result_bytes {
            return Err(RuntimeError::Handler);
        }
        fct_adapter::decode_json(raw.as_bytes()).map_err(|_| RuntimeError::Handler)
    })
    .ok_or(RuntimeError::Handler)?
}

#[pymethods]
impl Contract {
    /// Compare exported JSON Schema bytes with an exposed tool before binding.
    #[pyo3(signature=(name, input_schema, *, output_schema=None))]
    fn verify_tool_schema<'py>(
        &self,
        py: Python<'py>,
        name: &str,
        input_schema: &[u8],
        output_schema: Option<&[u8]>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let bytes = self
            .0
            .as_ref()
            .ok_or_else(consumed)?
            .verify_tool_schema(name, input_schema, output_schema)
            .map_err(diagnostic)?;
        Ok(PyBytes::new(py, &bytes))
    }

    fn request_bytes<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyBytes>> {
        let bytes = self
            .0
            .as_ref()
            .ok_or_else(consumed)?
            .request_bytes()
            .map_err(diagnostic)?;
        Ok(PyBytes::new(py, &bytes))
    }

    fn execution_bytes<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyBytes>> {
        let bytes = self
            .0
            .as_ref()
            .ok_or_else(consumed)?
            .execution_bytes()
            .map_err(diagnostic)?;
        Ok(PyBytes::new(py, &bytes))
    }

    /// One keyed write. Only the host may select the service, store or retry.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature=(name, handler, *, record, confirm, scope_hash, actor_hash, intent_hash, ledger, service, budget, charge, max_calls=1, retry_of=None))]
    fn bind_keyed_write(
        &mut self,
        name: &str,
        handler: &Bound<'_, PyAny>,
        record: &Bound<'_, PyAny>,
        confirm: &Bound<'_, PyAny>,
        scope_hash: String,
        actor_hash: String,
        intent_hash: String,
        ledger: PathBuf,
        service: String,
        budget: i64,
        charge: i64,
        max_calls: u32,
        retry_of: Option<i64>,
    ) -> PyResult<tracked::Session> {
        synchronous(&[handler, record, confirm])?;
        let handler = handler.clone().unbind();
        let limits = ActionLimits::default();
        let cancel = limits.cancellation.clone();
        let stopped = cancel.clone();
        let scope = TrustedScope {
            scope_hash,
            actor_hash,
            intent_hash,
        };
        let options = facet_compiler::WriteOptions {
            path: ledger,
            budget,
            charge,
            service,
            max_calls,
            retry_of,
        };
        let session = self
            .0
            .take()
            .ok_or_else(consumed)?
            .bind_keyed_write(name, scope, options, limits, move |args, key| {
                invoke(&handler, &stopped, args, Some(key))
            })
            .map_err(diagnostic)?;
        Ok(tracked::Session {
            session,
            cancel,
            callbacks: Some((record.clone().unbind(), confirm.clone().unbind())),
        })
    }

    /// The trusted host binds an observational function and a decision recorder once.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature=(name, handler, *, record, scope_hash, actor_hash, intent_hash, max_reads=1))]
    fn bind_read(
        &mut self,
        name: &str,
        handler: &Bound<'_, PyAny>,
        record: &Bound<'_, PyAny>,
        scope_hash: String,
        actor_hash: String,
        intent_hash: String,
        max_reads: usize,
    ) -> PyResult<Session> {
        synchronous(&[handler, record])?;
        let handler = handler.clone().unbind();
        let mut limits = ActionLimits::default();
        if !(1..=limits.max_calls_per_turn).contains(&max_reads) {
            return Err(diagnostic(RuntimeError::Limit(ActionLimit::CallsPerTurn)));
        }
        limits.max_calls_per_turn = max_reads;
        let cancel = limits.cancellation.clone();
        let stopped = cancel.clone();
        let scope = TrustedScope {
            scope_hash,
            actor_hash,
            intent_hash,
        };
        let session = self
            .0
            .take()
            .ok_or_else(consumed)?
            .bind_read(name, scope, limits, move |args| {
                invoke(&handler, &stopped, args, None)
            })
            .map_err(diagnostic)?;
        Ok(Session {
            session,
            record: Some(record.clone().unbind()),
            cancel,
        })
    }
}

#[pyclass(name = "ReadSession", module = "facet_runtime")]
struct Session {
    session: ReadSession,
    record: Option<Py<PyAny>>,
    cancel: Cancellation,
}

/// Separate handle: the session itself is exclusively borrowed during a call.
#[pyclass(name = "Cancellation", module = "facet_runtime", frozen)]
struct Stop(Cancellation);

#[pymethods]
impl Stop {
    fn cancel(&self) {
        self.0.cancel();
    }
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

    fn guarded_batch<'py>(
        &mut self,
        py: Python<'py>,
        raw: &Bound<'py, PyBytes>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let record = self.record.take().ok_or_else(consumed)?;
        let bytes = raw.as_bytes();
        let results = py
            .detach(|| {
                self.session
                    .guarded_batch(bytes, |event| acknowledge(&record, event))
            })
            .map_err(diagnostic)?;
        encode(py, &serde_json::Value::Array(results))
    }

    /// Raw bytes preserve duplicate keys until Rust validates the complete object.
    fn guarded_invoke<'py>(
        &mut self,
        py: Python<'py>,
        name: &str,
        arguments: &Bound<'py, PyBytes>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let record = self.record.take().ok_or_else(consumed)?;
        let arguments = arguments.as_bytes();
        // The bounded native worker must be able to acquire Python while we wait.
        let result = py
            .detach(|| {
                self.session
                    .guarded_invoke(name, arguments, |event| acknowledge(&record, event))
            })
            .map_err(diagnostic)?;
        encode(py, &result)
    }
}

fn acknowledge(record: &Py<PyAny>, event: &facet_compiler::GuardDecision) -> bool {
    let Ok(bytes) = serde_json::to_vec(event) else {
        return false;
    };
    Python::try_attach(|py| {
        record
            .call1(py, (PyBytes::new(py, &bytes),))
            .is_ok_and(|ack| ack.bind(py).is(PyBool::new(py, true)))
    })
    .unwrap_or(false)
}

fn encode<'py>(py: Python<'py>, value: &serde_json::Value) -> PyResult<Bound<'py, PyBytes>> {
    let bytes = serde_json::to_vec(value).map_err(|_| diagnostic(RuntimeError::Internal))?;
    Ok(PyBytes::new(py, &bytes))
}

#[pyfunction]
#[pyo3(signature=(path, *, expected_head, context=None, trust_policy=None))]
fn verify<'py>(
    py: Python<'py>,
    path: PathBuf,
    expected_head: &str,
    context: Option<(&str, &str)>,
    trust_policy: Option<PathBuf>,
) -> PyResult<Bound<'py, PyBytes>> {
    let report = py
        .detach(|| facet_compiler::verify(&path, context, expected_head, trust_policy.as_deref()))
        .map_err(diagnostic)?;
    encode(py, &report)
}

#[pyfunction]
#[pyo3(signature=(path, *, expected_head, snapshot, result=None))]
fn replay<'py>(
    py: Python<'py>,
    path: PathBuf,
    expected_head: &str,
    snapshot: &str,
    result: Option<PathBuf>,
) -> PyResult<Bound<'py, PyBytes>> {
    let report = py
        .detach(|| facet_compiler::replay(&path, expected_head, snapshot, result.as_deref()))
        .map_err(diagnostic)?;
    encode(py, &report)
}

#[pymodule]
fn facet_runtime(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add(
        "__version__",
        env!("CARGO_PKG_VERSION").replace("-alpha.", "a"),
    )?;
    m.add("compiler_version", env!("CARGO_PKG_VERSION"))?;
    m.add("FacetError", m.py().get_type::<FacetError>())?;
    m.add_class::<Contract>()?;
    m.add_class::<Session>()?;
    m.add_class::<Stop>()?;
    tracked::register(m)?;
    m.add_function(wrap_pyfunction!(compile, m)?)?;
    m.add_function(wrap_pyfunction!(verify, m)?)?;
    m.add_function(wrap_pyfunction!(replay, m)?)?;
    Ok(())
}
