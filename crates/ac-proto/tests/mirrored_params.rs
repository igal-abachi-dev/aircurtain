//! `mirrored_params`: `x-mcp-header` annotations must sit on a pure properties chain.

use ac_proto::headers::{
    MirroredParam, XMcpHeaderError, is_properties_chain_reachable, mirrored_params,
};
use serde_json::{Value, json};

fn param(pointer: &str, header: &str) -> MirroredParam {
    MirroredParam {
        pointer: pointer.into(),
        header: header.into(),
    }
}

fn unreachable_path(schema: &Value) -> String {
    match mirrored_params(schema) {
        Err(XMcpHeaderError::NotStaticallyReachable { path }) => path,
        other => panic!("expected NotStaticallyReachable, got {other:?}"),
    }
}

#[test]
fn mirrored_params_spec_example() {
    let execute_sql = json!({
        "type": "object",
        "properties": {
            "sql": {"type": "string", "description": "The SQL to run"},
            "region": {"type": "string", "x-mcp-header": "Region"}
        },
        "required": ["sql"]
    });
    assert_eq!(
        mirrored_params(&execute_sql).unwrap(),
        [param("/region", "Mcp-Param-Region")]
    );
    assert_eq!(mirrored_params(&json!({"type": "object"})).unwrap(), []);
}

#[test]
fn mirrored_params_nested_properties_ok() {
    let schema = json!({
        "type": "object",
        "properties": {
            "target": {
                "type": "object",
                "properties": {
                    "tenant": {"type": "integer", "x-mcp-header": "Tenant"},
                    "dry/run": {"type": "boolean", "x-mcp-header": "Dry-Run"}
                }
            },
            "id": {"type": "string", "x-mcp-header": "Id"}
        }
    });
    assert_eq!(
        mirrored_params(&schema).unwrap(),
        [
            param("/target/tenant", "Mcp-Param-Tenant"),
            param("/target/dry~1run", "Mcp-Param-Dry-Run"),
            param("/id", "Mcp-Param-Id"),
        ]
    );
}

#[test]
fn mirrored_params_rejects_under_items() {
    let schema = json!({
        "type": "object",
        "properties": {
            "rows": {"type": "array", "items": {"type": "string", "x-mcp-header": "Row"}}
        }
    });
    assert_eq!(
        unreachable_path(&schema),
        "/properties/rows/items/x-mcp-header"
    );
    let one_of = json!({
        "type": "object",
        "oneOf": [{"properties": {"a": {"type": "string", "x-mcp-header": "A"}}}]
    });
    assert_eq!(
        unreachable_path(&one_of),
        "/oneOf/0/properties/a/x-mcp-header"
    );
    let root = json!({"type": "object", "x-mcp-header": "Root"});
    assert_eq!(unreachable_path(&root), "/x-mcp-header");
}

#[test]
fn mirrored_params_rejects_under_ref() {
    let schema = json!({
        "type": "object",
        "properties": {"region": {"$ref": "#/$defs/region"}},
        "$defs": {"region": {"type": "string", "x-mcp-header": "Region"}}
    });
    assert_eq!(unreachable_path(&schema), "/$defs/region/x-mcp-header");
    // Data keywords are not schemas: an "x-mcp-header" key inside them is just data.
    let data = json!({
        "type": "object",
        "properties": {"o": {"type": "object", "default": {"x-mcp-header": "data"}}}
    });
    assert_eq!(mirrored_params(&data).unwrap(), []);
}

#[test]
fn mirrored_params_rejects_number_type() {
    for ty in [json!("number"), json!(["string", "null"]), json!("object")] {
        let schema = json!({"properties": {"p": {"type": ty, "x-mcp-header": "P"}}});
        assert!(
            matches!(
                mirrored_params(&schema),
                Err(XMcpHeaderError::InvalidType { .. })
            ),
            "{ty}"
        );
    }
    let untyped = json!({"properties": {"p": {"x-mcp-header": "P"}}});
    assert!(matches!(
        mirrored_params(&untyped),
        Err(XMcpHeaderError::InvalidType { .. })
    ));
}

#[test]
fn mirrored_params_rejects_duplicate_case_insensitive() {
    let schema = json!({
        "properties": {
            "a": {"type": "string", "x-mcp-header": "Region"},
            "b": {"type": "string", "x-mcp-header": "REGION"}
        }
    });
    assert_eq!(
        mirrored_params(&schema),
        Err(XMcpHeaderError::Duplicate {
            name: "REGION".into()
        })
    );
}

#[test]
fn mirrored_params_rejects_bad_tchar() {
    for bad in [
        json!(""),
        json!("Has Space"),
        json!("Line\r\nBreak"),
        json!("a:b"),
        json!("é"),
        json!(5),
    ] {
        let schema = json!({"properties": {"p": {"type": "string", "x-mcp-header": bad}}});
        assert!(
            matches!(
                mirrored_params(&schema),
                Err(XMcpHeaderError::InvalidName { .. })
            ),
            "{bad}"
        );
    }
    let ok = json!({"properties": {"p": {"type": "string", "x-mcp-header": "a.b_c-d~e!"}}});
    assert_eq!(
        mirrored_params(&ok).unwrap(),
        [param("/p", "Mcp-Param-a.b_c-d~e!")]
    );
}

#[test]
fn properties_chain_reachability() {
    let schema = json!({
        "type": "object",
        "properties": {
            "tenant_id": {"type": "string"},
            "outer": {"type": "object", "properties": {"inner": {"type": "integer"}}},
            "viaref": {"$ref": "#/$defs/x"},
            "composed": {"allOf": [{"properties": {"k": {"type": "string"}}}]}
        }
    });
    assert!(is_properties_chain_reachable(&schema, "/tenant_id"));
    assert!(is_properties_chain_reachable(&schema, "/outer/inner"));
    assert!(!is_properties_chain_reachable(&schema, "/viaref"));
    assert!(!is_properties_chain_reachable(&schema, "/composed/k"));
    assert!(!is_properties_chain_reachable(&schema, "/missing"));
    assert!(!is_properties_chain_reachable(&schema, "tenant_id"));
    let composed_root = json!({"oneOf": [], "properties": {"a": {"type": "string"}}});
    assert!(!is_properties_chain_reachable(&composed_root, "/a"));
}
