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

create_exception!(facet_runtime, FacetError, PyException);

fn diagnostic(error: RuntimeError) -> PyErr {
    let code = match error {
        RuntimeError::Compile { code } => code.unwrap_or("compile"),
        RuntimeError::Context => "invalid_context",
        RuntimeError::Tool => "unavailable_tool",
        RuntimeError::Arguments => "invalid_arguments",
        RuntimeError::Result => "invalid_result",
        RuntimeError::Denied => "F454",
        RuntimeError::Undecidable => "F455",
        RuntimeError::Pure => "F801",
        RuntimeError::Limit(ActionLimit::Cancelled) => "cancelled",
        RuntimeError::Limit(_) => "action_limit",
        RuntimeError::Handler => "handler_failed",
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

#[pymethods]
impl Contract {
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

    /// The trusted host binds an observational function and a decision recorder once.
    #[pyo3(signature=(name, handler, *, record, scope_hash, actor_hash, intent_hash))]
    fn bind_read(
        &mut self,
        name: &str,
        handler: &Bound<'_, PyAny>,
        record: &Bound<'_, PyAny>,
        scope_hash: String,
        actor_hash: String,
        intent_hash: String,
    ) -> PyResult<Session> {
        let inspect = handler.py().import("inspect")?;
        for callback in [handler, record] {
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
        let handler = handler.clone().unbind();
        let limits = ActionLimits::default();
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
                let bytes = serde_json::to_vec(&args).map_err(|_| RuntimeError::Handler)?;
                Python::try_attach(|py| {
                    if stopped.is_cancelled() {
                        return Err(RuntimeError::Handler);
                    }
                    let returned = handler
                        .call1(py, (PyBytes::new(py, &bytes),))
                        .map_err(|_| RuntimeError::Handler)?;
                    let raw = returned
                        .bind(py)
                        .cast::<PyBytes>()
                        .map_err(|_| RuntimeError::Handler)?;
                    fct_adapter::decode_json(raw.as_bytes()).map_err(|_| RuntimeError::Handler)
                })
                .ok_or(RuntimeError::Handler)?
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
                self.session.guarded_invoke(name, arguments, |event| {
                    let Ok(bytes) = serde_json::to_vec(event) else {
                        return false;
                    };
                    Python::try_attach(|py| {
                        record
                            .call1(py, (PyBytes::new(py, &bytes),))
                            .is_ok_and(|ack| ack.bind(py).is(PyBool::new(py, true)))
                    })
                    .unwrap_or(false)
                })
            })
            .map_err(diagnostic)?;
        encode(py, &result)
    }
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
    m.add_function(wrap_pyfunction!(compile, m)?)?;
    m.add_function(wrap_pyfunction!(verify, m)?)?;
    m.add_function(wrap_pyfunction!(replay, m)?)?;
    Ok(())
}
