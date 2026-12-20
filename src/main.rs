use std::process::ExitCode;

use clap::Parser;

use catman::cli::{self, Cli, Commands};
use catman::config;
use catman::server::{self, AppState};

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Commands::Serve { port } => {
            let data_dir = config::data_dir();
            let token_path = config::token_file();
            let token = match config::ensure_token(&token_path) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!(
                        "error: failed to initialize token at {}: {e}",
                        token_path.display()
                    );
                    return ExitCode::FAILURE;
                }
            };
            let sidecar = config::sidecar_target();
            let state = AppState::new(data_dir, token, sidecar);
            if let Err(e) = server::run_server(state, port, &token_path).await {
                eprintln!("error: server exited with error: {e}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        _ => cli::run_cli(cli).await,
    }
}
