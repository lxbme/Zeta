#![cfg(feature = "config")]
use std::path::Path;
use zeta_types::{ZetaConfig, config::load_socket_path};

#[test]
fn endpoint_lookup_has_no_dependency_on_provider_or_shortcut_validation() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("client.toml");
    assert_eq!(
        load_socket_path(Some(&file)).unwrap(),
        ZetaConfig::default().resolved_socket_path()
    );
    std::fs::write(
        &file,
        "[general]\nsocket_path='custom'\n[voice]\nhotkey='BadKeyName'\n",
    )
    .unwrap();
    assert!(ZetaConfig::load_or_default(Some(&file)).is_err());
    assert_eq!(load_socket_path(Some(&file)).unwrap(), Path::new("custom"));
    std::fs::write(&file, "[general]\nsocket_path=2").unwrap();
    assert!(load_socket_path(Some(&file)).is_err());
}
