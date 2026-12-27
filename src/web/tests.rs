use super::*;
use axum::routing::put;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{timeout, Duration};

// Hold individual responses to control the ordering without touching a DNS service.
type Call = (String, oneshot::Sender<StatusCode>);

async fn setup(path: PathBuf) -> (Arc<AppState>, mpsc::Receiver<Call>) {
    let (tx, rx) = mpsc::channel(8);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/",
        put(move |body: String| async move {
            let (reply, result) = oneshot::channel();
            tx.send((body, reply)).await.unwrap();
            result.await.unwrap_or(StatusCode::SERVICE_UNAVAILABLE)
        }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let task: Task = serde_json::from_value(serde_json::json!({
        "id":"1", "name":"test", "suffix":"::7", "allow_api_trigger":true,
        "webhook_method":"PUT", "webhook_url":format!("http://{addr}/"),
        "webhook_headers":{}, "webhook_body":"{{prefix}} {{combined_ip}}"
    }))
    .unwrap();
    let config = AppConfig {
        tasks: vec![task],
        ..Default::default()
    };
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    (Arc::new(AppState::new(path, config, client)), rx)
}

async fn next(rx: &mut mpsc::Receiver<Call>) -> Call {
    timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap()
}

async fn expect_idle(rx: &mut mpsc::Receiver<Call>) {
    assert!(timeout(Duration::from_millis(100), rx.recv())
        .await
        .is_err());
}

fn observe(state: &AppState, ip: &str) {
    state
        .scheduler
        .lock()
        .unwrap()
        .observe(Some(ip.parse().unwrap()));
}

#[tokio::test]
async fn failed_save_does_not_publish_or_report_success() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _) = setup(dir.path().join("missing/config.json")).await;
    let config = AppConfig {
        log_limit: 2,
        ..Default::default()
    };
    let response = update_config(State(state.clone()), Json(config)).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(get_config(State(state)).await.log_limit, 100);
}

#[tokio::test]
async fn preview_has_no_side_effects_and_test_errors_are_not_successes() {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut rx) = setup(dir.path().join("config.json")).await;
    let task = get_config(State(state.clone())).await.tasks[0].clone();
    let mut req = TestWebhookRequest {
        task,
        fake_ip: "2001:db8::1234".parse().unwrap(),
        preview: true,
    };
    let preview = test_webhook(
        State(state.clone()),
        Json(TestWebhookRequest {
            task: req.task.clone(),
            ..req
        }),
    )
    .await;
    assert_eq!(preview.status(), StatusCode::OK);
    expect_idle(&mut rx).await;
    req.preview = false;
    let test = tokio::spawn(test_webhook(State(state), Json(req)));
    let (body, reply) = next(&mut rx).await;
    assert_eq!(body, "2001:db8::/64 2001:db8::7");
    reply.send(StatusCode::BAD_REQUEST).unwrap();
    assert_eq!(test.await.unwrap().status(), StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn startup_is_quiet_then_changes_are_serialized_and_coalesced() {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut rx) = setup(dir.path().join("config.json")).await;
    observe(&state, "2001:db8:a::1");
    observe(&state, "2001:db8:a::2");
    expect_idle(&mut rx).await;
    observe(&state, "2001:db8:b::1");
    let (body, reply) = next(&mut rx).await;
    assert_eq!(body, "2001:db8:b::/64 2001:db8:b::7");
    observe(&state, "2001:db8:c::1");
    observe(&state, "2001:db8:d::1");
    expect_idle(&mut rx).await;
    reply.send(StatusCode::OK).unwrap();
    let (body, reply) = next(&mut rx).await;
    assert_eq!(body, "2001:db8:d::/64 2001:db8:d::7");
    reply.send(StatusCode::OK).unwrap();
    observe(&state, "2001:db8:d::2");
    expect_idle(&mut rx).await;
}

#[tokio::test]
async fn transient_failures_retry_only_the_latest_target() {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut rx) = setup(dir.path().join("config.json")).await;
    state.scheduler.lock().unwrap().observe(None);
    observe(&state, "2001:db8:a::1");
    let (body, reply) = next(&mut rx).await;
    reply.send(StatusCode::SERVICE_UNAVAILABLE).unwrap();
    expect_idle(&mut rx).await;
    let (retry, reply) = next(&mut rx).await;
    assert_eq!(retry, body);
    reply.send(StatusCode::SERVICE_UNAVAILABLE).unwrap();
    expect_idle(&mut rx).await;
    observe(&state, "2001:db8:b::1");
    let (latest, reply) = timeout(Duration::from_secs(1), next(&mut rx))
        .await
        .unwrap();
    assert_eq!(latest, "2001:db8:b::/64 2001:db8:b::7");
    reply.send(StatusCode::OK).unwrap();
}

#[tokio::test]
async fn slow_manual_request_allows_save_and_serializes_following_change() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let (state, mut rx) = setup(path.clone()).await;
    observe(&state, "2001:db8:a::1");
    let trigger = tokio::spawn(trigger_task_handler(
        State(state.clone()),
        axum::extract::Path("test".into()),
        Json(TriggerRequest {
            ip: "2001:db8::1".into(),
        }),
    ));
    let (_, reply) = next(&mut rx).await;
    let mut config = get_config(State(state.clone())).await.0;
    config.tasks[0].suffix = "::42".into();
    let save = timeout(
        Duration::from_secs(1),
        update_config(State(state.clone()), Json(config)),
    )
    .await
    .unwrap();
    assert_eq!(save.status(), StatusCode::OK);
    assert_eq!(AppConfig::load(&path).unwrap().tasks[0].suffix, "::42");
    expect_idle(&mut rx).await;
    reply.send(StatusCode::OK).unwrap();
    assert_eq!(trigger.await.unwrap().status(), StatusCode::OK);
    let (body, reply) = next(&mut rx).await;
    assert_eq!(body, "2001:db8:a::/64 2001:db8:a::42");
    reply.send(StatusCode::OK).unwrap();
}
