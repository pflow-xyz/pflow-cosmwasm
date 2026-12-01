//! The pflow-dsl S-expression form is an accepted input, and it describes
//! the same contract as the schema JSON of the same net.

use pflow_cosmwasm::{generate, load_schema, Options};

#[test]
fn dsl_and_json_generate_the_same_messages() {
    let dsl = load_schema(std::path::Path::new("tests/fixtures/erc20.sexpr")).unwrap();
    let json = load_schema(std::path::Path::new("examples/go-pflow-erc20.json")).unwrap();
    let file = |s, name: &str| {
        generate(s, &Options::new("pflow-x"))
            .unwrap()
            .into_iter()
            .find(|f| f.path == name)
            .unwrap()
            .contents
    };
    // The header names the model and its CID, which differ (name, version);
    // the messages after it must not.
    let body = |t: String| t.split_once("\n\n").unwrap().1.to_string();
    assert_eq!(
        body(file(&dsl, "src/msg.rs")),
        body(file(&json, "src/msg.rs"))
    );
}
