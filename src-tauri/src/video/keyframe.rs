//! Keyframe (I-frame) Detection
//!
//! Scans H.264 NAL units to identify keyframes (IDR slices).

use super::NalType;

/// Check if H.264 NAL data represents a keyframe
pub fn is_keyframe(nal_data: &[u8]) -> bool {
    if nal_data.is_empty() {
        return false;
    }
    let nal_type = NalType::from(nal_data[0]);
    nal_type == NalType::IdrSlice
}

/// Detector for H.264 keyframes
pub struct KeyframeDetector {
    /// H.264 start code to look for
    #[allow(dead_code)]
    start_code: Vec<u8>,
}

impl KeyframeDetector {
    /// Create a new keyframe detector
    pub fn new() -> Self {
        Self {
            // Standard H.264 start code (0x00 0x00 0x00 0x01)
            start_code: vec![0x00, 0x00, 0x00, 0x01],
        }
    }

    /// Check if a NAL unit is a keyframe (IDR slice)
    pub fn is_keyframe(&self, nal_unit: &[u8]) -> bool {
        if nal_unit.is_empty() {
            return false;
        }

        // NAL unit type is in bits 0-4 of the first byte after the start code
        let nal_type = NalType::from(nal_unit[0]);
        nal_type == NalType::IdrSlice
    }

    /// Find all NAL unit boundaries in a buffer
    pub fn find_nal_units(&self, data: &[u8]) -> Vec<NalUnit> {
        let mut units = Vec::new();
        let mut pos = 0;

        while pos < data.len() {
            // Look for start code
            if let Some(start) = self.find_start_code(data, pos) {
                // Find next start code (or end of data)
                let end = self.find_start_code(data, start + 4).unwrap_or(data.len());

                // Extract NAL unit (skip start code)
                let nal_start = start + self.start_code_len(&data[start..]);
                if nal_start < end {
                    let nal_type = NalType::from(data[nal_start]);
                    units.push(NalUnit {
                        offset: start,
                        length: end - start,
                        nal_type,
                    });
                }

                pos = end;
            } else {
                break;
            }
        }

        units
    }

    /// Find the position of a start code in data starting from offset
    fn find_start_code(&self, data: &[u8], offset: usize) -> Option<usize> {
        if offset + 4 > data.len() {
            return None;
        }

        // Look for 0x00 0x00 0x00 0x01 or 0x00 0x00 0x01
        for i in offset..data.len().saturating_sub(3) {
            if data[i] == 0x00 && data[i + 1] == 0x00 {
                if data[i + 2] == 0x01 {
                    return Some(i);
                }
                if i + 3 < data.len() && data[i + 2] == 0x00 && data[i + 3] == 0x01 {
                    return Some(i);
                }
            }
        }

        None
    }

    /// Get the length of the start code at a position
    fn start_code_len(&self, data: &[u8]) -> usize {
        if data.len() >= 4
            && data[0] == 0x00
            && data[1] == 0x00
            && data[2] == 0x00
            && data[3] == 0x01
        {
            4
        } else if data.len() >= 3 && data[0] == 0x00 && data[1] == 0x00 && data[2] == 0x01 {
            3
        } else {
            0
        }
    }

    /// Find the nearest keyframe at or before a position
    pub fn find_keyframe_before(&self, data: &[u8], position: usize) -> Option<usize> {
        let units = self.find_nal_units(data);

        // Find last keyframe before position
        units
            .iter()
            .filter(|u| u.offset <= position && u.nal_type == NalType::IdrSlice)
            .last()
            .map(|u| u.offset)
    }
}

impl Default for KeyframeDetector {
    fn default() -> Self {
        Self::new()
    }
}

/// Information about a NAL unit
#[derive(Debug, Clone)]
pub struct NalUnit {
    /// Byte offset in the original data
    pub offset: usize,

    /// Length including start code
    pub length: usize,

    /// Type of NAL unit
    pub nal_type: NalType,
}

impl NalUnit {
    /// Check if this is a keyframe
    pub fn is_keyframe(&self) -> bool {
        self.nal_type == NalType::IdrSlice
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_keyframe() {
        let detector = KeyframeDetector::new();

        // IDR slice (type 5)
        assert!(detector.is_keyframe(&[0x65])); // 0x65 = 0b01100101, type = 5

        // Non-IDR slice (type 1)
        assert!(!detector.is_keyframe(&[0x41])); // 0x41 = 0b01000001, type = 1
    }

    #[test]
    fn test_find_start_code() {
        let detector = KeyframeDetector::new();

        // 4-byte start code
        let data = vec![0x00, 0x00, 0x00, 0x01, 0x65];
        assert_eq!(detector.find_start_code(&data, 0), Some(0));

        // 3-byte start code
        let data = vec![0x00, 0x00, 0x01, 0x65];
        assert_eq!(detector.find_start_code(&data, 0), Some(0));
    }
}
