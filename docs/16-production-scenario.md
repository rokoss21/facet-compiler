---
permalink: /16-production-scenario.html
title: Production Scenario
---

# 16. Assemble a support request

Use `scenario.facet` to build a support request from a tenant label and
a question. Keep the tenant label separate from the question. The label
is data for the prompt, **not** an authenticated tenant identity.

```facet
@meta
  version: "1.0"
  "x.acme.service": "support"

@context
  budget: 12000
  defaults:
    priority: 500
    min: 0
    grow: 0
    shrink: 0

@var_types
  tenant: "string"
  query: "string"
  normalized_query: "string"

@vars
  tenant: @input(type="string", default="default")
  query: @input(type="string")
  normalized_query: $query |> trim() |> lowercase()

@system
  content: "You are a support assistant. Keep answers concise and policy-compliant."

@user
  content: { tenant: $tenant, query: $normalized_query } |> json()
```

Use this `runtime.json`:

```json
{ "tenant": "demo", "query": "  Where is Order 42?  " }
```

```bash
facet-fct build --input scenario.facet
facet-fct run --input scenario.facet --runtime-input runtime.json --format pretty --pure
```

The user message contains JSON text. After decoding that string, the
application sees `{"query":"where is order 42?","tenant":"demo"}`.
The default tenant is `"default"` when omitted. A numeric query instead of
a string fails with `F453`; an oversized critical message fails with
`F901`. Neither failure yields a usable request.

The host must authenticate the tenant, apply access controls before
fetching private data and validate any downstream reply. The compiler does
not contact a model or enforce tenant isolation in this example.
