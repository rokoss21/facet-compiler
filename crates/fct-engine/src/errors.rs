use thiserror::Error;

pub(crate) fn document_edition(doc: &fct_ast::FacetDocument) -> EngineResult<fct_ast::Edition> {
    doc.edition()
        .map_err(|message| EngineError::ConstraintViolation {
            message: message.into(),
        })
}

/// Native host diagnostics, not language or journal codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, Error)]
#[error("host action limit: {self:?}")]
#[serde(rename_all = "snake_case")]
pub enum ActionLimit {
    CallsPerTurn,
    PayloadBytes,
    ResultBytes,
    ActionTimeout,
    Cancelled,
    HandlerBusy,
}

#[derive(Error, Debug)]
pub enum EngineError {
    #[error(transparent)]
    ActionLimit(#[from] ActionLimit),
    #[error("invalid logical operation context or unsupported edition")]
    InvalidOperationContext,
    #[error("duplicate operation; check the previous outcome before retrying")]
    DuplicateOperation,
    #[error("human approval already consumed; request a new approval")]
    ApprovalConsumed,
    #[error("operation conflict: the original proposal does not match")]
    OperationConflict,
    #[error("operation claim limit reached; no entry was evicted")]
    OperationStoreFull,
    #[error("operation ledger unavailable or incompatible; stop execution")]
    LedgerUnavailable,
    #[error("operation ledger busy; no permission to enter a handler")]
    LedgerBusy,
    #[error("operation ledger full; preserve the store and restore capacity")]
    LedgerFull,
    #[error("no matching confirmed failure with retry capacity")]
    RetryRejected,
    #[error("operation ledger transition rejected; check the current state")]
    LedgerStateMismatch,
    #[error("operation outcome unknown; reconcile before continuing")]
    LedgerOutcomeUnknown,
    #[error("host confirmed absence of the requested effect")]
    OperationFailedConfirmed,
    #[error("insufficient operation budget")]
    InsufficientBudget,

    #[error(transparent)]
    Render(#[from] crate::render::RenderError),

    #[error("Invalid arguments for {name}: {violation}")]
    InvalidArguments {
        name: String,
        violation: fct_validator::ToolViolation,
    },

    #[error("handler_failed for {name}: effect unknown; reconcile before retrying")]
    HandlerFailed { name: String },

    #[error("Invalid result from {name}: {violation}")]
    InvalidResult {
        name: String,
        violation: fct_validator::ToolViolation,
    },

    #[error("JSON serialization error: {0}")]
    JsonError(#[from] serde_json::Error),
    #[error("F505: Cyclic dependency detected in variable graph: {cycle}")]
    CyclicDependency { cycle: String },

    #[error("F401: Variable not found: {var}")]
    VariableNotFound { var: String },

    #[error("F405: Invalid variable path (missing field): {path}")]
    InvalidVariablePath { path: String },

    #[error("F453: Runtime input validation failed: {message}")]
    InputValidationFailed { message: String },

    #[error("F451: Type mismatch: {message}")]
    TypeMismatch { message: String },

    #[error("F452: Constraint violation: {message}")]
    ConstraintViolation { message: String },

    #[error("F456: Invalid or missing effect declaration: {message}")]
    InvalidEffectDeclaration { message: String },

    #[error("F454: Policy denied operation: {name}")]
    PolicyDenied { name: String },

    #[error("F455: Guard undecidable for operation: {name}")]
    GuardUndecidable { name: String },

    #[error("F801: Runtime I/O prohibited in pure mode: tool_call {name}")]
    ToolIoProhibited { name: String },

    #[error("F902: Compute gas exhausted (limit: {limit})")]
    GasExhausted { limit: usize },

    #[error("F801: Lens execution failed: {message}")]
    LensExecutionFailed { message: String },

    #[error("F802: Unknown lens: {name}")]
    UnknownLens { name: String },

    #[error("F901: Critical sections exceed budget (budget: {budget}, required: {required})")]
    BudgetExceeded { budget: usize, required: usize },

    #[error("F803: Execution error: {message}")]
    ExecutionError { message: String },
}

pub(crate) fn lens_failure(name: &str, error: fct_std::LensError) -> EngineError {
    match error {
        fct_std::LensError::InvalidReplacement => EngineError::ConstraintViolation {
            message: error.to_string(),
        },
        _ => EngineError::LensExecutionFailed {
            message: format!("Lens '{name}' failed: {error}"),
        },
    }
}

pub type EngineResult<T> = Result<T, EngineError>;
