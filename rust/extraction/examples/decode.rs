use serde_json::{json, Value};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cases: Vec<(String, String, String)> = serde_json::from_reader(std::io::stdin().lock())?;
    let extractor = if std::env::args().nth(1).as_deref() == Some("--local") {
        freecg_extraction::local::Extractor::local()?
    } else {
        freecg_extraction::local::Extractor::Native
    };
    let results: Vec<Value> = cases
        .iter()
        .map(
            |(file, lang, body)| match extractor.extract(file, lang, body) {
                Ok(result) => result,
                Err(reason) => json!({"failure":reason}),
            },
        )
        .collect();
    serde_json::to_writer(std::io::stdout().lock(), &results)?;
    Ok(())
}
