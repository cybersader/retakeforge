//! Common in-process thumbnail renderer for decoded 8-bit 4:2:0 pictures.
use anyhow::{ensure, Context, Result};

pub(super) fn avc_payload(tag: &[u8], packet_type: u8) -> Result<&[u8]> {
    ensure!(
        tag.len() > 5 && tag[0] & 0x0f == 7 && tag[1] == packet_type,
        "Expected a legacy AVC FLV tag"
    );
    Ok(&tag[5..])
}

pub(super) struct Plane {
    width: usize,
    height: usize,
    data: Vec<u8>,
}

impl Plane {
    pub(super) fn copy(data: &[u8], width: usize, height: usize, stride: usize) -> Result<Self> {
        ensure!(
            width > 0 && height > 0 && stride >= width,
            "Invalid decoded plane dimensions"
        );
        let end = (height - 1)
            .checked_mul(stride)
            .and_then(|offset| offset.checked_add(width));
        ensure!(
            end.is_some_and(|end| end <= data.len()),
            "Invalid decoded plane extent"
        );
        let mut packed = Vec::with_capacity(width * height);
        for row in 0..height {
            packed.extend_from_slice(&data[row * stride..row * stride + width]);
        }
        Ok(Self {
            width,
            height,
            data: packed,
        })
    }

    fn scale(&self, width: usize, height: usize) -> Vec<f64> {
        let horizontal = axis_taps(self.width, width);
        let vertical = axis_taps(self.height, height);
        let mut rows = Vec::with_capacity(width * self.height);
        for row in self.data.chunks_exact(self.width) {
            rows.extend(horizontal.iter().map(|taps| {
                taps.iter()
                    .map(|&(index, weight)| f64::from(row[index]) * weight)
                    .sum::<f64>()
            }));
        }
        let mut result = Vec::with_capacity(width * height);
        for taps in vertical {
            for x in 0..width {
                result.push(
                    taps.iter()
                        .map(|&(index, weight)| rows[index * width + x] * weight)
                        .sum(),
                );
            }
        }
        result
    }
}

fn axis_taps(source: usize, target: usize) -> Vec<Vec<(usize, f64)>> {
    (0..target)
        .map(|i| {
            if source > target {
                // Average the whole footprint when shrinking, including fractional edges.
                // In units of 1/target source pixels, the footprint spans [start, end).
                let start = i * source;
                let end = start + source;
                (start / target..=(end - 1) / target)
                    .map(|pixel| {
                        let overlap = end.min((pixel + 1) * target) - start.max(pixel * target);
                        (pixel, overlap as f64 / source as f64)
                    })
                    .collect()
            } else {
                // Keep centered bilinear interpolation when enlarging luma or chroma.
                let point = ((i as f64 + 0.5) * source as f64 / target as f64 - 0.5)
                    .clamp(0.0, (source - 1) as f64);
                let pixel = point as usize;
                let fraction = point.fract();
                vec![
                    (pixel, 1.0 - fraction),
                    ((pixel + 1).min(source - 1), fraction),
                ]
            }
        })
        .collect()
}

pub(super) struct Picture {
    pub(super) planes: [Plane; 3],
    pub(super) full_range: bool,
}

impl Picture {
    pub(super) fn jpeg(&self) -> Result<Vec<u8>> {
        const W: u16 = 160;
        const H: u16 = 90;
        let (width, height) = (usize::from(W), usize::from(H));
        let scaled = self
            .planes
            .each_ref()
            .map(|plane| plane.scale(width, height));
        let mut pixels = Vec::with_capacity(width * height * 3);
        for pixel in 0..width * height {
            for (i, plane) in scaled.iter().enumerate() {
                let sample = plane[pixel];
                let sample = if self.full_range {
                    sample
                } else if i == 0 {
                    (sample - 16.0) * 255.0 / 219.0
                } else {
                    (sample - 128.0) * 255.0 / 224.0 + 128.0
                };
                pixels.push(sample.round().clamp(0.0, 255.0) as u8);
            }
        }
        let mut jpeg = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, 75);
        encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::F_2_2);
        encoder
            .encode(&pixels, W, H, jpeg_encoder::ColorType::Ycbcr)
            .context("Could not encode thumbnail JPEG")?;
        Ok(jpeg)
    }

    #[cfg(test)]
    pub(super) fn packed(&self) -> Vec<u8> {
        self.planes
            .iter()
            .flat_map(|p| p.data.iter().copied())
            .collect()
    }
}
