use crate::{
    audio::{Clip, Format},
    dsp,
    jobs::Progress,
    native,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::File,
    io::{BufWriter, ErrorKind, Seek, Write},
    ops::Range,
    path::{Component, Path, PathBuf, Prefix},
};
use symphonia::{
    core::{
        audio::SampleBuffer,
        codecs::DecoderOptions,
        errors::Error,
        formats::FormatOptions,
        io::{MediaSource, MediaSourceStream},
        meta::{Limit, MetadataOptions},
        probe::Hint,
    },
    default::{get_codecs, get_probe},
};
use windows::{Win32::Storage::FileSystem::GetDriveTypeW, core::HSTRING};

mod aiff;

pub const INPUTS: &[&str] = &[
    "wav", "wave", "aif", "aiff", "aifc", "flac", "mp3", "mp2", "mp1", "ogg", "oga", "aac", "adts",
    "m4a", "mp4", "caf", "mka",
];

fn local(path: &Path) -> Result<()> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        bail!("Choose an absolute path on a local drive");
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        bail!("Choose a local path, not a network or device path");
    };
    let root = HSTRING::from(format!("{}:\\", char::from(letter)));
    let kind = unsafe { GetDriveTypeW(&root) };
    ensure!(
        path.is_absolute() && matches!(kind, 2 | 3 | 5 | 6),
        "Choose a file on a local drive"
    );
    Ok(())
}

fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}

pub fn open(path: &Path, progress: &Progress) -> Result<(Clip, String)> {
    progress.begin("Opening local audio")?;
    let ext = extension(path);
    ensure!(
        INPUTS.contains(&ext.as_str()),
        "Choose one supported audio file, such as WAV, FLAC, MP3 or M4A."
    );
    local(path)?;
    local(
        &path
            .canonicalize()
            .with_context(|| format!("Cannot find {}", path.display()))?,
    )?;
    ensure!(path.is_file(), "Choose an audio file, not a directory");
    let file = File::open(path).context("Cannot read this file. Check permissions.")?;
    decode(Box::new(file), &ext, progress)
}

fn decode(source: Box<dyn MediaSource>, ext: &str, progress: &Progress) -> Result<(Clip, String)> {
    progress.begin("Decoding audio")?;
    if matches!(ext, "aif" | "aiff" | "aifc") {
        return aiff::decode(source, progress);
    }
    let mut hint = Hint::new();
    hint.with_extension(ext);
    let options = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let metadata = MetadataOptions {
        limit_metadata_bytes: Limit::Maximum(1024 * 1024),
        limit_visual_bytes: Limit::Maximum(4 * 1024 * 1024),
    };
    let stream = MediaSourceStream::new(source, Default::default());
    let mut reader = get_probe()
        .format(&hint, stream, &options, &metadata)
        .context("Unrecognized or damaged audio container")?
        .format;
    let (track, descriptor) = reader
        .tracks()
        .iter()
        .find_map(|track| {
            get_codecs()
                .get_codec(track.codec_params.codec)
                .map(|c| (track, c))
        })
        .context("No supported audio track. Try unprotected mono or stereo PCM WAV.")?;
    let mut decoder = get_codecs()
        .make(&track.codec_params, &DecoderOptions { verify: true })
        .context("Unsupported encoding in this file")?;
    let track_id = track.id;
    let expected = track.codec_params.n_frames.filter(|n| *n > 0);
    let name = descriptor.short_name.to_ascii_uppercase();
    let mut output = Vec::new();
    let mut format = None;
    let mut buffer: Option<SampleBuffer<f32>> = None;
    loop {
        let packet = match reader.next_packet() {
            Ok(packet) => packet,
            Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e).context("Cannot read the next audio packet"),
        };
        if packet.track_id() != track_id {
            ensure!(!progress.cancelled(), "Cancelled");
            continue;
        }
        let block = decoder
            .decode(&packet)
            .context("Could not decode an audio packet")?;
        let spec = *block.spec();
        let current = Format {
            rate: spec.rate,
            channels: spec.channels.count(),
        };
        ensure!(
            *format.get_or_insert(current) == current,
            "The audio format changes mid-stream"
        );
        let count = block.frames() * current.channels;
        current.check(output.len() + count)?;
        progress.step(
            output.len() / current.channels,
            expected.unwrap_or_default() as usize,
        )?;
        if count == 0 {
            continue;
        }
        if buffer.as_ref().is_none_or(|s| s.capacity() < count) {
            buffer = Some(SampleBuffer::new(block.frames() as u64, spec));
        }
        let buffer = buffer.as_mut().unwrap();
        buffer.copy_interleaved_ref(block);
        output
            .try_reserve(count)
            .context("Not enough memory for decoded audio")?;
        output.extend_from_slice(buffer.samples());
    }
    ensure!(
        decoder.finalize().verify_ok != Some(false),
        "Audio verification failed. The source may be corrupt."
    );
    let format = format.context("This file contains no audio")?;
    ensure!(!output.is_empty(), "The audio track is empty");
    if matches!(ext, "wav" | "wave" | "flac")
        && let Some(frames) = expected
    {
        ensure!(
            (output.len() / format.channels) as u64 >= frames,
            "The source ended before the declared audio length"
        );
    }
    Ok((Clip::new(format, output, progress)?, name))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Encoding {
    #[default]
    Wav16,
    Wav24,
    WavFloat,
    Flac16,
    Flac24,
    Aiff16,
    Aiff24,
    Mp3,
    M4a,
}

impl Encoding {
    pub const ALL: [Self; 9] = [
        Self::Wav16,
        Self::Wav24,
        Self::WavFloat,
        Self::Flac16,
        Self::Flac24,
        Self::Aiff16,
        Self::Aiff24,
        Self::Mp3,
        Self::M4a,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Wav16 => "WAV · PCM 16-bit",
            Self::Wav24 => "WAV · PCM 24-bit",
            Self::WavFloat => "WAV · Float 32-bit",
            Self::Flac16 => "FLAC · 16-bit",
            Self::Flac24 => "FLAC · 24-bit",
            Self::Aiff16 => "AIFF · PCM 16-bit",
            Self::Aiff24 => "AIFF · PCM 24-bit",
            Self::Mp3 => "MP3",
            Self::M4a => "M4A · AAC",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Wav16 | Self::Wav24 | Self::WavFloat => "wav",
            Self::Flac16 | Self::Flac24 => "flac",
            Self::Aiff16 | Self::Aiff24 => "aiff",
            Self::Mp3 => "mp3",
            Self::M4a => "m4a",
        }
    }

    pub fn lossy(self) -> bool {
        matches!(self, Self::M4a | Self::Mp3)
    }

    pub fn supports(self, rate: u32) -> bool {
        match self {
            Self::Mp3 | Self::M4a => matches!(rate, 44_100 | 48_000),
            Self::Flac16 | Self::Flac24 => (8000..=96_000).contains(&rate),
            _ => (8000..=192_000).contains(&rate),
        }
    }

    fn bits(self) -> u16 {
        match self {
            Self::WavFloat => 32,
            Self::Wav24 | Self::Flac24 | Self::Aiff24 => 24,
            _ => 16,
        }
    }

    pub fn destination(self, mut path: PathBuf) -> Result<PathBuf> {
        let ext = self.extension();
        if path.extension().is_none() {
            path.set_extension(ext);
        }
        ensure!(
            extension(&path) == ext,
            "Use the .{ext} extension for {}",
            self.name()
        );
        Ok(path)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Export {
    pub encoding: Encoding,
    pub format: Format,
    pub dither: bool,
    pub kbps: u32,
}

impl Export {
    pub fn new(format: Format) -> Self {
        Self {
            encoding: Encoding::Wav24,
            format,
            dither: false,
            kbps: 128,
        }
    }

    pub fn bitrates(channels: usize) -> [u32; 2] {
        if channels == 1 { [96, 128] } else { [128, 192] }
    }
}

pub struct Report {
    pub bytes: u64,
    pub frames: usize,
    pub clipped: usize,
}

pub fn save(
    path: &Path,
    clip: &Clip,
    span: Range<usize>,
    spec: Export,
    progress: &Progress,
) -> Result<Report> {
    progress.begin("Preparing export")?;
    ensure!(
        !span.is_empty() && span.end <= clip.frames(),
        "Select some audio to export"
    );
    ensure!(
        extension(path) == spec.encoding.extension(),
        "File extension does not match the output format"
    );
    ensure!(
        spec.encoding.supports(spec.format.rate),
        "Choose a supported output sample rate"
    );
    ensure!(
        !spec.encoding.lossy() || Export::bitrates(spec.format.channels).contains(&spec.kbps),
        "Choose a supported output bitrate"
    );
    let folder = path.parent().context("Choose a destination folder")?;
    local(folder)?;
    local(&folder.canonicalize()?)?;
    ensure!(
        !path.try_exists()?,
        "This file already exists. Choose a new name; Wave never replaces files."
    );
    let audio = dsp::convert(clip.samples(span), clip.format, spec.format, progress)?;
    progress.begin("Encoding output")?;
    let pending = tempfile::Builder::new()
        .prefix(".wave-")
        .suffix(&format!(".{}", spec.encoding.extension()))
        .tempfile_in(folder)
        .context("Cannot write to this folder")?
        .into_temp_path();
    if spec.encoding.lossy() {
        native::encode(&pending, &audio, spec, progress)
            .context("Windows encoding failed. Try a different bitrate, WAV or FLAC.")?;
    } else {
        let file = File::options().write(true).truncate(true).open(&pending)?;
        let mut writer = BufWriter::with_capacity(128 * 1024, file);
        encode_lossless(&mut writer, &audio, spec, progress)?;
        writer.flush()?;
        writer.get_ref().sync_all()?;
    }
    let report = Report {
        bytes: pending.metadata()?.len(),
        frames: audio.len() / spec.format.channels,
        clipped: if spec.encoding == Encoding::WavFloat {
            0
        } else {
            audio.iter().filter(|v| v.abs() > 1.).count()
        },
    };
    progress.step(1, 1)?;
    pending
        .persist_noclobber(path)
        .map_err(|e| e.error)
        .context("Could not finish export. Check the name, free space and folder permissions.")?;
    Ok(report)
}

struct Quantizer {
    scale: f64,
    seed: u32,
    dither: bool,
}

impl Quantizer {
    fn new(spec: Export) -> Self {
        Self {
            scale: (1u32 << (spec.encoding.bits() - 1)) as f64,
            seed: 0x89b52d31,
            dither: spec.dither,
        }
    }

    fn random(&mut self) -> f64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        self.seed as f64 / u32::MAX as f64
    }

    fn sample(&mut self, value: f32) -> i32 {
        let noise = if self.dither {
            self.random() - self.random()
        } else {
            0.
        };
        (value as f64 * self.scale + noise)
            .round()
            .clamp(-self.scale, self.scale - 1.) as i32
    }
}

fn encode_lossless(
    out: &mut (impl Write + Seek),
    samples: &[f32],
    spec: Export,
    progress: &Progress,
) -> Result<()> {
    if matches!(spec.encoding, Encoding::Flac16 | Encoding::Flac24) {
        return flac(out, samples, spec, progress);
    }
    let bits = spec.encoding.bits();
    let bytes = bits / 8;
    let size = samples.len() as u32 * u32::from(bytes);
    let pad = size % 2;
    let channels = spec.format.channels as u16;
    let frames = samples.len() as u32 / u32::from(channels);
    let rate = spec.format.rate;
    let float = spec.encoding == Encoding::WavFloat;
    let aiff = matches!(spec.encoding, Encoding::Aiff16 | Encoding::Aiff24);
    if aiff {
        out.write_all(b"FORM")?;
        out.write_all(&(46 + size + pad).to_be_bytes())?;
        out.write_all(b"AIFFCOMM\0\0\0\x12")?;
        out.write_all(&channels.to_be_bytes())?;
        out.write_all(&frames.to_be_bytes())?;
        out.write_all(&bits.to_be_bytes())?;
        // AIFF stores its sample rate as a big-endian 80-bit extended float.
        let exponent = rate.ilog2();
        out.write_all(&(0x3fff + exponent as u16).to_be_bytes())?;
        out.write_all(&((rate as u64) << (63 - exponent)).to_be_bytes())?;
        out.write_all(b"SSND")?;
        out.write_all(&(size + 8).to_be_bytes())?;
        out.write_all(&[0; 8])?;
    } else {
        let align = channels * bytes;
        out.write_all(b"RIFF")?;
        out.write_all(&(36 + size + pad + if float { 14 } else { 0 }).to_le_bytes())?;
        out.write_all(b"WAVEfmt ")?;
        out.write_all(&(if float { 18u32 } else { 16u32 }).to_le_bytes())?;
        out.write_all(&(if float { 3u16 } else { 1u16 }).to_le_bytes())?;
        out.write_all(&channels.to_le_bytes())?;
        out.write_all(&rate.to_le_bytes())?;
        out.write_all(&(rate * u32::from(align)).to_le_bytes())?;
        out.write_all(&align.to_le_bytes())?;
        out.write_all(&bits.to_le_bytes())?;
        if float {
            out.write_all(b"\0\0fact\x04\0\0\0")?;
            out.write_all(&frames.to_le_bytes())?;
        }
        out.write_all(b"data")?;
        out.write_all(&size.to_le_bytes())?;
    }
    let mut q = Quantizer::new(spec);
    for (i, &sample) in samples.iter().enumerate() {
        if i.is_multiple_of(8192) {
            progress.step(i, samples.len())?;
        }
        if float {
            out.write_all(&sample.to_le_bytes())?;
        } else if aiff {
            out.write_all(&q.sample(sample).to_be_bytes()[4 - bytes as usize..])?;
        } else {
            out.write_all(&q.sample(sample).to_le_bytes()[..bytes as usize])?;
        }
    }
    if pad != 0 {
        out.write_all(&[0])?;
    }
    Ok(())
}

fn flac(
    out: &mut (impl Write + Seek),
    samples: &[f32],
    spec: Export,
    progress: &Progress,
) -> Result<()> {
    use flacenc::{
        bitsink::ByteSink,
        component::{BitRepr, Stream, StreamInfo},
        config::Encoder,
        encode_fixed_size_frame,
        error::Verify,
        source::{Fill, FrameBuf},
    };
    use md5::{Digest, Md5};
    const BLOCK: usize = 4096;
    let bits = spec.encoding.bits() as usize;
    let channels = spec.format.channels;
    let mut q = Quantizer::new(spec);
    let mut info = StreamInfo::new(spec.format.rate as usize, channels, bits)?;
    let config = Encoder::default().into_verified().map_err(|(_, e)| e)?;
    // The predictor's partition search requires a full minimum block.
    // FLAC permits verbatim coding for a shorter, unpadded final block.
    let mut short = Encoder::default();
    short.subframe_coding.use_fixed = false;
    short.subframe_coding.use_lpc = false;
    let short = short.into_verified().map_err(|(_, e)| e)?;
    let mut buffer = FrameBuf::with_size(channels, BLOCK)?;
    let mut digest = Md5::new();
    let mut block = Vec::with_capacity(BLOCK * channels);
    let mut sink = ByteSink::new();
    // Write frames directly to disk. Backfill the 42-byte STREAMINFO header
    // once sizes and the PCM digest are known.
    out.write_all(&[0; 42])?;
    for (index, chunk) in samples.chunks(BLOCK * channels).enumerate() {
        progress.step(index * BLOCK * channels, samples.len())?;
        block.clear();
        block.extend(chunk.iter().map(|&sample| q.sample(sample)));
        // STREAMINFO covers the actual PCM, without padding the final block.
        for sample in &block {
            digest.update(&sample.to_le_bytes()[..bits / 8]);
        }
        buffer.resize(block.len() / channels);
        buffer
            .fill_interleaved(&block)
            .map_err(|e| anyhow::anyhow!("FLAC input: {e}"))?;
        let encoder = if buffer.size() < flacenc::constant::MIN_BLOCK_SIZE {
            &short
        } else {
            &config
        };
        let frame = encode_fixed_size_frame(encoder, &buffer, index, &info)
            .map_err(|e| anyhow::anyhow!("FLAC encoding: {e:?}"))?;
        info.update_frame_info(&frame);
        sink.clear();
        frame.write(&mut sink)?;
        out.write_all(sink.as_slice())?;
    }
    info.set_block_sizes(BLOCK, BLOCK)?;
    info.set_md5_digest(&digest.finalize().into());
    sink.clear();
    Stream::with_stream_info(info).write(&mut sink)?;
    out.rewind()?;
    out.write_all(sink.as_slice())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{f32::consts::TAU, io::Cursor};

    const STEREO: Format = Format {
        rate: 48_000,
        channels: 2,
    };

    fn fixture(frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let t = i as f32 * TAU / STEREO.rate as f32;
                [0.55 * (440. * t).sin(), 0.25 * (880. * t).cos()]
            })
            .collect()
    }

    fn filename(encoding: Encoding) -> Result<tempfile::TempPath> {
        let path = tempfile::Builder::new()
            .prefix("wave-fixture-")
            .suffix(&format!(".{}", encoding.extension()))
            .tempfile_in(".")?
            .into_temp_path();
        std::fs::remove_file(&path)?;
        Ok(path)
    }

    #[test]
    fn round_trip_lossless_formats_including_odd_length_and_short_flac_tail() -> Result<()> {
        let p = Progress::default();
        for encoding in Encoding::ALL.into_iter().filter(|e| !e.lossy()) {
            for channels in [1, 2] {
                let format = Format { channels, ..STEREO };
                let audio = fixture(4097);
                let samples = &audio[..4097 * channels];
                let mut writer = Cursor::new(Vec::new());
                let spec = Export {
                    encoding,
                    ..Export::new(format)
                };
                encode_lossless(&mut writer, samples, spec, &p)?;
                let bytes = writer.into_inner();
                let magic: &[u8] = match encoding.extension() {
                    "aiff" => b"FORM",
                    "flac" => b"fLaC",
                    _ => b"RIFF",
                };
                assert_eq!(&bytes[..4], magic);
                let (clip, _) = decode(Box::new(Cursor::new(bytes)), encoding.extension(), &p)
                    .with_context(|| format!("Reopening {encoding:?} with {channels} channels"))?;
                assert_eq!(clip.format, format);
                assert_eq!(clip.frames(), 4097, "{encoding:?}");
                let tolerance = if encoding.bits() == 16 {
                    0.000016
                } else {
                    0.0000001
                };
                assert!(
                    samples
                        .iter()
                        .zip(clip.samples(0..4097))
                        .all(|(a, b)| (a - b).abs() < tolerance),
                    "{encoding:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn very_short_flac_selections_survive_without_padding() -> Result<()> {
        let p = Progress::default();
        let spec = Export {
            encoding: Encoding::Flac24,
            ..Export::new(STEREO)
        };
        for count in [1, 2, 3, 7, 16, 31, 64, 8195] {
            let mut bytes = Cursor::new(Vec::new());
            let audio = fixture(count);
            encode_lossless(&mut bytes, &audio, spec, &p)?;
            bytes.rewind()?;
            let (clip, _) = decode(Box::new(bytes), "flac", &p)?;
            assert_eq!(clip.frames(), count);
        }
        Ok(())
    }

    #[test]
    fn selection_export_converts_rate_channels_and_never_overwrites() -> Result<()> {
        let p = Progress::default();
        let clip = Clip::new(STEREO, [1.75, 1.25].repeat(4800), &p)?;
        let format = Format {
            rate: 16_000,
            channels: 1,
        };
        let encoding = Encoding::WavFloat;
        let spec = Export {
            encoding,
            ..Export::new(format)
        };
        let path = filename(encoding)?;
        let report = save(&path, &clip, 600..3600, spec, &p)?;
        assert_eq!(report.frames, 1000);
        assert_eq!(report.clipped, 0);
        let (decoded, _) = open(&path, &p)?;
        assert_eq!(decoded.format, format);
        assert_eq!(decoded.frames(), 1000);
        assert!((decoded.peak() - 1.5).abs() < 0.0001);
        let original = std::fs::read(&path)?;
        assert!(save(&path, &clip, 0..4800, spec, &p).is_err());
        assert_eq!(original, std::fs::read(&path)?);
        assert!(Encoding::Flac24.destination(path.to_path_buf()).is_err());
        Ok(())
    }

    #[test]
    fn invalid_and_cancelled_inputs_leave_no_partial_output() -> Result<()> {
        let p = Progress::default();
        assert!(decode(Box::new(Cursor::new(b"not audio".to_vec())), "mp3", &p).is_err());
        let clip = Clip::new(STEREO, fixture(400), &p)?;
        let spec = Export::new(STEREO);
        let mut writer = Cursor::new(Vec::new());
        encode_lossless(&mut writer, clip.samples(0..400), spec, &p)?;
        let mut truncated = writer.into_inner();
        truncated.truncate(160);
        assert!(decode(Box::new(Cursor::new(truncated)), "wav", &p).is_err());
        let path = filename(spec.encoding)?;
        p.cancel();
        assert!(save(&path, &clip, 0..400, spec, &p).is_err());
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn windows_encoders_produce_decodable_mp3_and_m4a_without_playback() -> Result<()> {
        let p = Progress::default();
        let clip = Clip::new(STEREO, fixture(48_000), &p)?;
        for encoding in [Encoding::Mp3, Encoding::M4a] {
            for (channels, rate, kbps) in [
                (2, 48_000, 192),
                (1, 44_100, 128),
                (1, 48_000, 96),
                (2, 44_100, 128),
            ] {
                let format = Format { channels, rate };
                let spec = Export {
                    encoding,
                    format,
                    kbps,
                    dither: false,
                };
                let path = filename(encoding)?;
                save(&path, &clip, 0..clip.frames(), spec, &p)
                    .with_context(|| format!("Encoding {spec:?}"))?;
                let (decoded, _) = open(&path, &p).with_context(|| format!("Decoding {spec:?}"))?;
                assert_eq!(decoded.format, format);
                assert!(decoded.frames().abs_diff(rate as usize) < 4096);
                assert!(decoded.levels[0].rms > 0.1);
            }
        }
        Ok(())
    }
}
