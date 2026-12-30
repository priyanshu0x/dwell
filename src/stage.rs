//! How big the layout stage is drawn on a given screen.
//!
//! Everything is decided in Windows "effective pixels" (physical pixels
//! divided by the monitor's display-scale setting). The scale setting is the
//! best signal Windows offers for pixel density and viewing distance, so one
//! effective pixel looks roughly the same size on a laptop and on a desk
//! monitor; working in physical pixels instead made the widget grow with
//! resolution alone.
//!
//! The stage is the active layout's canvas (its tiles' bounding box in
//! design pixels, see `layout`); the whole canvas is scaled as one.

/// The single-widget canvas: the tallest time + weather variant (Sidecar)
/// in mockup pixels. Single-widget layouts are this size whatever their
/// variant, which keeps the scale steady when switching between them.
#[cfg(test)]
pub const STAGE_WIDTH: f32 = 604.0;
#[cfg(test)]
pub const STAGE_HEIGHT: f32 = 748.0;

/// Largest effective scale. Past this the widget stops growing and the
/// extra room becomes margin: at 1.4 the stage is ~1050 effective px tall,
/// about 1.3x its size on a 14" 1920x1200@125% laptop, which reads well from
/// a desk monitor's longer viewing distance without turning into a poster.
/// (A cap of 1.6 would leave a 27" 1440p screen at 83% height, barely
/// smaller than the uncapped 86%.)
const MAX_SCALE: f32 = 1.4;

/// Share of the screen height the stage may fill. Tall screens keep a calm
/// 7% margin top and bottom; short ones (small tablets, laptops at 200%)
/// can't spare it, so the margin shrinks to 2% and the text stays larger.
const TALL_SCREEN: f32 = 1000.0;
const TALL_HEIGHT_SHARE: f32 = 0.86;
const SHORT_SCREEN: f32 = 700.0;
const SHORT_HEIGHT_SHARE: f32 = 0.96;
const WIDTH_SHARE: f32 = 0.92;

/// Floor for absurdly small windows (the dev window can be dragged tiny);
/// below it the layout itself breaks down.
const MIN_SCALE: f32 = 0.25;

/// Design-pixel size of what is being fitted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Canvas {
    pub width: f32,
    pub height: f32,
}

/// Unknown panel sizes retain the user's original layout.
pub fn large_monitor(inches: Option<f32>) -> bool {
    inches.is_some_and(|d| d.is_finite() && d >= 20.0)
}

/// The four-tile dashboard fills the display. Keep the same proportions at
/// 1080p, 1440p and 4K, including on a monitor set to 100% desktop scaling.
/// The Slint stage interpolates from this inset to its resting margin.
pub fn desktop_scale(width: f32, height: f32, canvas: Canvas) -> f32 {
    (width * WIDTH_SHARE / canvas.width)
        .min(height * TALL_HEIGHT_SHARE / canvas.height)
        .max(MIN_SCALE)
}

/// Stage scale in effective pixels for a screen of the given effective size.
pub fn effective_scale(width: f32, height: f32, canvas: Canvas) -> f32 {
    let canvas_w = canvas.width.max(1.0);
    let canvas_h = canvas.height.max(1.0);
    let t = ((height - SHORT_SCREEN) / (TALL_SCREEN - SHORT_SCREEN)).clamp(0.0, 1.0);
    let height_share = SHORT_HEIGHT_SHARE + (TALL_HEIGHT_SHARE - SHORT_HEIGHT_SHARE) * t;
    let fit_height = height * height_share / canvas_h;
    let fit_width = width * WIDTH_SHARE / canvas_w;
    fit_height.min(fit_width).min(MAX_SCALE).max(MIN_SCALE)
}

/// The Slint scale factor for a window of `width` x `height` physical
/// pixels on a monitor whose Windows display scale is `system_scale`.
pub fn window_scale(width: f32, height: f32, system_scale: f32, canvas: Canvas) -> f32 {
    let system_scale = if system_scale.is_finite() && system_scale > 0.0 { system_scale } else { 1.0 };
    effective_scale(width / system_scale, height / system_scale, canvas) * system_scale
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn large_monitor_threshold_is_physical_and_inclusive() {
        assert!(!large_monitor(None));
        assert!(!large_monitor(Some(19.99)));
        assert!(large_monitor(Some(20.0)));
        assert!(large_monitor(Some(24.0)));
    }

    #[test]
    fn desktop_projection_keeps_the_same_margins_at_4k() {
        let canvas = Canvas { width: 1948.0, height: 1036.0 };
        let hd = desktop_scale(1920.0, 1080.0, canvas);
        let uhd = desktop_scale(3840.0, 2160.0, canvas);
        assert_eq!(uhd, 2.0 * hd);
        assert!(uhd > MAX_SCALE);
    }

    /// Real displays: physical size and Windows display scale.
    pub struct Display {
        pub name: &'static str,
        pub width: f32,
        pub height: f32,
        pub scale: f32,
    }

    pub const DISPLAYS: [Display; 13] = [
        Display { name: "10\" 1280x800 @100%", width: 1280.0, height: 800.0, scale: 1.0 },
        Display { name: "10.5\" 1920x1200 @200%", width: 1920.0, height: 1200.0, scale: 2.0 },
        Display { name: "13\" 2560x1600 @200%", width: 2560.0, height: 1600.0, scale: 2.0 },
        Display { name: "14\" 1920x1200 @125%", width: 1920.0, height: 1200.0, scale: 1.25 },
        Display { name: "15.6\" 1920x1080 @125%", width: 1920.0, height: 1080.0, scale: 1.25 },
        Display { name: "24\" 1920x1080 @100%", width: 1920.0, height: 1080.0, scale: 1.0 },
        Display { name: "27\" 2560x1440 @100%", width: 2560.0, height: 1440.0, scale: 1.0 },
        Display { name: "27\" 3840x2160 @150%", width: 3840.0, height: 2160.0, scale: 1.5 },
        Display { name: "30\" 2560x1600 @100%", width: 2560.0, height: 1600.0, scale: 1.0 },
        Display { name: "32\" 3840x2160 @150%", width: 3840.0, height: 2160.0, scale: 1.5 },
        Display { name: "24\" portrait 1080x1920 @100%", width: 1080.0, height: 1920.0, scale: 1.0 },
        Display { name: "27\" portrait 1440x2560 @150%", width: 1440.0, height: 2560.0, scale: 1.5 },
        Display { name: "10\" portrait 800x1280 @100%", width: 800.0, height: 1280.0, scale: 1.0 },
    ];

    const SINGLE: Canvas = Canvas { width: STAGE_WIDTH, height: STAGE_HEIGHT };

    fn window_scale(width: f32, height: f32, system_scale: f32) -> f32 {
        super::window_scale(width, height, system_scale, SINGLE)
    }

    fn effective_scale(width: f32, height: f32) -> f32 {
        super::effective_scale(width, height, SINGLE)
    }

    #[test]
    fn every_builtin_layout_fits_every_display() {
        for layout in crate::layout::builtins() {
            let rect = layout.canvas();
            let canvas = Canvas { width: rect.width, height: rect.height };
            for display in &DISPLAYS {
                let slint = super::window_scale(display.width, display.height, display.scale, canvas);
                let effective = slint / display.scale;
                let what = format!("{} on {}", layout.id, display.name);
                assert!(canvas.width * slint <= display.width * 0.98, "{what}: too wide");
                assert!(canvas.height * slint <= display.height * 0.98, "{what}: too tall");
                // Below the legible floor a simpler layout is shown instead;
                // `fallback` tests that every built-in ends up legible.
                assert!(effective >= 0.6, "{what}: effective scale {effective}");
            }
        }
    }

    #[test]
    fn single_widget_layouts_keep_the_original_scale() {
        for layout in crate::layout::builtins().iter().filter(|layout| layout.tiles.len() == 1) {
            let rect = layout.canvas();
            assert_eq!(Canvas { width: rect.width, height: rect.height }, SINGLE, "{}", layout.id);
        }
    }

    #[test]
    fn stage_fits_and_stays_in_a_legible_band_on_real_displays() {
        for display in &DISPLAYS {
            let slint = window_scale(display.width, display.height, display.scale);
            let effective = slint / display.scale;
            let (stage_w, stage_h) = (STAGE_WIDTH * slint, STAGE_HEIGHT * slint);
            // Fits with at least 1% margin on each side, in physical pixels.
            assert!(stage_h <= display.height * 0.98, "{}: {stage_h} tall on {}", display.name, display.height);
            assert!(stage_w <= display.width * 0.98, "{}: {stage_w} wide on {}", display.name, display.width);
            // Smallest mockup text is 9.5px; at 0.75 it is still ~7 effective
            // px. The top end keeps big monitors from a wall-sized widget.
            assert!((0.75..=MAX_SCALE).contains(&effective), "{}: effective scale {effective}", display.name);
        }
    }

    #[test]
    fn short_screens_use_more_of_their_height() {
        let share = |w: f32, h: f32, s: f32| STAGE_HEIGHT * window_scale(w, h, s) / h;
        // 10.5" tablet at 200% is only 600 effective px tall.
        assert!(share(1920.0, 1200.0, 2.0) > 0.95);
        assert!(share(1280.0, 800.0, 1.0) > 0.92);
        // The dev laptop keeps roughly the original 86% look.
        let laptop = share(1920.0, 1200.0, 1.25);
        assert!((0.86..0.89).contains(&laptop), "{laptop}");
    }

    #[test]
    fn large_monitors_are_capped_not_filled() {
        for (w, h, s) in [(2560.0, 1440.0, 1.0), (3840.0, 2160.0, 1.5), (2560.0, 1600.0, 1.0)] {
            assert_eq!(window_scale(w, h, s) / s, MAX_SCALE);
            assert!(STAGE_HEIGHT * window_scale(w, h, s) / h < 0.75);
        }
    }

    #[test]
    fn same_screen_at_a_higher_windows_scale_draws_larger() {
        // Raising the Windows scale is the user asking for bigger UI.
        assert!(window_scale(3840.0, 2160.0, 1.5) > window_scale(3840.0, 2160.0, 1.0));
        assert!(window_scale(1920.0, 1080.0, 1.25) > window_scale(1920.0, 1080.0, 1.0));
    }

    #[test]
    fn bad_system_scale_falls_back_to_100_percent() {
        assert_eq!(window_scale(1920.0, 1080.0, 0.0), window_scale(1920.0, 1080.0, 1.0));
        assert_eq!(window_scale(1920.0, 1080.0, f32::NAN), window_scale(1920.0, 1080.0, 1.0));
    }

    #[test]
    fn tiny_dev_window_hits_the_floor() {
        assert_eq!(effective_scale(100.0, 100.0), MIN_SCALE);
    }
}
