use super::valid_trim;
pub(super) use crate::stitcher::fmp4::paired_intervals as intervals;

// Round outward to all intersected GOPs, even for a sub-GOP selection
// meeting the minimum. The final AAC tail is not a GOP; reset alone restores
// the entire original two-track duration.
pub(super) fn snap(gops: &[(u64, u64)], duration: u64, start: u64, end: u64) -> Option<(u64, u64)> {
    if !valid_trim(start, end, duration) {
        return None;
    }
    let first = gops.iter().find(|&&(_, b)| b > start)?.0;
    let last = gops.iter().rev().find(|&&(a, _)| a < end)?.1;
    valid_trim(first, last, duration).then_some((first, last))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_box_sizes_and_non_video_spans_are_not_cut_points() {
        for size in [0u32, 1, 7, 9, u32::MAX] {
            let bytes = [size.to_be_bytes(), *b"moov"].concat();
            assert!(intervals(&bytes, 5000).is_none());
        }
        assert_eq!(snap(&[], 5000, 0, 1000), None);
        assert_eq!(snap(&[(0, 1000)], 2000, 1000, 2000), None);
        assert_eq!(snap(&[(0, 1000)], 1010, 500, 1010), Some((0, 1000)));
    }
}
