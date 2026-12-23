#![cfg(feature = "tray")]
use zeta_client::tray::TrayAction;
use zeta_protocol::DaemonRequest;
use zeta_types::{InputMode, SemanticApplyMode};

#[test]
fn tray_operations_modify_only_the_selected_runtime_setting() {
    let mode = TrayAction::InputMode(InputMode::PreeditPopup);
    assert!(matches!(DaemonRequest::from(mode),
        DaemonRequest::UpdateRuntimeConfig { patch, persist: true }
            if patch.input_mode == Some(InputMode::PreeditPopup) && patch.semantic_enabled.is_none()));
    for mode in [
        None,
        Some(SemanticApplyMode::Suggest),
        Some(SemanticApplyMode::AutoApply),
    ] {
        assert!(matches!(DaemonRequest::from(TrayAction::Semantic(mode)),
            DaemonRequest::UpdateRuntimeConfig {patch,persist:true}
                if patch.input_mode.is_none() && patch.semantic_enabled==Some(mode.is_some()) && patch.semantic_apply_mode==mode));
    }
    assert!(matches!(
        DaemonRequest::from(TrayAction::Reload),
        DaemonRequest::ReloadConfig
    ));
}
