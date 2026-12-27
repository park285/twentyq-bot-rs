use envutil::Env;
use std::process::ExitCode;
use twentyq::{runtime, workers::Workers};

async fn check_health(env: &Env) -> Result<(), runtime::Error> {
    let addr = env
        .parse::<std::net::SocketAddr>("TWENTYQ_HEALTH_ADDR")?
        .filter(|addr| addr.ip().is_loopback() && addr.port() != 0)
        .ok_or(runtime::Error::Config)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .map_err(|_| runtime::Error::Config)?;
    let response = client
        .get(format!("http://{addr}/ready"))
        .send()
        .await
        .map_err(|_| runtime::Error::Listener)?;
    if response.status() != http::StatusCode::OK {
        return Err(runtime::Error::Listener);
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let env = Env::from_process();
    let result = match args.as_slice() {
        [action] if action == "--check-health" => check_health(&env).await,
        [action] if action == "--check-worker-profile" => Workers::from_env(&env)
            .map(|workers| {
                println!(
                    "{} {}",
                    workers.profile.profile().profile_id,
                    workers.profile.hash()
                );
            })
            .map_err(runtime::Error::Workers),
        [action] if action == "--serve" => {
            return match runtime::serve(&env).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => ExitCode::FAILURE,
            };
        }
        _ => {
            eprintln!("usage: twentyq --check-worker-profile | --check-health | --serve");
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
