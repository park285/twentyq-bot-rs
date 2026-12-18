use std::path::Path;

use twentyq::store::{ReplayExport, Store};

const USAGE: &str = "usage: twentyq-state fresh PATH | check PATH | export-games SNAPSHOT NEW_FILE | export-replays SNAPSHOT NEW_FILE | export-failures SNAPSHOT NEW_FILE";

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [action, path] if action == "fresh" => {
            Store::create(Path::new(path)).await?.close().await?;
            println!("fresh");
        }
        [action, path] if action == "check" => {
            let origin = Store::inspect(Path::new(path)).await?;
            println!("{origin:?}");
        }
        [action, path, output] => {
            let (mode, label) = match action.to_str() {
                Some("export-games") => (ReplayExport::Totals, "games"),
                Some("export-replays") => (ReplayExport::Transcripts, "games"),
                Some("export-failures") => (ReplayExport::Failures, "failures"),
                _ => return Err(USAGE.into()),
            };
            let (written, skipped) = mode
                .write(Path::new(path), Path::new(output))
                .map_err(|error| error.to_string())?;
            println!("{label}={written} skipped={skipped}");
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}
