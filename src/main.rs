use std::net::SocketAddr;

use axum::serve;
use tokio::net::TcpListener;

use audiopull::app::{reaper_task, router, AppState};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let state = AppState::from_env();
    std::fs::create_dir_all(&state.jobs_dir)?;
    if let Some(d) = &state.downloads_dir { std::fs::create_dir_all(d)?; }

    let reaper_state = state.clone();
    tokio::spawn(reaper_task(reaper_state));

    let app = router(state);
    let addr: SocketAddr = std::env::var("AUDIO_PULL_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8000".into())
        .parse()?;
    eprintln!("audiopull listening on http://{}", addr);
    let listener = TcpListener::bind(addr).await?;
    serve(listener, app).await?;
    Ok(())
}
