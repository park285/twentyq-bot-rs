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
            let origin = Store::inspect(Path::new(path)).await?;
            println!("{origin:?}");
        }
        _ => return Err("usage: twentyq-state fresh PATH | check PATH".into()),
    }
    Ok(())
}
