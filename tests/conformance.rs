//! `cacheferret schema` must validate against clispec.dev v0.3.

/// An example is the whole command line after the name of the tool.
#[test]
fn every_example_starts_with_its_command() {
    let contract = cacheferret::schema::contract();
    let mut examples = 0;
    for command in contract["commands"].as_array().unwrap() {
        let Some(args) = command["example"]["args"].as_array() else {
            continue;
        };
        examples += 1;
        let name = command["name"].as_str().unwrap();
        let start: Vec<_> = args
            .iter()
            .take(name.split(' ').count())
            .map(|arg| arg.as_str().unwrap())
            .collect();
        assert_eq!(start.join(" "), name);
    }
    assert!(examples > 0);
}

#[test]
fn schema_conforms_to_clispec_v0_3() {
    let schema: serde_json::Value =
        serde_json::from_str(include_str!("../schemas/clispec-v0.3.json"))
            .expect("vendored clispec schema is valid JSON");
    let instance = cacheferret::schema::contract();
    let validator = jsonschema::validator_for(&schema).expect("compile clispec schema");

    if !validator.is_valid(&instance) {
        let errors: Vec<String> = validator
            .iter_errors(&instance)
            .map(|error| format!("{} at {}", error, error.instance_path()))
            .collect();
        panic!(
            "schema does not conform to clispec v0.3:\n{}",
            errors.join("\n")
        );
    }
}
