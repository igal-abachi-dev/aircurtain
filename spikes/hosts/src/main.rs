use jsonc_parser::{ParseOptions, cst::CstRootNode, json};
use toml_edit::{DocumentMut, Value};

const VSCODE: &str = include_str!("../../../crates/ac-cli/testdata/hosts/vscode/mcp.json");
const CODEX: &str = include_str!("../../../crates/ac-cli/testdata/hosts/codex/config.toml");

fn main() {
    let root = CstRootNode::parse(VSCODE, &ParseOptions::default()).unwrap();
    let root_object = root.object_value_or_set();
    let servers = root_object.object_value("servers").unwrap();
    let demo = servers.object_value("demo").unwrap();
    demo.get("command").unwrap().set_value(json!("aircurtain"));
    demo.get("args").unwrap().set_value(json!([
        "wrap",
        "--name",
        "demo",
        "--",
        "node",
        "${input:directory}"
    ]));
    let edited = root.to_string();
    CstRootNode::parse(&edited, &ParseOptions::default()).unwrap();
    assert!(edited.contains("// Local documentation server."));
    assert!(edited.contains("${input:directory}"));
    assert!(edited.contains("\"type\": \"stdio\",\n"));
    assert!(edited.contains("},\n  },\n"));
    assert!(edited.find("\"inputs\"") < edited.find("\"servers\""));

    let mut document = CODEX.parse::<DocumentMut>().unwrap();
    let server = document["mcp_servers"]["demo"].as_table_mut().unwrap();
    let command = server.get_mut("command").unwrap().as_value_mut().unwrap();
    let decor = command.decor().clone();
    *command = Value::from("aircurtain");
    *command.decor_mut() = decor;
    let args = server.get_mut("args").unwrap().as_array_mut().unwrap();
    for (index, argument) in ["wrap", "--name", "demo", "--"].into_iter().enumerate() {
        args.insert(index, argument);
    }
    let edited_toml = document.to_string();
    assert!(edited_toml.contains("# Keep the command comment."));
    assert!(edited_toml.contains("# Codex fixture"));
    assert!(edited_toml.parse::<DocumentMut>().is_ok());

    println!("JSONC before:\n{VSCODE}JSONC after:\n{edited}");
    println!("TOML before:\n{CODEX}TOML after:\n{edited_toml}");
}
