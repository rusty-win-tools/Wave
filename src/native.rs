use crate::{
    codec::{Encoding, Export},
    jobs::Progress,
};
use anyhow::{Context, Result, bail, ensure};
use std::path::Path;
use windows::{
    Win32::{Media::MediaFoundation::*, System::Com::*},
    core::{HSTRING, Interface},
};

pub fn apartment<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let _guard = Guard;
    work()
}

fn encoder(spec: Export) -> Result<IMFMediaType> {
    let codec = match spec.encoding {
        Encoding::M4a => MFAudioFormat_AAC,
        Encoding::Mp3 => MFAudioFormat_MP3,
        _ => bail!("Expected a compressed format"),
    };
    unsafe {
        let types =
            MFTranscodeGetAudioOutputAvailableTypes(&codec, MFT_ENUM_FLAG_ALL.0 as u32, None)?;
        for i in 0..types.GetElementCount()? {
            let media: IMFMediaType = types.GetElement(i)?.cast()?;
            if media.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).ok() == Some(spec.format.rate)
                && media.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).ok()
                    == Some(spec.format.channels as u32)
                && media.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND).ok() == Some(spec.kbps * 125)
            {
                return Ok(media);
            }
        }
    }
    bail!(
        "Windows has no {} encoder for {} at {} kb/s. Try 44,100 Hz stereo or a lossless format.",
        spec.encoding.name(),
        spec.format.describe(),
        spec.kbps
    )
}

fn packet(data: &[f32], start: usize, spec: Export) -> Result<IMFSample> {
    let size = data.len() * 2;
    let ticks = |frame: usize| (frame * 10_000_000 / spec.format.rate as usize) as i64;
    unsafe {
        let buffer = MFCreateMemoryBuffer(size as u32)?;
        let mut address = std::ptr::null_mut();
        buffer.Lock(&mut address, None, None)?;
        if address.is_null() {
            buffer.Unlock()?;
            bail!("The Windows encoder returned no working buffer");
        }
        // The locked buffer has exactly two bytes per input sample. No
        // fallible operations occur between Lock and Unlock.
        let bytes = std::slice::from_raw_parts_mut(address, size);
        for (dst, value) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(data) {
            let pcm = (value * 32768.).round() as i16;
            dst.copy_from_slice(&pcm.to_le_bytes());
        }
        buffer.Unlock()?;
        buffer.SetCurrentLength(size as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(ticks(start))?;
        sample
            .SetSampleDuration(ticks(start + data.len() / spec.format.channels) - ticks(start))?;
        Ok(sample)
    }
}

pub fn encode(path: &Path, data: &[f32], spec: Export, progress: &Progress) -> Result<()> {
    struct Foundation;
    impl Drop for Foundation {
        fn drop(&mut self) {
            unsafe {
                let _ = MFShutdown();
            }
        }
    }
    apartment(|| unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_FULL).context("Windows Media Foundation is unavailable")?;
        let _runtime = Foundation;
        let output = encoder(spec)?;
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path), None, None)
            .context("Windows could not open the output container")?;
        let stream = writer.AddStream(&output)?;
        let pcm = MFCreateMediaType()?;
        let channels = spec.format.channels as u32;
        pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        pcm.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
        pcm.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, spec.format.rate)?;
        pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, channels * 2)?;
        pcm.SetUINT32(
            &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
            channels * 2 * spec.format.rate,
        )?;
        writer.SetInputMediaType(stream, &pcm, None)?;
        writer.BeginWriting()?;
        for (index, chunk) in data.chunks(4096 * spec.format.channels).enumerate() {
            let start = index * 4096;
            progress.step(start * spec.format.channels, data.len())?;
            writer.WriteSample(stream, &packet(chunk, start, spec)?)?;
        }
        writer
            .Finalize()
            .context("Windows could not finalize the compressed audio")?;
        Ok(())
    })?;
    ensure!(
        path.metadata()?.len() > 0,
        "The encoder produced no audio. Try WAV for a short selection."
    );
    Ok(())
}
