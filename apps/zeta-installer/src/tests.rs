use super::*;
use slint::platform::{
    Key, Platform, PointerEventButton, WindowAdapter, WindowEvent,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
};
use std::{cell::Cell, rc::Rc};

struct TestPlatform;
impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
}

fn setup() -> Setup {
    slint::platform::set_platform(Box::new(TestPlatform)).unwrap();
    let setup = Setup::new().unwrap();
    configure(&setup);
    setup.set_has_picker(true);
    setup.window().set_size(slint::LogicalSize::new(680., 560.));
    setup.show().unwrap();
    setup
}

fn click(ui: &Setup, x: f32, y: f32) {
    let position = slint::LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
}

fn key(ui: &Setup, key: Key) {
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
}

#[test]
fn options_commit_only_valid_drafts_and_cancel_discards_edits() {
    let ui = setup();
    let original = ui.get_folder();
    click(&ui, 600., 520.);
    assert_eq!(ui.get_edited_folder(), original);
    click(&ui, 160., 281.);
    ui.set_edited_folder(r"C:\CON".into());
    click(&ui, 400., 480.);
    assert_eq!(ui.get_folder(), original);
    assert!(ui.get_autostart());
    ui.set_edited_folder(r"D:\用户\Zeta".into());
    click(&ui, 400., 480.);
    assert_eq!(ui.get_folder().as_str(), r"D:\用户\Zeta");
    assert!(!ui.get_autostart());

    click(&ui, 80., 520.);
    ui.set_edited_folder(r"D:\Temporary".into());
    click(&ui, 165., 338.);
    click(&ui, 220., 480.);
    assert!(!ui.get_shortcut());
    assert_eq!(ui.get_folder().as_str(), r"D:\用户\Zeta");
}

#[test]
fn cancelled_elevation_and_busy_control_allow_retry_without_duplicate_jobs() {
    let ui = setup();
    let count = Rc::new(Cell::new(0));
    ui.on_install({
        let count = count.clone();
        move || count.set(count.get() + 1)
    });
    ui.set_shortcut(true);
    click(&ui, 340., 359.);
    assert!(ui.get_running());
    ui.invoke_report(32, "复制程序和词库".into());
    key(&ui, Key::Return);
    key(&ui, Key::Escape);
    click(&ui, 649., 27.);
    assert_eq!(count.get(), 1);
    assert!(ui.window().is_visible());
    ui.invoke_declined();
    assert!(!ui.get_running());
    assert!(ui.get_shortcut());
    key(&ui, Key::Return);
    assert_eq!(count.get(), 2);
    ui.invoke_control_open();
    click(&ui, 400., 480.);
    assert_eq!(count.get(), 3);
    ui.invoke_wait_for_dictionary(9);
    key(&ui, Key::Escape);
    assert!(ui.get_running());
    assert!(ui.window().is_visible());
    ui.invoke_report(97, "应用启动选项".into());
    ui.invoke_finish();
    assert!(!ui.get_running());
    click(&ui, 235., 480.);
    assert!(!ui.window().is_visible());
}

#[test]
fn long_summary_keeps_drive_and_destination() {
    let short = r"C:\Program Files\Zeta";
    assert_eq!(folder_summary(short.into()).as_str(), short);
    let path = folder_summary(r"D:\应用程序\工具与实用程序\非常非常长的路径\部署\Zeta".into());
    assert!(path.starts_with(r"D:\…"));
    assert!(path.ends_with(r"\部署\Zeta"));
}

#[test]
fn enter_after_install_retries_until_control_center_launches() {
    let setup = setup();
    let calls = Rc::new(Cell::new(0));
    setup.on_open_control({
        let calls = calls.clone();
        move || {
            calls.set(calls.get() + 1);
            calls.get() == 2
        }
    });
    setup.invoke_finish();
    for attempt in 1..=2 {
        key(&setup, Key::Return);
        assert_eq!(calls.get(), attempt);
        assert_eq!(setup.window().is_visible(), attempt == 1);
    }
}
