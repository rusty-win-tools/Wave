<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Wave: Edit waveforms, remove noise and convert audio"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Wave</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Wave/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Wave/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Wave/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Wave/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>

Edit waveforms, remove noise and convert audio.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Wave/releases/latest/download/Wave-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Wave/releases/latest/download/Wave-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Wave/releases/latest/download/Wave-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Wave/releases/latest/download/Wave-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Wave** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Wave.exe`. Keep `rusty-wave-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Wave.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Wave-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Wave/releases/latest/download/SHA256SUMS.txt) from the same release.

## Using Wave

1. Choose **Open audio** (`Ctrl+O`), drop one local file, or send one file from Rusty Hub or a workset. Wave opens one timeline at a time. It does not start playback automatically.
2. Drag across the waveform. Press **Space** to listen, then use **Editor**, **Noise removal** or **Effects**. The same cursor and selection follow you between pages.
3. Choose **Convert & export** (`Ctrl+E`), check the range and output settings, then **Save new file** (`Ctrl+S`). Choose a new name. Wave never edits the source or replaces an existing file.

### Supported inputs

Open unprotected **mono or stereo** audio at **8,000–192,000 Hz** from a local drive:

- WAV (`.wav`, `.wave`), including PCM and IEEE float; FLAC (`.flac`).
- AIFF / AIFF-C (`.aif`, `.aiff`, `.aifc`) with signed 8/16/24/32-bit PCM or AIFF-C 32-bit float.
- MPEG audio (`.mp3`, `.mp2`, `.mp1`), Ogg Vorbis (`.ogg`, `.oga`) and AAC-LC in ADTS (`.aac`, `.adts`).
- Supported audio tracks in M4A / MP4, including AAC-LC and Apple Lossless, and compatible CAF or Matroska audio (`.caf`, `.mka`).

Wave uses Rust decoders (Symphonia and a PCM AIFF reader) and edits interleaved 32-bit floating-point samples. The extension identifies the container, not necessarily its codec. Wave takes the first recognized audio track, not video, titles or artwork. It does not support Opus, WMA, DRM, playlists, network streams, multichannel mixes or changes of format within a track.

### Navigate and listen

- Click to position the cursor. Drag the **time ruler** to scrub in short bursts. **Space** plays or pauses. **Stop** returns to the selection start, or zero. **Loop** repeats the selection or the whole clip. Playback resumes at the cursor if it lies inside the range.
- Wheel over the waveform to zoom around the pointer. Use **+**, **−**, **Fit** (`0`), **Selection** or **1:1** (one frame per screen point). Drag the overview strip or use **Shift+wheel** to pan. **Follow** scrolls during playback. On wider layouts **× Y** magnifies the display only.
- Each lane shows signed minima and maxima; zoom in to see individual samples. The colored playhead is shared across channels. Red marks indicate peaks above full scale.
- **Monitor** controls listening level, not the exported audio. The meters show playback peaks. Wave uses shared-mode WASAPI on the default Windows output. If playback fails, check that output in Windows Sound settings; editing and export do not require a speaker or microphone.

### Select and edit precisely

- Drag either way to select, drag an edge to adjust, or **Shift+click** to extend. Double-click or press **Ctrl+A** to select all. **Esc** deselects. **Left/Right** moves by one frame; **Home/End** goes to either end. Hold **Shift** to extend instead.
- Set **Cursor**, **Start** and **End** by dragging a number or clicking and typing. Switch between frames and seconds. A frame is one sample per channel. Start is included and End is excluded: frames 100–150 select exactly 50 frames.
- **Cut** (`Ctrl+X`), **Copy** (`Ctrl+C`) and **Paste** (`Ctrl+V`) use Wave’s in-memory audio clipboard. Paste replaces a selection or inserts at the cursor. To combine two recordings, copy from the first, open the second and paste. Wave matches the destination rate and layout automatically.
- **Delete** closes the gap. **Trim** (`Ctrl+T`) keeps only the selection. **Silence** mutes it without changing the duration. **Insert silence** adds time at the cursor. If all audio is deleted, paste, insert silence or undo.
- Undo with **Ctrl+Z**, redo with **Ctrl+Y** or **Ctrl+Shift+Z**, or choose a revision under **History**. Making a new edit discards later redo steps.

### Reduce background noise

1. Select a section containing just hiss, fan noise or room tone, ideally half a second or more. On **Noise removal**, choose **Learn from selection**. Wave measures a noise print for each channel and clears the selection so the next edit targets the whole clip. Select another region to clean just that part.
2. Without a print, **Automatic** estimates noise from the quietest non-silent windows of the target. A print is more reliable when quiet speech or music could be mistaken for noise. Opening a new file or changing the timeline format clears the print.
3. **Reduction** limits attenuation in dB. **Sensitivity** raises or lowers the estimated noise threshold. **Frequency smoothing** groups adjacent frequency bins. Try 12–18 dB reduction, preview, and lower sensitivity if speech sounds watery.
4. Choose **Preview** to listen without editing. **Apply** commits one undoable change. Wave subtracts estimated noise power in overlapping Hann-windowed FFTs and smooths the gains over time and frequency. It works best for steady noise, not separating speakers or removing arbitrary sounds.

### Effects and levels

Effects and noise removal target the **selection**, or the **whole clip** if nothing is selected. Preview renders the chosen range and plays up to eight seconds, starting at the cursor if it is inside the range. Fade-out previews default to the end. Preview does not create a history entry.

- Adjust gain or peak-normalize both channels together. The **Peak** and **RMS** readings are for the whole clip in dBFS, not loudness in LUFS. Float edits can exceed 0 dBFS. Normalize below zero before integer or lossy export to avoid clipping.
- Select the intended fade duration, then apply a linear or equal-power fade in or out. The linked compressor has threshold, ratio and make-up gain controls, a 5 ms attack and a 120 ms release.
- Use the high-pass filter for low rumble and the narrow notch for 50/60 Hz mains hum or its harmonics. Other choices remove DC offset, reverse, silence, invert polarity or swap stereo channels.

### Convert and export

Choose **Whole clip** or **Selection**, then a format, sample rate and mono/stereo layout. **Save new file** renders a copy. **Convert timeline** instead applies only the chosen rate and layout to the entire in-memory clip as an undoable edit. Rate conversion uses a band-limited, Blackman-windowed sinc filter. Mono averages left and right; stereo duplicates a mono channel.

- **WAV** (`.wav`): signed 16/24-bit PCM or 32-bit IEEE float. Float WAV preserves levels above full scale.
- **AIFF** (`.aiff`): big-endian 16/24-bit PCM. WAV and AIFF support rates up to 192 kHz.
- **FLAC** (`.flac`): lossless 16/24-bit compression up to 96 kHz. For integer formats, optional **TPDF dither** adds low-level triangular noise before quantization.
- **MP3** (`.mp3`) and **M4A / AAC** (`.m4a`): Windows Media Foundation encodes 16-bit PCM at 44.1 or 48 kHz. Choose 96/128 kb/s mono or 128/192 kb/s stereo. These formats are lossy and can add encoder delay or padding. Use WAV or FLAC for exact loop lengths.

The file extension must match the selected encoder. Export writes beside the destination and publishes the new file only after encoding succeeds. **Show in folder** locates the result. Source metadata, artwork, video and edit history are not exported. Windows N editions may need the Media Feature Pack. If a Windows encoder is unavailable, choose a lossless output. No external converter or web service is used.

### Limits and recovery

Wave is a single-clip editor, not a multitrack recorder. Each decoded or converted clip is limited to **512 MiB** of float samples (about 23 minutes of 48 kHz stereo or 2 hours 20 minutes of 16 kHz mono). The waveform cache, clipboard, edit buffers and history require additional RAM. Up to 32 undo steps are retained within a 1 GiB sample budget including the current clip.

Decoding, edits, previews and export run on workers. **Cancel** stops pending work without committing an edit. If opening a file fails, the previous timeline stays available. Edits, noise prints and the audio clipboard are not saved between sessions. Export the whole clip before closing or replacing it; a selection-only export does not mark the full timeline as saved.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

To reuse inputs, drop them into the app first. **Attach last drop** adds up to
64 local paths to a draft. Saving records the paths in plain text, not the files
or unsaved changes. Review the list and use **Open inputs in this view** to send
it through the normal drop handler. Existing format and item limits still apply.
Removing a workset never removes source files.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Wave.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyWave.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Wave.exe` in the build output. Keep `rusty-wave-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Build

Use stable Rust with the MSVC toolchain, Visual Studio C++ build tools and the Windows SDK. Run `cargo test --locked` and `cargo clippy --locked --all-targets -- -D warnings`.

For a native WinUI build, run `.\release.ps1 -Architecture x64` or `.\release.ps1 -Architecture arm64` with the corresponding Rust target and MSVC libraries installed. Run tests on the target architecture when cross-compiling.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
