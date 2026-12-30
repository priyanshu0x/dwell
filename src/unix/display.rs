//! Match the window's output to a DRM connector. Resolution alone can't
//! distinguish a laptop panel from a desktop monitor.
use std::cell::RefCell;
use std::time::{Duration, Instant};

/// A newly mapped Wayland window can still have Slint's provisional
/// dimensions. Its configured size and output must both be known before
/// choosing the 20-inch layout or rendering an opening frame.
pub(crate) fn fullscreen_ready(size: slint::PhysicalSize) -> bool {
    if super::headless() || !super::wayland_session() {
        return true;
    }
    super::with_native(|window| {
        let native = window.inner_size();
        configured(
            size,
            (native.width, native.height),
            window.fullscreen().is_some(),
            window.current_monitor().is_some(),
        )
    })
    .unwrap_or(false)
}

fn configured(
    size: slint::PhysicalSize,
    native: (u32, u32),
    fullscreen: bool,
    has_output: bool,
) -> bool {
    fullscreen
        && has_output
        && size.width > 0
        && size.height > 0
        && (size.width, size.height) == native
}

pub fn diagonal() -> Option<f32> {
    let name = super::with_native(|window| window.current_monitor()?.name())??;
    // Window fitting also runs on every tick. Only probe again on a move
    // or occasionally to catch a replacement on the same connector.
    thread_local! {
        static LAST: RefCell<Option<(String, Instant, Option<f32>)>> = const { RefCell::new(None) };
    }
    LAST.with(|last| {
        if let Some((output, at, value)) = &*last.borrow() {
            if *output == name && at.elapsed() < Duration::from_secs(30) {
                return *value;
            }
        }
        let value = probe(&name);
        *last.borrow_mut() = Some((name, Instant::now(), value));
        value
    })
}

fn probe(name: &str) -> Option<f32> {
    let mut sizes = std::fs::read_dir("/sys/class/drm")
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name();
            let (_, output) = file.to_str()?.split_once('-')?;
            // X11 often calls HDMI-A-2 HDMI-2.
            if output != name && output.replace("HDMI-A-", "HDMI-") != name {
                return None;
            }
            diagonal_inches(&std::fs::read(entry.path().join("edid")).ok()?)
        });
    let first = sizes.next()?;
    // Connector names can repeat on multi-GPU machines.
    sizes.next().is_none().then_some(first)
}

fn diagonal_inches(bytes: &[u8]) -> Option<f32> {
    let block = bytes.get(..128)?;
    if !block.starts_with(&[0, 255, 255, 255, 255, 255, 255, 0])
        || block.iter().copied().fold(0u8, u8::wrapping_add) != 0
    {
        return None;
    }
    // Prefer the detailed timing's millimetres to the rounded centimetres
    // in the base block. Zero dimensions can mean aspect ratio only.
    for d in block[54..126].chunks_exact(18) {
        if d[0] == 0 && d[1] == 0 {
            continue;
        }
        let w = u16::from(d[12]) + (u16::from(d[14] >> 4) << 8);
        let h = u16::from(d[13]) + (u16::from(d[14] & 15) << 8);
        if w > 0 && h > 0 {
            return Some((w as f32).hypot(h as f32) / 25.4);
        }
    }
    (block[21] > 0 && block[22] > 0).then(|| (block[21] as f32).hypot(block[22] as f32) / 2.54)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_frame_waits_for_the_fullscreen_output_and_matching_pixels() {
        let native = (2560, 1440);
        let full = slint::PhysicalSize::new(2560, 1440);
        assert!(!configured(
            slint::PhysicalSize::new(480, 320),
            native,
            true,
            true
        ));
        assert!(!configured(
            slint::PhysicalSize::new(0, 0),
            (0, 0),
            true,
            true
        ));
        assert!(!configured(full, native, false, true));
        assert!(!configured(full, native, true, false));
        assert!(configured(full, native, true, true));
    }

    #[test]
    fn physical_size_prefers_precise_timings_and_rejects_missing_or_corrupt_edid() {
        let mut edid = [0u8; 128];
        edid[1..7].fill(255);
        let checksum =
            |e: &mut [u8; 128]| e[127] = e[..127].iter().copied().fold(0u8, u8::wrapping_sub);
        checksum(&mut edid);
        assert_eq!(diagonal_inches(&edid), None);
        edid[21..23].copy_from_slice(&[34, 19]);
        checksum(&mut edid);
        assert!(diagonal_inches(&edid).unwrap() < 20.0);
        edid[54] = 1;
        edid[66..69].copy_from_slice(&[41, 55, 0x21]);
        checksum(&mut edid);
        assert!((diagonal_inches(&edid).unwrap() - 25.0).abs() < 0.1);
        edid[10] ^= 1;
        assert_eq!(diagonal_inches(&edid), None);
        assert_eq!(diagonal_inches(&[]), None);
    }
}
