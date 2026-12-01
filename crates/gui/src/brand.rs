//! The app icon of the window: the Marsa mark, white on ink, rendered once
//! from `assets/brand/app-icon.svg` and embedded as raw RGBA, so no image
//! decoder ships. How the file is made: `assets/brand/README.md`.

use eframe::egui::IconData;

/// The side of the icon in pixels. The system scales it for the Dock and the
/// taskbar.
const SIZE: u32 = 256;

/// The RGBA bytes of the icon, row by row.
const IMAGE: &[u8; (SIZE * SIZE * 4) as usize] = include_bytes!("../assets/brand/app-256.rgba");

/// The icon, for `ViewportBuilder::with_icon`.
pub fn app_icon() -> IconData {
    IconData {
        rgba: IMAGE.to_vec(),
        width: SIZE,
        height: SIZE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_is_a_square_of_rgba_pixels() {
        let icon = app_icon();
        assert_eq!((icon.width, icon.height), (SIZE, SIZE));
        assert_eq!(icon.rgba.len(), (SIZE * SIZE * 4) as usize);
    }

    #[test]
    fn the_corners_are_rounded_and_the_middle_is_the_ink_ground() {
        let icon = app_icon();
        let at = |x: u32, y: u32| {
            let start = ((y * SIZE + x) * 4) as usize;
            <[u8; 4]>::try_from(&icon.rgba[start..start + 4]).unwrap()
        };
        assert_eq!(at(0, 0)[3], 0, "the corner is clear");
        assert_eq!(at(4, 128), [0x16, 0x23, 0x2E, 255], "the ink ground");
    }
}
