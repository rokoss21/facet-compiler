//! Pure, standalone request compilation. No provider, filesystem or tool host.
use anyhow::{anyhow, bail, Context, Result};
use fct_ast::{BodyNode, Edition, FacetDocument, FacetNode, ScalarValue, ValueNode};
use fct_render::request::{compile_resolved, runtime_inputs};
use js_sys::JSON;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
pub fn init() {
    console_error_panic_hook::set_once();
}

#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

fn parse(source: &str) -> Result<FacetDocument> {
    fct_parser::parse_document(source).map_err(|e| anyhow!(e))
}

fn resolve(doc: FacetDocument) -> Result<FacetDocument> {
    match doc.edition().map_err(|e| anyhow!("F452: {e}"))? {
        Edition::Legacy | Edition::Preview => (),
        _ => bail!("F801: unsupported standalone edition"),
    }
    for block in &doc.blocks {
        match block {
            FacetNode::Import(_) | FacetNode::Test(_) => {
                bail!("F801: standalone compilation does not support @import or @test")
            }
            FacetNode::Context(b)
            | FacetNode::System(b)
            | FacetNode::User(b)
            | FacetNode::Assistant(b) => check_layout(&b.body)?,
            _ => (),
        }
    }
    Ok(fct_resolver::Resolver::new(Default::default()).resolve(doc)?)
}

// A native usize may be wider than a WebAssembly address. Never silently wrap.
fn check_layout(body: &[BodyNode]) -> Result<()> {
    for node in body {
        if let BodyNode::KeyValue(kv) = node {
            let value = match kv.key.as_str() {
                "budget" | "min" => Some(&kv.value),
                "defaults" => match &kv.value {
                    ValueNode::Map(map) => map.get("min"),
                    _ => None,
                },
                _ => None,
            };
            if matches!(value, Some(ValueNode::Scalar(ScalarValue::Int(n))) if *n > u32::MAX as i64)
            {
                bail!("F452: layout exceeds wasm32 range")
            }
        }
    }
    Ok(())
}

fn render(source: &str, doc: FacetDocument, context: Option<JsValue>) -> Result<String> {
    let resolved = resolve(doc)?;
    let hash = format!(
        "sha256:{:x}",
        Sha256::digest(fct_parser::normalize_source(source).as_bytes())
    );
    let (_, output) = compile_resolved(
        &resolved,
        hash,
        4096,
        10000,
        fct_engine::ExecutionMode::Pure,
        "unknown-provider",
        || {
            let Some(context) = context else {
                return Ok(None);
            };
            let raw = if let Some(raw) = context.as_string() {
                raw
            } else {
                // JSON.stringify normally drops undefined and converts NaN to null.
                let check = Closure::wrap(Box::new(|_: JsValue, v: JsValue| {
                    if v.is_undefined()
                        || v.is_function()
                        || v.is_symbol()
                        || v.as_f64().is_some_and(|n| !n.is_finite())
                    {
                        Err(JsValue::NULL)
                    } else {
                        Ok(v)
                    }
                })
                    as Box<dyn FnMut(JsValue, JsValue) -> Result<JsValue, JsValue>>);
                JSON::stringify_with_replacer(&context, check.as_ref())
                    .ok()
                    .and_then(|s| s.as_string())
                    .context("F453: expected JSON context")?
            };
            let json = fct_adapter::decode_json(raw.as_bytes())
                .context("F453: invalid runtime input JSON")?;
            runtime_inputs(&json).map(Some)
        },
    )?;
    Ok(fct_render::to_json_compact(&output.payload)?)
}

// The AST is an inspection view. Reparse its source instead of deserializing
// JS numbers and untrusted node tags into compiler nodes.
fn ast(source: &str, doc: &FacetDocument) -> Result<Value> {
    let mut value = serde_json::to_value(doc)?;
    value["source"] = Value::String(source.to_owned());
    Ok(value)
}

fn source_of(ast: JsValue) -> Result<String> {
    js_sys::Reflect::get(&ast, &"source".into())
        .ok()
        .and_then(|s| s.as_string())
        .context("F452: expected parse(source).ast")
}

fn response(result: Result<Value>) -> JsValue {
    let value = result.unwrap_or_else(|e| {
        let message = e.to_string();
        json!({"success": false, "error": message, "errors": [message],
            "ast": null, "output": null, "rendered": null, "canonicalJson": null})
    });
    JSON::parse(&value.to_string()).expect("serialized JSON")
}

#[wasm_bindgen]
#[derive(Default)]
pub struct FacetCompiler;

#[wasm_bindgen]
impl FacetCompiler {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self
    }

    pub fn parse(&self, source: &str) -> JsValue {
        response((|| {
            let doc = parse(source)?;
            Ok(json!({"success":true, "ast":ast(source, &doc)?, "error":null}))
        })())
    }

    pub fn validate(&self, ast: JsValue) -> JsValue {
        response((|| {
            let doc = resolve(parse(&source_of(ast)?)?)?;
            fct_validator::validate_document(&doc)?;
            Ok(json!({"success":true, "errors":[]}))
        })())
    }

    pub fn render(&self, ast: JsValue, context: Option<JsValue>) -> JsValue {
        response((|| {
            let source = source_of(ast)?;
            let raw = render(&source, parse(&source)?, context)?;
            let output: Value = serde_json::from_str(&raw)?;
            Ok(json!({"success":true, "output":output, "canonicalJson":raw, "error":null}))
        })())
    }

    pub fn compile(&self, source: &str, context: Option<JsValue>) -> JsValue {
        compile(source, context)
    }
}

#[wasm_bindgen]
pub fn compile(source: &str, context: Option<JsValue>) -> JsValue {
    response((|| {
        let doc = parse(source)?;
        let view = ast(source, &doc)?;
        let raw = render(source, doc, context)?;
        let rendered: Value = serde_json::from_str(&raw)?;
        Ok(
            json!({"success":true, "ast":view, "rendered":rendered, "canonicalJson":raw, "errors":[]}),
        )
    })())
}
