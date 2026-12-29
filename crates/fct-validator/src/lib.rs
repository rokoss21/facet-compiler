//! # FACET Validator Module
//!
//! This module provides comprehensive validation functionality for the FACET language compiler.
//! It ensures that parsed AST structures conform to the FACET Type System (FTS), validate
//! dependencies, detect circular imports, and enforce semantic correctness.
//!
//! ## Features
//!
//! - **Type System Validation**: Complete FACET Type System (FTS) implementation with primitive, composite, and multimodal types
//! - **Dependency Analysis**: Import resolution and circular dependency detection
//! - **Semantic Validation**: Forward reference detection, type inference, and constraint checking
//! - **Error Recovery**: Detailed error reporting with specific error codes and locations
//! - **Extensible Architecture**: Pluggable validation rules and custom constraint support
//!
//! ## Validate a resolved document
//!
//! ```rust
//! use fct_resolver::{Resolver, ResolverConfig};
//! use fct_validator::validate_document;
//!
//! let mut resolver = Resolver::new(ResolverConfig::default());
//! let phase1 = resolver.resolve_phase1("@user\n  content: \"Hello\"\n").unwrap();
//! validate_document(&phase1.resolved_ast).unwrap();
//! ```
//!
//! ## Select a profile
//!
//! ```rust
//! use fct_resolver::{Resolver, ResolverConfig};
//! use fct_validator::{validate_document_with_profile, ValidationError, ValidationProfile};
//!
//! let mut resolver = Resolver::new(ResolverConfig::default());
//! let doc = resolver.resolve_phase1("@vars\n  city: @input(type=\"string\")\n").unwrap().resolved_ast;
//! validate_document_with_profile(&doc, ValidationProfile::Hypervisor).unwrap();
//! assert!(matches!(
//!     validate_document_with_profile(&doc, ValidationProfile::Core),
//!     Err(ValidationError::ProfileViolation { .. })
//! ));
//! ```
//!
//! ## Error Codes
//!
//! Validation errors use FACET standard codes plus namespaced host diagnostics:
//! - **F401**: Variable not found
//! - **X.validator.TYPE_INFERENCE**: Type inference failed
//! - **X.validator.FORWARD_REFERENCE**: Forward reference detected
//! - **F451**: Type mismatch
//! - **F452**: Constraint violation
//! - **F453**: Input validation failed
//! - **F601**: Import not found
//! - **F602**: Circular import detected
//! - **F802**: Unknown lens
//!
//! For more details on the FACET Type System, see the `types` module.

use fct_ast::FacetDocument;

// Module declarations
pub mod checker;
pub mod constraints;
mod contract;
pub mod errors;
mod interface;
mod refinement;
pub mod types;

// Re-export public API
pub use checker::{runtime_value_matches_type, TypeChecker, ValidationProfile};
pub use constraints::TypeConstraints;
pub use contract::{
    document_edition, is_valid_effect_class, type_node_to_json_schema, ToolContract,
};
pub use errors::{ValidationError, ValidationResult};
pub use interface::{
    validate_json_domain, validate_tool_arguments, validate_tool_result, ToolViolation,
};
pub use types::{
    AudioType, EmbeddingType, FacetType, ImageType, MultimodalType, PrimitiveType, StructField,
};

// Variable type declarations
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VarTypeDecl {
    pub var_type: FacetType,
    pub constraints: Option<TypeConstraints>,
}

/// Configuration for validator behavior
#[derive(Debug, Clone)]
pub struct ValidatorConfig {
    pub strict_type_checking: bool,
    pub circular_import_detection: bool,
}

impl Default for ValidatorConfig {
    fn default() -> Self {
        Self {
            strict_type_checking: false,
            circular_import_detection: true,
        }
    }
}

impl ValidatorConfig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_strict_type_checking(mut self, enabled: bool) -> Self {
        self.strict_type_checking = enabled;
        self
    }

    pub fn with_circular_import_detection(mut self, enabled: bool) -> Self {
        self.circular_import_detection = enabled;
        self
    }
}

/// Main validation function - validates a complete FACET document
///
/// This is the primary entry point for document validation. It performs
/// comprehensive validation including type checking, import resolution,
/// and semantic validation.
///
/// # Arguments
/// * `doc` - The parsed FACET document to validate
///
/// # Returns
/// * `Ok(())` - Document is fully valid
/// * `Err(ValidationError)` - Specific validation error
///
/// # Examples
///
/// ```rust
/// use fct_resolver::{Resolver, ResolverConfig};
/// use fct_validator::validate_document;
///
/// let mut resolver = Resolver::new(ResolverConfig::default());
/// let doc = resolver.resolve_phase1("@context\n  budget: -1\n").unwrap().resolved_ast;
/// assert!(validate_document(&doc).is_err());
/// ```
pub fn validate_document(doc: &FacetDocument) -> ValidationResult<()> {
    let mut checker = TypeChecker::new();
    checker.validate(doc)
}

pub fn validate_document_with_profile(
    doc: &FacetDocument,
    profile: ValidationProfile,
) -> ValidationResult<()> {
    let mut checker = TypeChecker::new().with_profile(profile);
    checker.validate(doc)
}

/// Compatibility entry point. The configuration flags are currently ignored;
/// use [validate_document_with_profile] to choose Core or Hypervisor.
///
/// ```rust
/// use fct_resolver::{Resolver, ResolverConfig};
/// use fct_validator::{ValidatorConfig, validate_document_with_config};
///
/// let mut resolver = Resolver::new(ResolverConfig::default());
/// let doc = resolver.resolve_phase1("@context\n  budget: 100\n").unwrap().resolved_ast;
/// validate_document_with_config(&doc, &ValidatorConfig::default()).unwrap();
/// ```
pub fn validate_document_with_config(
    doc: &FacetDocument,
    _config: &ValidatorConfig,
) -> ValidationResult<()> {
    // For now, just call the standard validation
    // In the future, this could use config to enable/disable certain checks
    validate_document(doc)
}

/// Legacy function for backward compatibility
///
/// Use `validate_document` instead. This function is deprecated but maintained
/// for compatibility with existing code.
#[deprecated(note = "Use validate_document instead")]
pub fn validate(doc: &FacetDocument) -> ValidationResult<()> {
    validate_document(doc)
}
