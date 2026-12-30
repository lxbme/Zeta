#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(windows)]
mod install;
#[cfg(any(windows, test))]
mod sizing;
slint::include_modules!();

// The software renderer samples raster images at the nearest texel. Filter
// the original renders once per DPI/theme change, with premultiplied alpha
// so the translucent keycap shadow does not pick up a dark fringe.
fn sample(source: slint::Image, width: i32, height: i32) -> slint::Image {
    use image::{ImageBuffer, Rgba, imageops};
    let Some(pixels) = source.to_rgba8_premultiplied() else {
        return source;
    };
    let Some(input) =
        ImageBuffer::<Rgba<u8>, _>::from_raw(pixels.width(), pixels.height(), pixels.as_bytes())
    else {
        return source;
    };
    let scaled = imageops::resize(
        &input,
        width.max(1) as u32,
        height.max(1) as u32,
        imageops::FilterType::Triangle,
    );
    slint::Image::from_rgba8_premultiplied(slint::SharedPixelBuffer::clone_from_slice(
        scaled.as_raw(),
        scaled.width(),
        scaled.height(),
    ))
}

// Keep the drive and the most identifying part of a long destination.
// The original path remains selectable in Options and available to UIA.
fn folder_summary(path: slint::SharedString) -> slint::SharedString {
    let units = |c: char| if c.is_ascii() { 1 } else { 2 };
    if path.chars().map(units).sum::<usize>() <= 32 || path.get(..3).is_none() {
        return path;
    }
    let mut budget = 25;
    let mut start = path.len();
    for (offset, c) in path.char_indices().rev() {
        if units(c) > budget {
            break;
        }
        budget -= units(c);
        start = offset;
    }
    let tail = &path[start..];
    let tail = tail.find('\\').map_or(tail, |i| &tail[i..]);
    format!("{}…{tail}", &path[..3]).into()
}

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

fn configure(setup: &Setup) {
    setup.global::<Ink>().on_sample(sample);
    setup.on_folder_summary(folder_summary);
    setup.on_folder_error(|path| {
        zeta_installer::folder_error(&path)
            .unwrap_or_default()
            .into()
    });
}

fn main() -> Result<(), slint::PlatformError> {
    #[cfg(windows)]
    {
        use slint::winit_030::winit::window::WindowButtons;
        slint::BackendSelector::new()
            .with_winit_window_attributes_hook(|attributes| {
                attributes
                    .with_resizable(false)
                    .with_enabled_buttons(WindowButtons::MINIMIZE | WindowButtons::CLOSE)
                    .with_transparent(true)
            })
            .select()?;
    }

    let setup = Setup::new()?;
    configure(&setup);
    setup.set_version(env!("CARGO_PKG_VERSION").into());
    setup.set_has_picker(cfg!(windows));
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
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut motion = 1i32;
    // SPI_GETCLIENTAREAANIMATION writes a BOOL to the supplied buffer.
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut motion).cast(), 0);
    }
    ui.global::<Ink>().set_reduced_motion(motion == 0);
    let dark = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|key| key.get_value::<u32, _>("AppsUseLightTheme"))
        .is_ok_and(|value| value == 0);
    ui.global::<Ink>().set_night(dark);
    sizing::track(ui.window());
}

#[cfg(test)]
mod tests;
