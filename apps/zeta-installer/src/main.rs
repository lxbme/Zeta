#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use zeta_installer::is_install_folder;
#[cfg(windows)]
mod install;
slint::include_modules!();

#[cfg(windows)]
fn browse(ui: &Setup) {
    use slint::winit_030::WinitWindowAccessor;
    let folder = ui.window().with_winit_window(|owner| {
        let mut dialog = rfd::FileDialog::new()
            .set_parent(owner)
            .set_title("选择 Zeta 安装位置");
        let path = ui.get_edited_folder();
        if let Some(parent) = std::path::Path::new(path.as_str())
            .ancestors()
            .find(|p| p.is_dir())
        {
            dialog = dialog.set_directory(parent);
        }
        dialog.pick_folder()
    });
    if let Some(Some(path)) = folder {
        let path = if path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("Zeta"))
        {
            path
        } else {
            path.join("Zeta")
        };
        ui.set_edited_folder(path.to_string_lossy().into_owned().into());
    }
}

fn main() -> Result<(), slint::PlatformError> {
    #[cfg(windows)]
    {
        use slint::winit_030::winit::platform::windows::{
            CornerPreference, WindowAttributesExtWindows,
        };
        slint::BackendSelector::new()
            .with_winit_window_attributes_hook(|attributes| {
                attributes
                    .with_undecorated_shadow(true)
                    .with_corner_preference(CornerPreference::Round)
            })
            .select()?;
    }

    let setup = Setup::new()?;
    setup.set_version(env!("CARGO_PKG_VERSION").into());
    setup.set_has_picker(cfg!(windows));
    setup.on_valid_folder(|path| is_install_folder(&path));
    setup.on_minimize({
        let weak = setup.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().set_minimized(true);
            }
        }
    });
    #[cfg(windows)]
    setup.on_browse({
        let weak = setup.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                browse(&ui);
            }
        }
    });
    #[cfg(windows)]
    prepare_window(&setup);
    #[cfg(windows)]
    install::connect(&setup);
    #[cfg(not(windows))]
    setup.on_install({
        let weak = setup.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_fail("请在 Windows x64 上运行安装包".into());
            }
        }
    });
    setup.window().on_close_requested({
        let weak = setup.as_weak();
        move || {
            if weak.upgrade().is_some_and(|ui| ui.get_running()) {
                slint::CloseRequestResponse::KeepWindowShown
            } else {
                slint::CloseRequestResponse::HideWindow
            }
        }
    });
    setup.run()
}

#[cfg(windows)]
fn prepare_window(ui: &Setup) {
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::{
            HiDpi::GetDpiForSystem,
            WindowsAndMessaging::{
                SPI_GETCLIENTAREAANIMATION, SPI_GETWORKAREA, SystemParametersInfoW,
            },
        },
    };
    let mut motion = 1i32;
    let mut area = RECT::default();
    // Both queries provide writable buffers of the types required by SPI.
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut motion).cast(), 0);
        if SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0) != 0 {
            let scale = GetDpiForSystem() as f32 / 96.0;
            let w = (ui.get_design_width() * scale).round() as i32;
            let h = (ui.get_design_height() * scale).round() as i32;
            ui.window().set_position(slint::PhysicalPosition::new(
                area.left + (area.right - area.left - w).max(0) / 2,
                area.top + (area.bottom - area.top - h).max(0) / 2,
            ));
        }
    }
    ui.global::<Ink>().set_reduced_motion(motion == 0);
}

#[test]
fn enter_after_install_retries_until_control_center_launches() {
    use slint::platform::{
        Key, Platform, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    };
    use std::{cell::Cell, rc::Rc};

    struct TestPlatform;
    impl Platform for TestPlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
        }
    }

    slint::platform::set_platform(Box::new(TestPlatform)).unwrap();
    let setup = Setup::new().unwrap();
    let calls = Rc::new(Cell::new(0));
    setup.on_open_control({
        let calls = calls.clone();
        move || {
            calls.set(calls.get() + 1);
            calls.get() == 2
        }
    });
    setup.show().unwrap();
    setup.invoke_finish();
    for attempt in 1..=2 {
        setup.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Return.into(),
        });
        setup.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Return.into(),
        });
        assert_eq!(calls.get(), attempt);
        assert_eq!(setup.window().is_visible(), attempt == 1);
    }
}
