//! Strict video FLV pipe. A framing error ends the connection, never search for a new sync.
use crate::rtmp::dvr::{ReadError, MAX_PENDING};
use ReadError::{InvalidMedia, Limit};

#[derive(Debug, Copy, Clone)]
pub(crate) struct Tag<'a> {
    pub video: bool,
    pub dts: u32,
    pub data: &'a [u8],
}

#[derive(Default)]
enum State {
    #[default]
    Header,
    Tag,
    Prefix(usize),
    Body(usize),
    Failed,
}

#[derive(Default)]
pub(crate) struct FlvReader {
    state: State,
    buf: Vec<u8>,
    audio: bool,
    video_only: bool,
}

fn be24(b: &[u8]) -> u32 {
    u32::from_be_bytes([0, b[0], b[1], b[2]])
}

impl FlvReader {
    pub fn video_only() -> Self {
        Self {
            video_only: true,
            ..Self::default()
        }
    }
    pub fn push(
        &mut self,
        mut bytes: &[u8],
        mut emit: impl FnMut(Tag<'_>) -> Result<(), ReadError>,
    ) -> Result<(), ReadError> {
        while !bytes.is_empty() {
            let need = match self.state {
                State::Header | State::Prefix(_) => 13,
                State::Tag => 11,
                State::Body(n) => 11 + n + 4,
                State::Failed => return Err(InvalidMedia),
            };
            let count = bytes.len().min(need - self.buf.len());
            self.buf.extend_from_slice(&bytes[..count]);
            bytes = &bytes[count..];
            if self.buf.len() < need {
                break;
            }
            let b = &self.buf;
            self.state = match std::mem::replace(&mut self.state, State::Failed) {
                State::Header => {
                    if &b[..4] != b"FLV\x01"
                        || !matches!(b[4], 1 | 5)
                        || (self.video_only && b[4] != 1)
                        || b[5..] != [0, 0, 0, 9, 0, 0, 0, 0]
                    {
                        return Err(InvalidMedia);
                    }
                    self.audio = b[4] == 5;
                    self.buf.clear();
                    State::Tag
                }
                State::Tag => {
                    let min = match b[0] {
                        9 => 5,
                        8 if self.audio => 2,
                        _ => return Err(InvalidMedia),
                    };
                    let n = be24(&b[1..]) as usize;
                    if n < min || be24(&b[8..]) != 0 {
                        return Err(InvalidMedia);
                    }
                    if n > MAX_PENDING {
                        return Err(Limit);
                    }
                    State::Prefix(n)
                }
                State::Prefix(n) => {
                    if b[12] == 0 && n > 64 << 10 {
                        return Err(Limit);
                    }
                    State::Body(n)
                }
                State::Body(n) => {
                    if b[11 + n..] != (11 + n as u32).to_be_bytes() {
                        return Err(InvalidMedia);
                    }
                    emit(Tag {
                        video: b[0] == 9,
                        dts: u32::from(b[7]) << 24 | be24(&b[4..]),
                        data: &b[11..11 + n],
                    })?;
                    self.buf.clear();
                    State::Tag
                }
                State::Failed => return Err(InvalidMedia),
            };
        }
        Ok(())
    }
    pub fn finish(&self) -> Result<(), ReadError> {
        if matches!(self.state, State::Tag) && self.buf.is_empty() {
            Ok(())
        } else {
            Err(InvalidMedia)
        }
    }
}

#[cfg(test)]
pub(crate) fn fixture(prefix: &[u8]) -> &'static [u8] {
    let mut bytes = &include_bytes!("../../tests/fixtures/media-backend.flv")[13..];
    while !bytes.is_empty() {
        let n = u32::from_be_bytes([0, bytes[1], bytes[2], bytes[3]]) as usize;
        let data = &bytes[11..11 + n];
        if data.starts_with(prefix) {
            return data;
        }
        bytes = &bytes[15 + n..];
    }
    panic!("missing test packet")
}
