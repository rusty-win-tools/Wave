use crate::{
    audio::{Clip, Format},
    jobs::Progress,
};
use anyhow::{Context, Result, ensure};
use std::io::{Read, Seek, SeekFrom};
use symphonia::core::io::MediaSource;

fn read<const N: usize>(stream: &mut impl Read) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    stream
        .read_exact(&mut bytes)
        .context("Truncated AIFF file")?;
    Ok(bytes)
}

// Symphonia 0.5 counts the eight SSND control bytes as audio and can
// discard an entire final packet. Respect COMM frame count and SSND offset.
pub fn decode(mut stream: Box<dyn MediaSource>, progress: &Progress) -> Result<(Clip, String)> {
    ensure!(&read::<4>(&mut stream)? == b"FORM", "Not an AIFF file");
    let end = u32::from_be_bytes(read(&mut stream)?) as u64 + 8;
    let kind = read::<4>(&mut stream)?;
    ensure!(matches!(&kind, b"AIFF" | b"AIFC"), "Invalid AIFF container");
    ensure!(
        stream.byte_len().is_none_or(|len| len >= end),
        "Truncated AIFF container"
    );
    let mut common = None;
    let mut sound = None;
    while stream.stream_position()? + 8 <= end && (common.is_none() || sound.is_none()) {
        ensure!(!progress.cancelled(), "Cancelled");
        let tag = read::<4>(&mut stream)?;
        let size = u32::from_be_bytes(read(&mut stream)?) as u64;
        let next = stream.stream_position()? + size;
        ensure!(next <= end, "Truncated AIFF chunk");
        match &tag {
            b"COMM" => {
                let compressed = &kind == b"AIFC";
                ensure!(
                    size >= if compressed { 22 } else { 18 },
                    "Invalid AIFF descriptor"
                );
                let channels = u16::from_be_bytes(read(&mut stream)?) as usize;
                let frames = u32::from_be_bytes(read(&mut stream)?) as usize;
                let bits = u16::from_be_bytes(read(&mut stream)?) as usize;
                let exponent = u16::from_be_bytes(read(&mut stream)?) as i32;
                let mantissa = u64::from_be_bytes(read(&mut stream)?) as f64;
                let rate = (mantissa * 2f64.powi(exponent - 0x3fff - 63)).round() as u32;
                let codec = if compressed {
                    read(&mut stream)?
                } else {
                    *b"NONE"
                };
                let float = matches!(&codec, b"fl32" | b"FL32");
                ensure!(
                    (float && bits == 32)
                        || (matches!(&codec, b"NONE" | b"twos" | b"sowt")
                            && matches!(bits, 8 | 16 | 24 | 32)),
                    "Choose an AIFF with 8/16/24/32-bit PCM or 32-bit float audio"
                );
                let format = Format { rate, channels };
                format.check(frames * channels)?;
                common = Some((format, frames, bits / 8, float, &codec == b"sowt"));
            }
            b"SSND" => {
                ensure!(size >= 8, "Invalid AIFF sound chunk");
                let offset = u32::from_be_bytes(read(&mut stream)?) as u64;
                let data = stream.stream_position()? + 4 + offset;
                ensure!(data <= next, "Invalid AIFF sound offset");
                sound = Some((data, next - data));
            }
            _ => {}
        }
        stream.seek(SeekFrom::Start(next + size % 2))?;
    }
    let (format, frames, width, float, little) = common.context("Missing AIFF descriptor")?;
    let (start, bytes) = sound.context("Missing AIFF audio")?;
    let count = frames * format.channels;
    ensure!(
        count > 0 && (count * width) as u64 <= bytes,
        "Empty or truncated AIFF audio"
    );
    stream.seek(SeekFrom::Start(start))?;
    let mut output = format.allocate(frames)?;
    let mut buffer = vec![0; width * 8192];
    while output.len() < count {
        progress.step(output.len(), count)?;
        let len = ((count - output.len()) * width).min(buffer.len());
        stream.read_exact(&mut buffer[..len])?;
        for sample in buffer[..len].chunks_exact(width) {
            let mut bytes = [0u8; 4];
            bytes[..width].copy_from_slice(sample);
            if little {
                bytes[..width].reverse();
            }
            output.push(if float {
                f32::from_be_bytes(bytes)
            } else {
                i32::from_be_bytes(bytes) as f32 / 2_147_483_648.
            });
        }
    }
    let codec = if float {
        "AIFF float".into()
    } else {
        format!("AIFF PCM {}-bit", width * 8)
    };
    Ok((Clip::new(format, output, progress)?, codec))
}
