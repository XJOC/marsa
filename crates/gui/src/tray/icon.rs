//! The icon's image: the Marsa mark (a rope round a bollard, the rope drawn
//! as the letter mim), rendered once from `assets/brand/mark-white.svg` and
//! embedded as raw RGBA, so no image decoder ships. How the files are made:
//! `assets/brand/README.md`.
//!
//! On macOS it is a template image: the system reads only its alpha channel
//! and recolours it for the menu bar, so it gets the plain shape. A dark rim
//! there would fill the gap where the rope crosses the post. Windows and
//! Linux draw the image as it is: white with a thin dark rim, so it shows on
//! a light and on a dark bar.

/// The side of the image in pixels. Each bar scales it to its own size.
pub const SIZE: u32 = 32;

/// The number of bytes in the image.
const LEN: usize = (SIZE * SIZE * 4) as usize;

/// The plain white mark, for the macOS template image.
// The cfg picks one of two embedded files, so it cannot live in `platform`:
// the macOS menu bar wants the plain shape, the other bars the rim.
#[cfg(target_os = "macos")]
const IMAGE: &[u8; LEN] = include_bytes!("../../assets/brand/tray-32.rgba");

/// The white mark with a one-pixel dark rim, for Windows and Linux.
// See the cfg above.
#[cfg(not(target_os = "macos"))]
const IMAGE: &[u8; LEN] = include_bytes!("../../assets/brand/tray-32-rim.rgba");

/// The RGBA bytes of the image, row by row: `SIZE * SIZE * 4` of them.
pub fn rgba() -> Vec<u8> {
    IMAGE.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(bytes: &[u8], x: u32, y: u32) -> [u8; 4] {
        let start = ((y * SIZE + x) * 4) as usize;
        bytes[start..start + 4].try_into().unwrap()
    }

    #[test]
    fn the_image_has_one_rgba_pixel_per_point() {
        assert_eq!(rgba().len(), LEN);
    }

    #[test]
    fn the_bollard_and_the_rope_are_drawn_and_the_corners_are_clear() {
        let bytes = rgba();
        assert_eq!(at(&bytes, 16, 8), [255, 255, 255, 255], "the head");
        assert_eq!(at(&bytes, 5, 18), [255, 255, 255, 255], "the rope's line");
        assert_eq!(at(&bytes, 0, 0)[3], 0, "the corner");
        assert_eq!(at(&bytes, SIZE - 1, SIZE - 1)[3], 0, "the corner");
    }

    #[test]
    fn the_gap_between_the_rope_and_the_post_stays_open() {
        let gap = at(&rgba(), 12, 14);
        assert!(
            gap[3] < 200 || gap[..3] == [0, 0, 0],
            "the gap is filled: {gap:?}"
        );
    }

    // Only the macOS image is a template; see the module comment.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_template_image_has_no_rim() {
        // The system reads only the alpha, so a dark rim would show as ink.
        assert!(
            rgba()
                .chunks(4)
                .all(|pixel| pixel[..3] == [255, 255, 255] || pixel[3] == 0)
        );
    }
}
