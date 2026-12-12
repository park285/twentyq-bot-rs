use envutil::Env;
use std::process::ExitCode;
use twentyq::{runtime, workers::Workers};

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let env = Env::from_process();
    let result = match args.as_slice() {
        [action] if action == "--check-worker-profile" => Workers::from_env(&env)
            .map(|workers| {
                println!(
                    "{} {}",
                    workers.profile.profile().profile_id,
                    workers.profile.hash()
                );
            })
            .map_err(runtime::Error::Workers),
        [action] if action == "--serve" => runtime::serve(&env).await,
        _ => {
            eprintln!("usage: twentyq --check-worker-profile | --serve");
            return ExitCode::from(2);
        }
    };
    if let Err(error) = result {
        eprintln!("{error}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
