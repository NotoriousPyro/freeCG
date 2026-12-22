use serde_json::{json, Value};
use std::collections::BTreeMap;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let files: BTreeMap<String, Value> = serde_json::from_reader(std::io::stdin().lock())?;
    let result = freecg_extraction::resolve::resolve(&files);
    serde_json::to_writer(
        std::io::stdout().lock(),
        &json!({"edges":result.edges,"unresolved":result.unresolved}),
    )?;
    Ok(())
}
