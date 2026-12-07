//! A frame's picture into the host's pixels: WPE's shared-memory buffers are
//! `WPE_PIXEL_FORMAT_ARGB8888`, premultiplied 32-bit words, which a
//! little-endian machine stores as B, G, R, A; the host's are premultiplied
//! R, G, B, A. Only the part that changed is copied.

/// A rectangle of pixels, `[x, y, width, height]`.
pub type Rect = [i32; 4];

/// The smallest rectangle holding `a` and `b`.
pub fn union(a: Option<Rect>, b: Rect) -> Rect {
    let Some(a) = a else { return b };
    let (left, top) = (a[0].min(b[0]), a[1].min(b[1]));
    let right = (a[0] + a[2]).max(b[0] + b[2]);
    let bottom = (a[1] + a[3]).max(b[1] + b[3]);
    [left, top, right - left, bottom - top]
}

/// `rect` inside a `width` by `height` picture, or `None` when nothing of it is.
pub fn clamp(rect: Rect, width: i32, height: i32) -> Option<Rect> {
    let (left, top) = (rect[0].max(0), rect[1].max(0));
    let right = (rect[0] + rect[2]).min(width);
    let bottom = (rect[1] + rect[3]).min(height);
    (right > left && bottom > top).then_some([left, top, right - left, bottom - top])
}

/// The bytes from one row to the next in the `len` bytes
/// `wpe_buffer_import_to_pixels` gave for a `width` by `height` picture, or
/// `None` when they are not that many whole rows. A shared-memory buffer's
/// bytes come as its producer laid them out, rows padded or not, through
/// WPE WebKit 2.54.2, and packed at four bytes a pixel from 2.54.3
/// (`WPEBufferSHM.cpp`); the length says which.
pub fn stride(len: usize, width: i32, height: i32) -> Option<usize> {
    let width = usize::try_from(width).ok()?;
    let height = usize::try_from(height).ok().filter(|h| *h > 0)?;
    let stride = len / height;
    (len % height == 0 && stride >= width.checked_mul(4)?).then_some(stride)
}

/// Copies `rect` of `source` (`B, G, R, A` rows `source_stride` bytes apart)
/// into the same place of `target` (`R, G, B, A` rows `target_stride` bytes
/// apart). The caller has clamped `rect` to both.
pub fn copy(
    source: &[u8],
    source_stride: usize,
    target: &mut [u8],
    target_stride: usize,
    rect: Rect,
) {
    let [x, y, width, height] = rect.map(|v| v as usize);
    for row in y..y + height {
        let from = &source[row * source_stride + x * 4..row * source_stride + (x + width) * 4];
        let to = &mut target[row * target_stride + x * 4..row * target_stride + (x + width) * 4];
        for (to, from) in to
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(from.as_chunks::<4>().0)
        {
            *to = [from[2], from[1], from[0], from[3]];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_changed_part_is_copied_with_red_and_blue_swapped() {
        // A 3x2 picture of B, G, R, A words, rows padded to 16 bytes.
        let mut source = vec![0u8; 32];
        for (i, px) in [(0, 0), (1, 0), (2, 0), (0, 1), (1, 1), (2, 1)]
            .iter()
            .enumerate()
        {
            let at = px.1 * 16 + px.0 * 4;
            source[at..at + 4].copy_from_slice(&[i as u8, 10, 20 + i as u8, 255]);
        }
        let mut target = vec![7u8; 24];
        copy(&source, 16, &mut target, 12, [1, 1, 2, 1]);
        assert_eq!(&target[..12], &[7; 12], "the first row did not change");
        assert_eq!(&target[12..16], &[7; 4]);
        assert_eq!(&target[16..20], &[24, 10, 4, 255]);
        assert_eq!(&target[20..24], &[25, 10, 5, 255]);
    }

    #[test]
    fn the_stride_is_the_bytes_of_a_row_padded_or_packed() {
        assert_eq!(stride(3 * 4 * 2, 3, 2), Some(12), "packed");
        assert_eq!(stride(16 * 2, 3, 2), Some(16), "padded");
        assert_eq!(stride(3 * 4 * 2 - 1, 3, 2), None, "too few");
        assert_eq!(stride(3 * 4 * 2 + 1, 3, 2), None, "not whole rows");
        assert_eq!(stride(0, 3, 0), None);
        assert_eq!(stride(usize::MAX, i32::MAX, 1), Some(usize::MAX));
    }

    #[test]
    fn damage_is_held_together_and_kept_inside_the_picture() {
        assert_eq!(union(None, [1, 2, 3, 4]), [1, 2, 3, 4]);
        assert_eq!(union(Some([0, 0, 2, 2]), [5, 5, 1, 1]), [0, 0, 6, 6]);
        assert_eq!(clamp([-2, -2, 5, 5], 10, 10), Some([0, 0, 3, 3]));
        assert_eq!(clamp([8, 8, 5, 5], 10, 10), Some([8, 8, 2, 2]));
        assert_eq!(clamp([12, 0, 5, 5], 10, 10), None);
    }
}
