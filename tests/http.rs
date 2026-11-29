//! Integration test HTTP: memanggil router Axum langsung, tanpa membuka
//! port dan tanpa memanggil yt-dlp. Menangkap regresi kelas "URL tidak
//! terkirim" hanya jika route-nya sendiri yang rusak — bug seperti kemarin
//! (argumen subprocess salah) tetap butuh E2E.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use audiopull::app::{router, AppState};

fn app() -> axum::Router {
    router(AppState::from_env())
}

async fn json_body(resp: axum::response::Response) -> serde_json::Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn health_includes_build_marker() {
    let resp = app().oneshot(Request::get("/api/health").body(Body::empty()).unwrap())
        .await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let j = json_body(resp).await;
    assert_eq!(j["build"], "rust-port-2");
    assert_eq!(j["status"], "ok");
}

#[tokio::test]
async fn profiles_lists_all_six() {
    let resp = app().oneshot(Request::get("/api/profiles").body(Body::empty()).unwrap())
        .await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let j = json_body(resp).await;
    let list = j["profiles"].as_array().unwrap();
    assert_eq!(list.len(), 6);
    assert_eq!(j["default"], "m4a");
    let keys: Vec<&str> = list.iter().map(|p| p["key"].as_str().unwrap()).collect();
    for k in ["m4a", "original", "mp3-v0", "mp3-320", "opus", "flac"] {
        assert!(keys.contains(&k), "missing profile {k}");
    }
}

#[tokio::test]
async fn create_job_rejects_unknown_profile() {
    let body = r#"{"url":"https://x/v","profile":"nope"}"#;
    let resp = app().oneshot(
        Request::post("/api/jobs")
            .header("content-type", "application/json")
            .body(Body::from(body)).unwrap()
    ).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let j = json_body(resp).await;
    assert!(j["detail"].as_str().unwrap().contains("unknown profile"));
}

#[tokio::test]
async fn create_job_rejects_empty_url() {
    let body = r#"{"url":"","profile":"mp3-v0"}"#;
    let resp = app().oneshot(
        Request::post("/api/jobs")
            .header("content-type", "application/json")
            .body(Body::from(body)).unwrap()
    ).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn get_unknown_job_returns_404() {
    let resp = app().oneshot(Request::get("/api/jobs/nope").body(Body::empty()).unwrap())
        .await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let j = json_body(resp).await;
    assert_eq!(j["detail"], "no such job");
}

#[tokio::test]
async fn cancel_unknown_job_returns_404() {
    let resp = app().oneshot(
        Request::post("/api/jobs/nope/cancel").body(Body::empty()).unwrap()
    ).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_unknown_job_reports_unknown() {
    let resp = app().oneshot(
        Request::delete("/api/jobs/nope").body(Body::empty()).unwrap()
    ).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let j = json_body(resp).await;
    assert_eq!(j["known"], false);
    assert_eq!(j["deleted"], "nope");
}

#[tokio::test]
async fn download_unknown_job_returns_404() {
    let resp = app().oneshot(
        Request::get("/api/jobs/nope/download").body(Body::empty()).unwrap()
    ).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}
