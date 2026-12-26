//! Is a TV the only screen of this computer? A lone TV looks like a private monitor to the
//! mirror checks, but a whole room can see it.
//!
//! The rule lives in `is_tv`. It can be wrong in both directions:
//! - A large monitor on HDMI counts as a TV. On macOS the kind of connection is not reported, so
//!   there every external screen of that size counts. The clips then stay closed until someone
//!   turns the setting on.
//! - A TV below 31 inches, or a smaller TV or projector behind a DisplayPort, VGA or DVI adapter,
//!   counts as a monitor. Its clips open as they did before this rule existed.

/// TVs sold as 32 inches measure about 31.5, and displays round their size to centimetres.
const TV_INCHES: f64 = 31.0;
/// Desk monitors of 32 inches are common on these connections, and TVs only appear behind an adapter.
const TV_INCHES_BEHIND_ADAPTER: f64 = 40.0;
/// Below this the number is a placeholder. Many TVs and projectors report 16 by 9 centimetres.
const SMALLEST_REAL_INCHES: f64 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Link {
    /// HDMI, the old TV outputs, wireless TV, or an external screen whose connection is unknown.
    Tv,
    /// Includes USB-C.
    DisplayPort,
    /// VGA, DVI and USB graphics. Virtual machines pretend to have some of these.
    OtherWired,
    /// A built-in panel, or an output without a real connector.
    NotTv,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Screen {
    pub link: Link,
    /// Width and height in millimetres, exactly as reported.
    pub mm: (u32, u32),
}

/// What the display probe knows about the screen that shows this window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Privacy {
    /// Mirrored, hidden or uncertain.
    Shared,
    Private,
    /// Not mirrored, but it is a TV and there is no other screen.
    OnlyTv,
}

impl Privacy {
    /// `screens` are all screens that show a picture right now.
    pub fn new(unmirrored: bool, screens: &[Screen]) -> Self {
        match screens {
            _ if !unmirrored => Self::Shared,
            [only] if is_tv(*only) => Self::OnlyTv,
            _ => Self::Private,
        }
    }
}

fn is_tv(screen: Screen) -> bool {
    let inches = diagonal_inches(screen.mm);
    match screen.link {
        Link::Tv => inches.is_none_or(|d| d >= TV_INCHES),
        // A DisplayPort monitor always reports its size. A projector behind an adapter may not.
        Link::DisplayPort => inches.is_none_or(|d| d >= TV_INCHES_BEHIND_ADAPTER),
        Link::OtherWired => inches.is_some_and(|d| d >= TV_INCHES_BEHIND_ADAPTER),
        Link::NotTv => false,
    }
}

/// `None` if the size is missing or cannot be a real screen.
fn diagonal_inches((width, height): (u32, u32)) -> Option<f64> {
    let (width, height) = (f64::from(width), f64::from(height));
    if width.min(height) * 4.0 < width.max(height) {
        return None;
    }
    let inches = width.hypot(height) / 25.4;
    (inches >= SMALLEST_REAL_INCHES).then_some(inches)
}

/// The size in millimetres from a display's own data block. (0, 0) if it is missing or damaged.
#[cfg(any(test, target_os = "windows"))]
pub(super) fn edid_mm(edid: &[u8]) -> (u32, u32) {
    match edid.get(..128) {
        Some(base)
            if base[..8] == [0, 255, 255, 255, 255, 255, 255, 0]
                && base.iter().copied().fold(0u8, u8::wrapping_add) == 0 =>
        {
            (u32::from(base[21]) * 10, u32::from(base[22]) * 10)
        }
        _ => (0, 0),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::delay) const TV_55: (u32, u32) = (1210, 680);
    pub(in crate::delay) const TV_32: (u32, u32) = (700, 390);
    pub(in crate::delay) const MONITOR_27: (u32, u32) = (600, 340);

    fn only(link: Link, mm: (u32, u32)) -> Privacy {
        Privacy::new(true, &[Screen { link, mm }])
    }

    #[test]
    fn connection_and_size_decide_together() {
        use Link::*;
        use Privacy::*;
        for (link, mm, expected) in [
            (Tv, TV_55, OnlyTv),
            (Tv, TV_32, OnlyTv),
            (Tv, (690, 390), OnlyTv), // The same TV, rounded down.
            (Tv, MONITOR_27, Private),
            (Tv, (640, 400), Private), // 30 inches
            (Tv, (390, 700), OnlyTv),  // Turned upright.
            (DisplayPort, TV_32, Private),
            (DisplayPort, TV_55, OnlyTv),
            (OtherWired, TV_32, Private),
            (OtherWired, TV_55, OnlyTv),
            (NotTv, TV_55, Private),
        ] {
            assert_eq!(only(link, mm), expected, "{link:?} {mm:?}");
        }
    }

    #[test]
    fn a_missing_or_impossible_size_closes_the_clips_only_where_a_tv_is_likely() {
        for mm in [(0, 0), (0, 390), (700, 0), (160, 90), (16, 9), (700, 10)] {
            assert_eq!(only(Link::Tv, mm), Privacy::OnlyTv, "{mm:?}");
            assert_eq!(only(Link::DisplayPort, mm), Privacy::OnlyTv, "{mm:?}");
            // This is what a virtual machine looks like.
            assert_eq!(only(Link::OtherWired, mm), Privacy::Private, "{mm:?}");
            assert_eq!(only(Link::NotTv, mm), Privacy::Private, "{mm:?}");
        }
        assert_eq!(only(Link::Tv, (u32::MAX, u32::MAX)), Privacy::OnlyTv);
    }

    #[test]
    fn it_only_applies_to_exactly_one_unmirrored_screen() {
        let tv = Screen {
            link: Link::Tv,
            mm: TV_55,
        };
        assert_eq!(Privacy::new(true, &[tv, tv]), Privacy::Private);
        assert_eq!(Privacy::new(true, &[]), Privacy::Private);
        assert_eq!(Privacy::new(false, &[tv]), Privacy::Shared);
    }

    pub(in crate::delay) fn edid(width_cm: u8, height_cm: u8) -> Vec<u8> {
        let mut b = vec![0u8; 128];
        b[1..7].fill(255);
        (b[18], b[21], b[22]) = (1, width_cm, height_cm);
        b[127] = b.iter().copied().fold(0u8, u8::wrapping_sub);
        b
    }

    #[test]
    fn a_damaged_data_block_has_no_size() {
        let good = edid(121, 68);
        assert_eq!(edid_mm(&good), TV_55);
        assert_eq!(edid_mm(&[good.clone(), vec![7; 128]].concat()), TV_55);
        assert_eq!(edid_mm(&edid(0, 0)), (0, 0));
        assert_eq!(edid_mm(&[]), (0, 0));
        assert_eq!(edid_mm(&good[..127]), (0, 0));
        let mut damaged = good.clone();
        damaged[21] = 60;
        assert_eq!(edid_mm(&damaged), (0, 0));
        assert_eq!(edid_mm(&[0; 128]), (0, 0));
    }
}
