use std::fs::File;
use std::path::Path;

use twentyq::store::Store;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [action, path] if action == "fresh" => {
            Store::create(Path::new(path)).await?.close().await?;
            println!("fresh");
        }
        [action, path] if action == "check" => {
            let store = Store::open(Path::new(path)).await?;
            let origin = store.check().await;
            store.close().await?;
            println!("{:?}", origin?);
        }
        [action, database, snapshot, path] if action == "import-postgres" => {
            let expected = database.to_str().ok_or("database name must be UTF-8")?;
            let report =
                Store::import_postgres(Path::new(path), expected, File::open(snapshot)?).await?;
            println!("{}", serde_json::to_string(&report)?);
        }
        _ => return Err(
            "usage: twentyq-state fresh PATH | check PATH | import-postgres DATABASE SNAPSHOT PATH"
                .into(),
        ),
    }
    Ok(())
}
