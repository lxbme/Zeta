//! The design is 40 units of 17 × 14. Round the unit count once so the
//! physical frame stays exactly proportional even on a small work area.
use slint::{PhysicalPosition, PhysicalSize};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Placement {
    origin: PhysicalPosition,
    size: PhysicalSize,
    scale: f32,
}

fn fit(left: i32, top: i32, width: i32, height: i32, dpi_scale: f64) -> Placement {
    const MARGIN: i32 = 16;
    let units = ((dpi_scale * 40.0).floor() as i32)
        .min((width - 2 * MARGIN) / 17)
        .min((height - 2 * MARGIN) / 14)
        .max(1);
    let (w, h) = (17 * units, 14 * units);
    Placement {
        origin: PhysicalPosition::new(left + (width - w) / 2, top + (height - h) / 2),
        size: PhysicalSize::new(w as u32, h as u32),
        scale: units as f32 / 40.0,
    }
}

#[cfg(windows)]
pub fn track(window: &slint::Window) {
    use slint::winit_030::{
        EventResult, WinitWindowAccessor,
        winit::{
            dpi::PhysicalSize as NativeSize, event::WindowEvent,
            platform::windows::MonitorHandleExtWindows,
        },
    };
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};

    // Recenter only on a change of monitor/work area, never during an
    // ordinary drag. Ignore the synthetic off-screen move on minimize.
    let mut previous = None;
    window.on_winit_window_event(move |window, event| {
        match event {
            WindowEvent::Moved(_)
            | WindowEvent::Resized(_)
            | WindowEvent::ScaleFactorChanged { .. }
            | WindowEvent::Focused(true) => {}
            WindowEvent::RedrawRequested if previous.is_none() => {}
            _ => return EventResult::Propagate,
        }
        window
            .with_winit_window(|native| {
                if native.is_minimized() == Some(true) {
                    return EventResult::Propagate;
                }
                let Some(monitor) = native.current_monitor() else {
                    return EventResult::Propagate;
                };
                let mut info = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                // The monitor handle belongs to winit. GetMonitorInfoW only
                // writes the initialized MONITORINFO for the duration of the call.
                if unsafe { GetMonitorInfoW(monitor.hmonitor() as _, &mut info) } == 0 {
                    return EventResult::Propagate;
                }
                let scale = match event {
                    WindowEvent::ScaleFactorChanged { scale_factor, .. } => *scale_factor,
                    _ => native.scale_factor(),
                };
                let area = info.rcWork;
                let next = fit(
                    area.left,
                    area.top,
                    area.right - area.left,
                    area.bottom - area.top,
                    scale,
                );
                let size = NativeSize::new(next.size.width, next.size.height);
                if previous != Some(next) {
                    previous = Some(next);
                    // Keep Slint's logical coordinates (including input hit
                    // testing) in sync with the work-area-limited physical size.
                    window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
                        scale_factor: next.scale,
                    });
                    native.set_min_inner_size(Some(size));
                    native.set_max_inner_size(Some(size));
                    window.set_size(next.size);
                    window.set_position(next.origin);
                }
                if let WindowEvent::ScaleFactorChanged {
                    inner_size_writer, ..
                } = event
                {
                    let _ = inner_size_writer.clone().request_inner_size(size);
                    return EventResult::PreventDefault;
                }
                EventResult::Propagate
            })
            .unwrap_or(EventResult::Propagate)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_windows_11_work_areas_without_changing_aspect_ratio() {
        for (dpi, height, w, h) in [
            (1., 752, 680, 560),
            (1.5, 728, 833, 686),
            (2., 704, 816, 672),
        ] {
            let p = fit(0, 0, 1280, height, dpi);
            assert_eq!(p.size, PhysicalSize::new(w, h));
            assert_eq!(
                p.origin,
                PhysicalPosition::new((1280 - w as i32) / 2, (height - h as i32) / 2)
            );
            assert!(p.origin.y >= 16);
            assert_eq!(
                p.size.to_logical(p.scale),
                slint::LogicalSize::new(680., 560.)
            );
        }
    }

    #[test]
    fn respects_negative_monitor_origins_side_taskbars_and_full_dpi() {
        let small = fit(-800, -200, 752, 1280, 2.);
        assert_eq!(small.size, PhysicalSize::new(714, 588));
        assert_eq!(small.origin, PhysicalPosition::new(-781, 146));
        let big = fit(1920, 48, 2560, 1392, 2.);
        assert_eq!(big.size, PhysicalSize::new(1360, 1120));
        assert_eq!(big.origin, PhysicalPosition::new(2520, 184));
    }
}
