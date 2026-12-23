use zeta_platform::{Microphone, Unavailable};

#[tokio::test]
async fn unsupported_capture_fails_before_discovery_or_recording() {
    assert!(Unavailable::input_devices().await.is_err());
    assert!(Unavailable::start(None).await.is_err());
}
