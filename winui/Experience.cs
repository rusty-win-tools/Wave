using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed record Receipt(string Path, string Format, long Bytes, int Frames, int Clipped);
    private sealed record ClipState(string Source, string Codec, int Rate, int Channels, int Frames, int Overs,
        string[] Levels, int Cursor, int Start, int End, bool Saved, string[] History, int Index,
        string? Clipboard, string? Noise, Receipt? LastExport, ulong Revision);
    private sealed record WaveReply(ClipState? Clip, string Message, bool Warning, bool Playing);
    private static readonly string[] InputTypes =
        [".wav", ".wave", ".aif", ".aiff", ".aifc", ".flac", ".mp3", ".mp2", ".mp1", ".ogg", ".oga", ".aac", ".adts", ".m4a", ".mp4", ".caf", ".mka"];
    private readonly StackPanel _studio = new() { Spacing = 12 };
    private readonly ContentControl _controls = new() { HorizontalContentAlignment = HorizontalAlignment.Stretch };
    private readonly StackPanel _work = new() { Spacing = 8, Visibility = Visibility.Collapsed };
    private readonly ProgressBar _progress = new() { Maximum = 1 };
    private readonly TextBlock _stage = Caption("");
    private readonly StackPanel _editor = new() { Spacing = 12 };
    private readonly ContentControl _toolbox = new() { HorizontalContentAlignment = HorizontalAlignment.Stretch, VerticalAlignment = VerticalAlignment.Top };
    private readonly ContentControl _openCommand = new() { Visibility = Visibility.Collapsed };
    private readonly StackPanel _history = new() { Spacing = 8 };
    private readonly TextBlock _file = Heading("");
    private readonly TextBlock _format = Note("");
    private readonly StackPanel _levels = new() { Spacing = 4 };
    private readonly TextBlock _changeNotice = Note("Unsaved changes · Export the whole clip before closing.");
    private readonly TextBlock _editRange = Note(""), _effectRange = Note(""), _noiseRange = Note("");
    private readonly TextBlock _clipboard = Note("");
    private readonly TextBlock _print = Note("");
    private readonly ContentControl _selectedCommands = new() { HorizontalContentAlignment = HorizontalAlignment.Stretch };
    private readonly ContentControl _trimSelection = new();
    private readonly ContentControl _pasteSelection = new();
    private readonly ContentControl _learnPrint = new();
    private readonly ContentControl _applyEffect = new() { HorizontalContentAlignment = HorizontalAlignment.Stretch };
    private readonly ContentControl _applyNoise = new() { HorizontalContentAlignment = HorizontalAlignment.Stretch };
    private readonly TextBlock _effectHint = Note("");
    private readonly ComboBox _effectType = Choice("Effect", "Gain", "Peak normalize", "Fade in", "Fade out", "Compressor",
        "High-pass filter", "Hum notch", "Remove DC offset", "Reverse", "Silence", "Invert polarity", "Swap stereo channels", "Low rumble cut");
    private readonly TextBlock _clock = RustyUi.Cell("", numeric: true);
    private readonly TextBlock _playPeak = RustyUi.Cell("", numeric: true, muted: true);
    private readonly Slider _monitor = new() { Minimum = -60, Maximum = 0, Value = -12, StepFrequency = .1 };
    private readonly CheckBox _loop = new() { Content = "Loop" };
    private readonly CheckBox _usePrint = new() { Content = "Use learned noise print" };
    private readonly DispatcherTimer _timer = new() { Interval = TimeSpan.FromMilliseconds(40) };
    private readonly ProgressBar[] _channelBars = [new() { Maximum = 1 }, new() { Maximum = 1 }];
    private readonly Grid _playMeters = new() { Visibility = Visibility.Collapsed };
    private readonly StackPanel _lastSaved = new() { Spacing = 6 };
    private readonly TextBox _outputName = new() { Header = "New name (without extension)" };
    private readonly TextBlock _renderName = Note("");
    private string _suggestedName = "";
    private readonly CheckBox _selectionOnly = new() { Content = "Export selection only" };
    private readonly NumberBox _rate = Number("Sample rate (Hz)", 48000, 8000, 192000);
    private readonly ComboBox _commonRates = new() { Header = "Presets", PlaceholderText = "Custom rate", HorizontalAlignment = HorizontalAlignment.Stretch };
    private readonly ComboBox _layout = Choice("Channels", "Mono", "Stereo");
    private readonly ComboBox _encoding = Choice("Encoding", "WAV · PCM 16-bit", "WAV · PCM 24-bit", "WAV · Float 32-bit",
        "FLAC · 16-bit", "FLAC · 24-bit", "AIFF · PCM 16-bit", "AIFF · PCM 24-bit", "MP3", "M4A · AAC");
    private readonly TextBlock _conversionDetails = Note("");
    private readonly ContentControl _convertControls = new(), _saveControls = new();
    private bool _changingRates;
    private Button? _play;
    private readonly Button _undoButton = new() { Content = "Undo" };
    private readonly Button _redoButton = new() { Content = "Redo" };
    private ClipState? _clip;
    private bool _working, _playing, _ticking, _allowed, _closed, _choosingFile, _effectPreview;
    private int _playGeneration;

    private static StackPanel WaveStack(params UIElement[] items)
    {
        var panel = new StackPanel { Spacing = 8 };
        foreach (var element in items) panel.Children.Add(element);
        return panel;
    }

    private static TextBlock Note(string text)
    {
        var caption = Caption(text);
        caption.TextWrapping = TextWrapping.Wrap;
        caption.TextTrimming = TextTrimming.None;
        return caption;
    }

    private static NumberBox Number(string name, double value, double min, double max) => new()
    {
        Header = name, Minimum = min, Maximum = max, Value = value, HorizontalAlignment = HorizontalAlignment.Stretch,
        SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact
    };

    private static ComboBox Choice(string label, params string[] choices)
    {
        var box = new ComboBox { Header = label, HorizontalAlignment = HorizontalAlignment.Stretch };
        foreach (var text in choices) box.Items.Add(text);
        box.SelectedIndex = 0;
        return box;
    }

    private void BuildPages()
    {
        ReceivePathsAsync = ReviewWaveAsync;
        Root.AllowDrop = true;
        Root.DragOver += (_, args) =>
        {
            if (!args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            args.AcceptedOperation = _working || _choosingFile ? DataPackageOperation.None : DataPackageOperation.Copy;
            args.DragUIOverride.Caption = "Open one audio file";
            args.Handled = true;
        };
        Root.Drop += async (_, args) =>
        {
            if (!args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            args.Handled = true;
            var deferral = args.GetDeferral();
            try
            {
                await GuardAsync(async () =>
                {
                    var items = await args.DataView.GetStorageItemsAsync();
                    await ReviewWaveAsync(items.Select(item => item.Path).ToArray());
                });
            }
            finally { deferral.Complete(); }
        };
        CanClosePreviewAsync = async () =>
        {
            if (_working || _choosingFile)
            {
                Notify("Wait for processing to finish or cancel the operation before closing.", InfoBarSeverity.Warning);
                return false;
            }
            return _clip is not { Saved: false } || await ConfirmAsync("Discard unsaved edits?",
                "Closing Wave loses this revision and its history. Export the whole clip first to keep your changes.", "Discard");
        };
        _timer.Tick += async (_, _) => await GuardAsync(TickWaveAsync);
        var cancel = ActionButton("Cancel processing", async () =>
        {
            if (!_working) return;
            await CallAsync(new { op = "cancel" });
            _stage.Text = "Cancelling…";
        });
        AutomationProperties.SetName(_progress, "Audio processing progress");
        _work.Children.Add(RustyUi.Pair(WaveStack(_stage, _progress), cancel, 460, 1.8));
        _studio.Children.Add(_work);
        _studio.Children.Add(_controls);
        _openCommand.Content = ActionButton("Open audio", OpenWaveAsync);
        _controls.Content = Card(RustyUi.Pair(WaveStack(Heading("Drop one audio file here"),
            Note("Open a local mono or stereo file to edit its waveform. Playback starts only when requested. Exports always create a new file."),
            Note("WAV, AIFF, FLAC, MP3, AAC, M4A, Ogg Vorbis and more · 8–192 kHz · 512 MiB decoded limit")),
            ActionButton("Open audio", OpenWaveAsync, true), 540, 2.4));
        _file.TextWrapping = TextWrapping.Wrap;
        _file.TextTrimming = TextTrimming.None;
        _play = ActionButton("Play", PlayWaveAsync, true);
        _play.MinWidth = 68;
        ToolTipService.SetToolTip(_play, "Play or pause (Space)");
        ToolTipService.SetToolTip(_undoButton, "Undo (Ctrl+Z)");
        ToolTipService.SetToolTip(_redoButton, "Redo (Ctrl+Y)");
        _undoButton.Click += async (_, _) => await GuardAsync(() => HistoryAsync(-1));
        _redoButton.Click += async (_, _) => await GuardAsync(() => HistoryAsync(1));
        _loop.Click += async (_, _) => await GuardAsync(async () =>
        {
            if (!_playing || _working || _effectPreview) return;
            await StopWaveAsync(false);
            await PlayWaveAsync();
        });
        var monitorLabel = RustyUi.Cell($"{_monitor.Value:F1} dB", numeric: true);
        monitorLabel.MinWidth = 66;
        _monitor.ValueChanged += (_, _) => monitorLabel.Text = $"{_monitor.Value:F1} dB";
        AutomationProperties.SetName(_monitor, "Monitor level in decibels");
        ToolTipService.SetToolTip(_monitor, "Playback level only. The rendered file is not affected.");
        var stop = ActionButton("Stop", () => StopWaveAsync(true));
        for (int i = 0; i < _channelBars.Length; i++)
            AutomationProperties.SetName(_channelBars[i], i == 0 ? "Left or mono playback peak" : "Right playback peak");
        var identity = WaveStack(_file, _format, _changeNotice);
        identity.Spacing = 3;
        var history = RustyUi.Toolbar(_undoButton, _redoButton);
        history.HorizontalAlignment = HorizontalAlignment.Right;
        var transport = Row(RustyUi.Toolbar(_play, stop, _loop), new Grid(), _clock);
        var monitor = Row(RustyUi.Cell("Monitor", muted: true), _monitor, monitorLabel);
        _editor.Children.Add(RustyUi.Pair(identity, history, 575, 2.6));
        _editor.Children.Add(RustyUi.Inset(RustyUi.Pair(transport, monitor, 665, 1.1)));
        var peaks = WaveStack(_channelBars);
        peaks.Spacing = 4;
        peaks.VerticalAlignment = VerticalAlignment.Center;
        _playMeters.Children.Add(Row(Caption("Playback peak"), peaks, _playPeak));
        _playPeak.MinWidth = 85;
        var waveform = Card(WaveStack(_playMeters, BuildTimeline(), _levels));
        waveform.VerticalAlignment = VerticalAlignment.Top;
        _editor.Children.Add(RustyUi.Pair(waveform, _toolbox, WideEditor, 1.72));
        PageSurface.SizeChanged += (_, args) => _plot.Height = Math.Clamp(args.NewSize.Height * .29, 150, 340);
        _plot.Height = Math.Clamp(PageSurface.ActualHeight * .29, 150, 340);
        void Page(string title, string icon, FrameworkElement tools, bool focusTools = true)
        {
            var slot = new StackPanel();
            AddPage(title, icon, new ScrollViewer { Content = slot }, () =>
            {
                if (_studio.Parent is Panel parent) parent.Children.Remove(_studio);
                slot.Children.Add(_studio);
                _toolbox.Content = tools;
                if (focusTools && _clip != null && _editor.ActualWidth < WideEditor) tools.StartBringIntoView();
                return Task.CompletedTask;
            }, _openCommand);
        }
        Page("Editor", "\uE8C8", EditTools(), focusTools: false);
        Page("Noise removal", "\uE9D9", NoiseTools());
        Page("Effects", "\uE9E9", EffectTools());
        Page("Convert & export", "\uE898", ExportTools());
        Page("History", "\uE81C", Card(_history));
        AddAccelerator(VirtualKey.O, VirtualKeyModifiers.Control, async () => await GuardAsync(OpenWaveAsync));
        AddAccelerator(VirtualKey.E, VirtualKeyModifiers.Control, () => GoTo(3));
        Root.KeyDown += WaveKeyDown;
    }

    private const double WideEditor = 850;

    partial void OnPreviewClosed()
    {
        _closed = true;
        _timer.Stop();
        _panTimer.Stop();
        _scrubTimer.Stop();
        _edgeTimer.Stop();
    }

    private async Task OpenWaveAsync()
    {
        if (_working || _choosingFile) return;
        _choosingFile = true;
        string? path;
        try { path = await OpenFileAsync(InputTypes); }
        finally { _choosingFile = false; }
        if (path != null) await ReviewWaveAsync([path]);
    }

    private async Task ReviewWaveAsync(string[] paths)
    {
        if (_working || _choosingFile || _scrubbing)
            throw new InvalidOperationException("Finish the current action before opening another file.");
        if (paths.Length != 1) throw new InvalidOperationException("Wave opens one local audio file at a time.");
        bool discard = _clip is { Saved: false };
        if (discard && !await ConfirmAsync("Discard unsaved edits?", "The current clip will be replaced if the new file opens successfully. Export the whole clip first to keep your changes.", "Discard and open")) return;
        if (_playing) await StopWaveAsync(false);
        await RunWaveAsync(new { op = "open", paths, discard }, true);
    }

    private async Task RunWaveAsync(object request, bool opening = false, bool learning = false)
    {
        if (_working || _closed || _choosingFile) return;
        if (_scrubbing) throw new InvalidOperationException("Release the time ruler first.");
        _working = true;
        _controls.IsEnabled = false;
        _panTimer.Stop();
        try
        {
            if (_playing) await PauseForSeekAsync();
            var result = await CallAsync(request);
            while (result.GetProperty("pending").GetBoolean())
            {
                if (_work.Visibility != Visibility.Visible)
                {
                    _work.Visibility = Visibility.Visible;
                    _work.StartBringIntoView();
                }
                _stage.Text = result.GetProperty("stage").GetString() ?? "Processing audio…";
                _progress.Value = result.GetProperty("fraction").GetDouble();
                _progress.IsIndeterminate = _progress.Value == 0;
                await Task.Delay(90);
                if (_closed) return;
                result = await CallAsync(new { op = "poll" });
            }
            var response = result.Deserialize<WaveReply>(JsonSerializerOptions.Web)
                ?? throw new InvalidDataException("No audio result.");
            if (response.Clip is { } clip)
            {
                var old = _clip;
                if (opening && old?.Revision == clip.Revision)
                {
                    Notify(response.Message);
                    return;
                }
                _clip = clip;
                if (old == null)
                {
                    _controls.Content = _editor;
                    _openCommand.Visibility = Visibility.Visible;
                }
                bool replaced = opening && old?.Revision != clip.Revision;
                if (replaced)
                {
                    _selectionOnly.IsChecked = false;
                    SuggestName(true);
                    _scrubAudio.IsChecked = false;
                }
                if (replaced || old?.Rate != clip.Rate || old.Channels != clip.Channels)
                {
                    _rate.Value = clip.Rate;
                    _layout.SelectedIndex = clip.Channels - 1;
                }
                if (old?.Noise != clip.Noise || clip.Noise == null || learning && old?.Revision != clip.Revision)
                    _usePrint.IsChecked = clip.Noise != null;
                _usePrint.IsEnabled = clip.Noise != null;
                _print.Text = clip.Noise == null ? "No print learned. Automatic mode estimates the quietest non-silent windows."
                    : $"Learned print · RMS {clip.Noise} dBFS";
                _file.Text = Path.GetFileName(clip.Source);
                ToolTipService.SetToolTip(_file, clip.Source);
                _format.Text = $"{clip.Codec}  ·  {clip.Rate:N0} Hz  ·  {(clip.Channels == 1 ? "Mono" : "Stereo")}  ·  {clip.Frames:N0} frames  ·  {Stamp(clip.Frames)}";
                _changeNotice.Visibility = ShowIf(!clip.Saved);
                ShowLevels(clip);
                _clipboard.Text = clip.Clipboard == null ? "Wave clipboard empty" : $"Copied audio · {clip.Clipboard}";
                ShowHistory(clip);
                ShowExportResult(clip.LastExport);
                if (replaced || old?.Rate != clip.Rate || old.Channels != clip.Channels) ConfigureRates();
                UpdateEffectScope();
                FocusWave(clip.Start, clip.End, clip.Cursor);
                if (!response.Playing)
                {
                    if (replaced || old?.Frames != clip.Frames || old.Rate != clip.Rate) await ViewWaveAsync(0, clip.Frames);
                    else await ViewWaveAsync(_viewStart, _viewEnd);
                }
                SetPlayback(response.Playing);
            }
            if (response.Message.Length > 0)
                Notify(response.Message, response.Warning ? InfoBarSeverity.Warning : InfoBarSeverity.Informational);
        }
        finally
        {
            _working = false;
            _controls.IsEnabled = true;
            _work.Visibility = Visibility.Collapsed;
            _progress.IsIndeterminate = false;
        }
    }

    private object Location => new { start = _start, end = _end, cursor = _cursor };
    private ulong Revision => _clip?.Revision ?? throw new InvalidOperationException("Open audio first.");
    private string Stamp(int frame) => TimeSpan.FromMilliseconds(
        Math.Round(frame * 1000d / (_clip?.Rate ?? 1), MidpointRounding.AwayFromZero)).ToString(@"hh\:mm\:ss\.fff");

    private void ShowLevels(ClipState clip)
    {
        static Grid Reading(string channel, string peak, string rms, bool header = false) =>
            RustyUi.Cells((RustyUi.Cell(channel, muted: header), 1),
                (RustyUi.Cell(peak, numeric: true, muted: header), 1),
                (RustyUi.Cell(rms, numeric: true, muted: header), 1));

        _levels.Children.Clear();
        var readings = clip.Levels.Select(text => text.Split(" · ")).ToArray();
        if (readings.All(parts => parts.Length == 3 && parts[1].StartsWith("Peak ", StringComparison.Ordinal)
            && parts[2].StartsWith("RMS ", StringComparison.Ordinal)))
        {
            _levels.Children.Add(Reading("Whole clip", "Peak", "RMS", true));
            foreach (var parts in readings)
                _levels.Children.Add(Reading(parts[0], parts[1][5..], parts[2][4..]));
        }
        else foreach (string text in clip.Levels) _levels.Children.Add(Note(text));
        if (clip.Overs > 0)
            _levels.Children.Add(Note($"{clip.Overs:N0} samples over 0 dBFS · Normalize before integer or lossy export."));
    }

    private async Task<bool> AllowListeningAsync()
    {
        if (!_allowed)
            _allowed = await ConfirmAsync("Use the default playback device?",
                "Allow Play, Preview and optional ruler scrubbing to send audio to the Windows default output until Wave closes. The monitor slider affects listening only, not export.", "Allow playback");
        return _allowed;
    }

    private async Task PlayWaveAsync()
    {
        if (_working || _scrubbing || _clip is not { Frames: > 0 }) return;
        if (_playing) { await StopWaveAsync(false); return; }
        if (!await AllowListeningAsync()) return;
        _effectPreview = false;
        await RunWaveAsync(new { op = "play", revision = Revision, location = Location,
            monitor = _monitor.Value, repeat = _loop.IsChecked == true, consent = true });
    }

    private void SetPlayback(bool playing)
    {
        _playGeneration++;
        _playing = playing;
        if (_play != null) _play.Content = playing ? "Pause" : "Play";
        _loop.IsEnabled = !playing || !_effectPreview;
        _playMeters.Visibility = ShowIf(playing);
        for (int i = 0; i < _channelBars.Length; i++)
            _channelBars[i].Visibility = ShowIf(playing && i < _clip?.Channels);
        if (playing) _timer.Start();
        else { _timer.Stop(); _playPeak.Text = ""; }
    }

    private async Task StopWaveAsync(bool reset)
    {
        if (_working) return;
        SetPlayback(false);
        var update = await CallAsync(new { op = reset ? "stop" : "pause" });
        FocusWave(_start, _end, reset ? (_start == _end ? 0 : _start) : update.GetProperty("cursor").GetInt32());
        if (reset) await RevealAsync(_cursor);
    }

    private async Task TickWaveAsync()
    {
        if (!_playing || _ticking || _working) return;
        _ticking = true;
        int generation = _playGeneration;
        try
        {
            var position = await CallAsync(new { op = "tick", monitor = _monitor.Value });
            if (generation != _playGeneration) return;
            FocusWave(_start, _end, position.GetProperty("cursor").GetInt32());
            if (position.GetProperty("playing").GetBoolean())
            {
                _playPeak.Text = $"{position.GetProperty("peak")} dBFS";
                var levels = position.GetProperty("peaks");
                for (int i = 0; i < _channelBars.Length; i++)
                {
                    double value = levels[i].GetDouble();
                    _channelBars[i].Value = Math.Clamp(1 + Math.Log10(Math.Max(.001, value)) / 3, 0, 1);
                    _channelBars[i].ShowError = value > 1;
                    _channelBars[i].ShowPaused = value > .8 && value <= 1;
                }
            }
            else SetPlayback(false);
            if (_follow.IsChecked == true) await RevealAsync(_cursor);
        }
        catch
        {
            SetPlayback(false);
            throw;
        }
        finally { _ticking = false; }
    }

    private FrameworkElement EditTools()
    {
        var seconds = Number("Silence (seconds)", 1, .001, 600);
        seconds.SmallChange = .01;
        _selectedCommands.Content = RustyUi.Toolbar(ActionButton("Cut", () => EditAsync("cut")),
            ActionButton("Copy", () => EditAsync("copy")), ActionButton("Delete", () => EditAsync("delete")),
            _trimSelection, ActionButton("Silence", () => EditAsync("silence")));
        _trimSelection.Content = ActionButton("Trim to selection", () => EditAsync("trim"), true);
        _pasteSelection.Content = ActionButton("Paste", () => EditAsync("paste"));
        var insert = ActionButton("Insert at cursor", () => RunWaveAsync(new
        {
            op = "edit", action = "insert", seconds = NumberValue(seconds), revision = Revision, location = Location
        }));
        insert.VerticalAlignment = VerticalAlignment.Bottom;
        var selection = Card(WaveStack(Heading("Selection"), _editRange, _selectedCommands,
            Note("Silence keeps the duration. Delete closes the gap."),
            RustyUi.Inset(WaveStack(_clipboard, _pasteSelection, Note("Wave’s audio clipboard works across files.")))));
        var silence = Card(WaveStack(Heading("Insert silence"), RustyUi.Pair(seconds, insert, 285),
            Note("Adds time at the cursor without replacing audio.")));
        return RustyUi.Pair(selection, silence, 640);
    }

    private async Task EditAsync(string action)
    {
        if (_playing) await StopWaveAsync(false);
        await RunWaveAsync(new { op = action == "copy" ? "copy" : "edit", action, revision = Revision, location = Location });
    }

    private Panel EffectCommands(Func<object> options)
    {
        return RustyUi.Toolbar(ActionButton("Preview up to 8 s", async () =>
        {
            if (!await AllowListeningAsync()) return;
            _effectPreview = true;
            await RunWaveAsync(new { op = "preview", effect = options(), monitor = _monitor.Value,
                revision = Revision, location = Location, consent = true });
        }), ActionButton("Apply", () => RunWaveAsync(new
        {
            op = "edit", action = "effect", effect = options(), revision = Revision, location = Location
        }), true));
    }

    private FrameworkElement NoiseTools()
    {
        var reduction = Number("Reduction (dB)", 18, 0, 36);
        var sensitivity = Number("Sensitivity (dB)", 6, -12, 18);
        var smoothing = Number("Smoothing (bins)", 2, 0, 8);
        _learnPrint.Content = ActionButton("Learn from selection", () =>
            RunWaveAsync(new { op = "learn", revision = Revision, location = Location }, learning: true));
        _applyNoise.Content = EffectCommands(() => new { kind = "noise", amount = NumberValue(reduction), sensitivity = NumberValue(sensitivity),
            smoothing = WholeNumber(smoothing), usePrint = _usePrint.IsChecked == true });
        var learn = Card(WaveStack(Heading("Noise print"),
            Note("Select steady room tone or hiss, ideally 0.5 s or more. Learning clears the selection."),
            _learnPrint, _usePrint, _print));
        var reset = ActionButton("Reset settings", () =>
        {
            reduction.Value = 18;
            sensitivity.Value = 6;
            smoothing.Value = 2;
            return Task.CompletedTask;
        });
        var reduce = Card(WaveStack(Heading("Reduction"), _noiseRange,
            RustyUi.Tiles(new[] { reduction, sensitivity, smoothing }, 130, 3),
            _applyNoise, reset, Note("Uncheck Use learned noise print for automatic estimation. Lower sensitivity if speech sounds watery.")));
        return RustyUi.Pair(learn, reduce, 640);
    }

    private FrameworkElement EffectTools()
    {
        string[] ids = ["gain", "normalize", "in", "out", "compress", "highpass", "notch", "dc", "reverse", "silence", "invert", "swap", "rumble"];
        var gain = Number("Gain (dB)", 3, -48, 24);
        var target = Number("Target (dBFS)", -1, -24, 0);
        var threshold = Number("Threshold (dB)", -18, -48, 0);
        var ratio = Number("Ratio", 3, 1, 12);
        var makeup = Number("Makeup (dB)", 0, 0, 18);
        var cutoff = Number("Cutoff (Hz)", 90, 20, 1000);
        var notch = Number("Notch (Hz)", 50, 40, 400);
        Button Preset(int hz) => ActionButton($"{hz} Hz", () =>
        {
            notch.Value = hz;
            return Task.CompletedTask;
        });
        var compressor = RustyUi.Tiles(new[] { threshold, ratio, makeup }, 130, 3);
        var mains = RustyUi.Pair(notch, RustyUi.Toolbar(Preset(50), Preset(60)), 300);
        var curve = new CheckBox { Content = "Equal-power fade" };
        void Update()
        {
            int index = _effectType.SelectedIndex;
            gain.Visibility = ShowIf(index == 0);
            target.Visibility = ShowIf(index == 1);
            curve.Visibility = ShowIf(index is 2 or 3);
            compressor.Visibility = ShowIf(index == 4);
            cutoff.Visibility = ShowIf(index == 5);
            mains.Visibility = ShowIf(index == 6);
            UpdateEffectScope();
        }
        _effectType.SelectionChanged += (_, _) => Update();
        _applyEffect.Content = EffectCommands(() =>
        {
            int index = _effectType.SelectedIndex;
            double amount = index switch
            {
                0 => NumberValue(gain), 1 => NumberValue(target), 4 => NumberValue(threshold),
                5 => NumberValue(cutoff), 6 => NumberValue(notch), _ => 0
            };
            return new { kind = ids[index], amount, ratio = index == 4 ? NumberValue(ratio) : 1,
                makeup = index == 4 ? NumberValue(makeup) : 0, curved = curve.IsChecked == true };
        });
        Update();
        return Card(RustyUi.Pair(WaveStack(_effectType, gain, target, compressor, cutoff, mains, curve, _effectHint),
            RustyUi.Inset(WaveStack(_effectRange, _applyEffect, Note("Preview leaves the timeline unchanged."))), 620));
    }

    private void UpdateEffectScope()
    {
        bool hasAudio = _clip is { Frames: > 0 };
        _applyNoise.IsEnabled = hasAudio;
        _applyEffect.IsEnabled = hasAudio && (_effectType.SelectedIndex != 11 || _clip?.Channels == 2);
        _effectHint.Text = _effectType.SelectedIndex switch
        {
            0 => "Float edits can exceed 0 dBFS. Check peaks before integer or lossy export.",
            1 => "Adjusts both channels together to preserve their balance.",
            2 or 3 => "The selected duration determines the length of the fade.",
            4 => "Linked peaks · 5 ms attack · 120 ms release.",
            5 => "Rolls off rumble below the cutoff at 12 dB per octave.",
            6 => "A narrow notch for electrical hum. Repeat at harmonics if needed.",
            7 => "Centers each channel around zero by subtracting its mean.",
            9 => "Replaces audio with silence without changing the duration.",
            11 when _clip?.Channels != 2 => "Channel swap requires a stereo clip.",
            12 => "Speech preset · 70 Hz high-pass filter.",
            _ => ""
        };
        _effectHint.Visibility = ShowIf(_effectHint.Text.Length != 0);
    }

    private static double NumberValue(NumberBox box) => double.IsFinite(box.Value)
        ? box.Value : throw new InvalidOperationException($"Enter a value for {box.Header}.");

    private static int WholeNumber(NumberBox box)
    {
        if (!double.IsFinite(box.Value) || box.Value != Math.Truncate(box.Value))
            throw new InvalidOperationException($"Enter a whole number for {box.Header}.");
        return (int)box.Value;
    }

    private bool SupportsWaveRate(double hz) => _encoding.SelectedIndex switch
    {
        7 or 8 => hz is 44100 or 48000,
        3 or 4 => hz is >= 8000 and <= 96000,
        _ => hz is >= 8000 and <= 192000
    };

    private void ConfigureRates()
    {
        if (_clip == null) return;
        _changingRates = true;
        try
        {
            int[] rates = [_clip.Rate, 8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 88200, 96000, 176400, 192000];
            _commonRates.Items.Clear();
            foreach (int rate in rates.Distinct().Where(rate => SupportsWaveRate(rate)))
                _commonRates.Items.Add(new ComboBoxItem { Content = $"{rate:N0}" + (rate == _clip.Rate ? " · Current" : ""), Tag = rate });
            if (!SupportsWaveRate(_rate.Value)) _rate.Value = SupportsWaveRate(_clip.Rate) ? _clip.Rate : 48000;
        }
        finally { _changingRates = false; }
        ShowConversion();
    }

    private void ShowConversion()
    {
        if (_changingRates || _clip is not { } clip) return;
        SuggestName(false);
        _commonRates.SelectedItem = _commonRates.Items.OfType<ComboBoxItem>().FirstOrDefault(item => (int)item.Tag == _rate.Value);
        int channels = _layout.SelectedIndex + 1;
        bool whole = _selectionOnly.IsChecked != true;
        int frames = whole ? clip.Frames : _end - _start;
        bool validRate = double.IsFinite(_rate.Value) && _rate.Value == Math.Truncate(_rate.Value);
        _convertControls.IsEnabled = validRate && (_rate.Value != clip.Rate || channels != clip.Channels);
        bool canSave = validRate && frames > 0 && SupportsWaveRate(_rate.Value);
        _saveControls.IsEnabled = canSave;
        if (!canSave)
        {
            _conversionDetails.Text = frames == 0 ? "No audio to save." : "Choose a supported whole-number rate or use Presets.";
            return;
        }
        int hz = (int)_rate.Value;
        long count = Math.Max(1, ((long)frames * hz + clip.Rate / 2) / clip.Rate);
        _conversionDetails.Text = $"{(whole ? "Whole clip" : "Selection")} · {count:N0} frames · {Stamp(frames)}"
            + (channels == clip.Channels ? "" : channels == 1 ? "\nAverages the left and right channels." : "\nDuplicates the mono channel.")
            + (clip.Overs > 0 && _encoding.SelectedIndex != 2 ? "\nPeaks exceed 0 dBFS. Normalize first to avoid clipping." : "");
    }

    private void SuggestName(bool replace)
    {
        if (_clip == null) return;
        var suggestion = Path.GetFileNameWithoutExtension(_clip.Source) + (_selectionOnly.IsChecked == true ? "-selection" : "-edit");
        if (replace || _outputName.Text == _suggestedName) _outputName.Text = suggestion;
        _suggestedName = suggestion;
        ShowRenderName();
    }

    private void ShowRenderName()
    {
        string extension = _encoding.SelectedIndex switch
        {
            3 or 4 => ".flac", 5 or 6 => ".aiff", 7 => ".mp3", 8 => ".m4a", _ => ".wav"
        };
        string name = _outputName.Text.Trim();
        _renderName.Text = name.Length == 0 ? "Enter a new filename." : $"File to create: {name}{extension}";
    }

    private FrameworkElement ExportTools()
    {
        var format = _encoding;
        format.SelectedIndex = 1;
        var dither = new CheckBox { Content = "TPDF dither" };
        var bitrate = Choice("Bitrate (kb/s)", "128", "192");
        var guidance = Note("");
        void Update()
        {
            int index = format.SelectedIndex;
            dither.Visibility = ShowIf(index is not (2 or 7 or 8));
            bitrate.Visibility = ShowIf(index is 7 or 8);
            string? previous = bitrate.SelectedItem as string;
            bitrate.Items.Clear();
            bool mono = _layout.SelectedIndex == 0;
            bitrate.Items.Add(mono ? "96" : "128");
            bitrate.Items.Add(mono ? "128" : "192");
            bitrate.SelectedItem = previous != null && bitrate.Items.Contains(previous) ? previous : "128";
            guidance.Text = index switch
            {
                7 or 8 => "Use 44,100 or 48,000 Hz. Lossy encoders can add padding.",
                3 or 4 => "FLAC supports up to 96,000 Hz.",
                2 => "Float WAV preserves levels over 0 dBFS.",
                _ => "Use 8,000–192,000 Hz. Normalize before integer export if peaks exceed 0 dBFS."
            };
        }
        format.SelectionChanged += (_, _) => { Update(); ConfigureRates(); };
        _layout.SelectionChanged += (_, _) => { Update(); ShowConversion(); };
        _rate.ValueChanged += (_, _) => ShowConversion();
        _outputName.TextChanged += (_, _) => ShowRenderName();
        _commonRates.SelectionChanged += (_, _) =>
        {
            if (!_changingRates && _commonRates.SelectedItem is ComboBoxItem { Tag: int rate }) _rate.Value = rate;
        };
        _selectionOnly.Click += (_, _) => ShowConversion();
        Update();
        var convert = ActionButton("Convert timeline", () => RunWaveAsync(new
        {
            op = "edit", action = "convert", revision = Revision, location = Location,
            rate = WholeNumber(_rate), channels = _layout.SelectedIndex + 1
        }));
        async Task SaveAsync()
        {
            if (_clip == null || _working || _choosingFile) return;
            if (!_saveControls.IsEnabled) throw new InvalidOperationException(_conversionDetails.Text);
            if (string.IsNullOrWhiteSpace(_outputName.Text)) throw new InvalidOperationException("Enter a new filename first.");
            if (_playing) await StopWaveAsync(false);
            _choosingFile = true;
            string? folder;
            try { folder = await OpenFolderAsync(); }
            finally { _choosingFile = false; }
            if (folder == null) return;
            await RunWaveAsync(new
            {
                op = "save", folder, name = _outputName.Text, selection = _selectionOnly.IsChecked == true,
                encoding = format.SelectedIndex, rate = WholeNumber(_rate), channels = _layout.SelectedIndex + 1,
                dither = dither.Visibility == Visibility.Visible && dither.IsChecked == true,
                kbps = int.Parse((string)bitrate.SelectedItem), revision = Revision, location = Location
            });
        }
        _convertControls.Content = convert;
        _saveControls.Content = ActionButton("Choose folder and save", SaveAsync, true);
        AddAccelerator(VirtualKey.S, VirtualKeyModifiers.Control, async () =>
        {
            GoTo(3);
            await GuardAsync(SaveAsync);
        });
        var settings = Card(WaveStack(format, RustyUi.Pair(_rate, _commonRates, 268), _layout, dither, bitrate, guidance));
        var destination = Card(WaveStack(Heading("Export a new file"), _selectionOnly, _conversionDetails,
            _outputName, _renderName, _saveControls, Note("Existing files are never overwritten.")));
        var conversion = RustyUi.Inset(RustyUi.Pair(
            Note("Convert timeline changes the rate and layout of the whole clip in memory. It does not save a file."),
            _convertControls, 490, 1.8));
        return WaveStack(RustyUi.Pair(settings, destination, 640), conversion, _lastSaved);
    }

    private void ShowExportResult(Receipt? saved)
    {
        _lastSaved.Children.Clear();
        if (saved == null) return;
        _lastSaved.Children.Add(Heading("Last export"));
        var path = Note(saved.Path);
        path.IsTextSelectionEnabled = true;
        _lastSaved.Children.Add(path);
        _lastSaved.Children.Add(Note(saved.Format));
        _lastSaved.Children.Add(RustyUi.Cells((Note("Frames"), 1), (RustyUi.Cell($"{saved.Frames:N0}", numeric: true), 1.5)));
        _lastSaved.Children.Add(RustyUi.Cells((Note("Bytes"), 1), (RustyUi.Cell($"{saved.Bytes:N0}", numeric: true), 1.5)));
        if (saved.Clipped > 0) _lastSaved.Children.Add(Note($"{saved.Clipped:N0} samples clipped."));
        _lastSaved.Children.Add(ActionButton("Show in folder", async () =>
        {
            var file = await StorageFile.GetFileFromPathAsync(saved.Path);
            var options = new FolderLauncherOptions();
            options.ItemsToSelect.Add(file);
            if (!await Launcher.LaunchFolderAsync(await file.GetParentAsync(), options))
                throw new IOException("Could not show the export in File Explorer.");
        }));
    }

    private Task HistoryAsync(int direction) => GoRevisionAsync((_clip?.Index ?? 0) + direction);

    private async Task GoRevisionAsync(int index)
    {
        if (_clip == null || index < 0 || index >= _clip.History.Length)
            throw new InvalidOperationException("No more edits in that direction.");
        if (_playing) await StopWaveAsync(false);
        await RunWaveAsync(new { op = "history", revision = Revision, location = Location, index });
        await RevealAsync(_cursor);
    }

    private void ShowHistory(ClipState current)
    {
        _history.Children.Clear();
        _undoButton.IsEnabled = current.Index > 0;
        _redoButton.IsEnabled = current.Index + 1 < current.History.Length;
        _history.Children.Add(Heading($"Revision {current.Index + 1} of {current.History.Length}"));
        _history.Children.Add(Note("Choose a revision to restore it. A new edit removes later redo steps."));
        var list = new ListView { MaxHeight = 380, ItemContainerStyle = StyleFor("ResultItem") };
        AutomationProperties.SetName(list, "Wave revisions");
        for (int i = 0; i < current.History.Length; i++)
        {
            var number = RustyUi.Cell((i + 1).ToString(), numeric: true, muted: true);
            number.MinWidth = 22;
            var text = Note(current.History[i]);
            var entry = Row(number, text, i == current.Index ? RustyUi.Badge("Current") : new Grid());
            AutomationProperties.SetName(entry, $"Revision {i + 1}: {text.Text}{(i == current.Index ? ", current" : "")}");
            list.Items.Add(entry);
        }
        list.SelectedIndex = current.Index;
        list.Loaded += (_, _) => { if (list.SelectedItem != null) list.ScrollIntoView(list.SelectedItem); };
        _history.Children.Add(list);
        _history.Children.Add(ActionButton("Restore selected revision", () => GoRevisionAsync(list.SelectedIndex)));
    }
}
