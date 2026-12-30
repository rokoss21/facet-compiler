// ============================================================================
// LENS REGISTRY ADAPTER
// ============================================================================

//! Adapter for bridging fct-std LensRegistry with the new LensSignatureProvider trait

use crate::LensRegistry;
use fct_ast::{FacetType, LensSignature, LensSignatureProvider, PrimitiveType};
use std::collections::HashMap;

/// Adapter that makes fct-std's LensRegistry compatible with LensSignatureProvider
pub struct LensRegistryAdapter {
    registry: LensRegistry,
    signatures: HashMap<String, LensSignature>,
}

impl LensRegistryAdapter {
    /// Create a new adapter from an existing LensRegistry
    pub fn new(registry: LensRegistry) -> Self {
        let mut adapter = Self {
            registry,
            signatures: HashMap::new(),
        };
        adapter.build_signatures();
        adapter
    }

    /// Create an adapter with the standard lens registry
    pub fn with_standard_lenses() -> Self {
        Self::new(LensRegistry::new())
    }

    /// Build signature cache for all lenses in the registry
    fn build_signatures(&mut self) {
        self.signatures.clear();
        let mut known = fct_ast::LensSignatureRegistry::with_standard_lenses();
        known.select_edition(self.registry.edition);
        for lens_name in self.registry.list_lenses() {
            let signature = known
                .get_signature(&lens_name)
                .cloned()
                .unwrap_or_else(|| self.create_signature_for_lens(&lens_name));
            self.signatures.insert(lens_name, signature);
        }
    }

    /// Get a reference to the underlying registry
    pub fn inner(&self) -> &LensRegistry {
        &self.registry
    }

    /// Get a mutable reference to the underlying registry
    pub fn inner_mut(&mut self) -> &mut LensRegistry {
        &mut self.registry
    }
}

impl LensSignatureProvider for LensRegistryAdapter {
    fn select_edition(&mut self, edition: fct_ast::Edition) {
        self.registry.select_edition(edition);
        self.build_signatures();
    }

    fn get_signature(&self, lens_name: &str) -> Option<&LensSignature> {
        self.signatures.get(lens_name)
    }

    fn lens_names(&self) -> Vec<String> {
        self.registry.list_lenses()
    }
}

impl LensRegistryAdapter {
    fn create_signature_for_lens(&self, lens_name: &str) -> LensSignature {
        fn field_type(name: &str) -> FacetType {
            match name {
                "string" => FacetType::Primitive(PrimitiveType::String),
                "list" => FacetType::List(Box::new(FacetType::Any)),
                "int" => FacetType::Primitive(PrimitiveType::Int),
                "float" => FacetType::Primitive(PrimitiveType::Float),
                "bool" => FacetType::Primitive(PrimitiveType::Bool),
                _ => FacetType::Any,
            }
        }
        let sig = self
            .registry
            .get_signature(lens_name)
            .expect("registered lens");
        LensSignature::new(
            lens_name.into(),
            field_type(&sig.input_type),
            field_type(&sig.output_type),
            vec![],
        )
    }
}

/// Extension trait to easily convert LensRegistry to LensSignatureProvider
pub trait LensRegistryExt {
    /// Convert this registry to a LensSignatureProvider
    fn into_signature_provider(self) -> LensRegistryAdapter;
}

impl LensRegistryExt for LensRegistry {
    fn into_signature_provider(self) -> LensRegistryAdapter {
        LensRegistryAdapter::new(self)
    }
}
