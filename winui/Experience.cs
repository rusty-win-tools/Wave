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
    private readonly Grid _inspector = new() { RowSpacing = 12, ColumnSpacing = 12 };
    private readonly StackPanel _history = new() { Spacing = 8 };
    private readonly TextBlock _file = Heading("");
    private readonly TextBlock _format = Note("");
    private readonly TextBlock _levels = Note("");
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
    private readonly TextBlock _clock = Caption("");
    private readonly TextBlock _playPeak = Caption("");
    private readonly Slider _monitor = new() { Minimum = -60, Maximum = 0, Value = -12, Width = 155, StepFrequency = .1 };
    private readonly CheckBox _loop = new() { Content = "Loop" };
    private readonly CheckBox _usePrint = new() { Content = "Use learned noise print" };
    private readonly DispatcherTimer _timer = new() { Interval = TimeSpan.FromMilliseconds(40) };
    private readonly ProgressBar[] _channelBars = [new() { Maximum = 1 }, new() { Maximum = 1 }];
    private readonly StackPanel _lastSaved = new() { Spacing = 6 };
    private readonly List<FrameworkElement> _tools = [];
    private readonly TextBox _outputName = new() { Header = "New name (without extension)" };
    private readonly TextBlock _renderName = Note("");
    private string _suggestedName = "";
    private readonly CheckBox _selectionOnly = new() { Content = "Export selection only" };
    private readonly NumberBox _rate = Number("Sample rate (Hz)", 48000, 8000, 192000);
    private readonly ComboBox _commonRates = new() { Header = "Presets", PlaceholderText = "Custom rate", MinWidth = 125 };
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

    private static WaveWrap WaveRow(params UIElement[] items)
    {
        var panel = new WaveWrap();
        foreach (var element in items) panel.Children.Add(element);
        return panel;
    }

    private static TextBlock Note(string text)
    {
        var caption = Caption(text);
        caption.TextWrapping = TextWrapping.Wrap;
        return caption;
    }

    private static NumberBox Number(string name, double value, double min, double max) => new()
    {
        Header = name, Minimum = min, Maximum = max, Value = value, Width = 148,
        SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact
    };

    private static ComboBox Choice(string label, params string[] choices)
    {
        var box = new ComboBox { Header = label, MinWidth = 145 };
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
        _work.Children.Add(_stage);
        _work.Children.Add(_progress);
        _work.Children.Add(cancel);
        _studio.Children.Add(_work);
        _studio.Children.Add(_controls);
        _controls.Content = _editor;
        _editor.Children.Add(Card(WaveStack(Heading("Edit a local audio file"),
            Note("Open or drop one mono or stereo audio file, select a range, preview effects and export a new file. The original is never modified. Playback only starts when you ask."),
            Note("WAV, AIFF, FLAC, MP3, AAC, M4A, Ogg Vorbis and more  ·  8–192 kHz  ·  512 MiB decoded limit"),
            ActionButton("Open audio", OpenWaveAsync, true))));
        _editor.Children.Add(_inspector);
        _inspector.Visibility = Visibility.Collapsed;
        _file.TextWrapping = TextWrapping.Wrap;
        _play = ActionButton("Play", PlayWaveAsync, true);
        _undoButton.Click += async (_, _) => await GuardAsync(() => HistoryAsync(-1));
        _redoButton.Click += async (_, _) => await GuardAsync(() => HistoryAsync(1));
        _loop.Click += async (_, _) => await GuardAsync(async () =>
        {
            if (!_playing || _working || _effectPreview) return;
            await StopWaveAsync(false);
            await PlayWaveAsync();
        });
        var monitorLabel = Caption("Monitor −12 dB");
        _monitor.ValueChanged += (_, _) => monitorLabel.Text = $"Monitor {_monitor.Value:F1} dB";
        AutomationProperties.SetName(_monitor, "Monitor level in decibels");
        ToolTipService.SetToolTip(_monitor, "Playback level only. The rendered file is not affected.");
        var stop = ActionButton("Stop", () => StopWaveAsync(true));
        for (int i = 0; i < _channelBars.Length; i++)
            AutomationProperties.SetName(_channelBars[i], i == 0 ? "Left or mono playback peak" : "Right playback peak");
        var timeline = WaveStack(_file, _format,
            WaveRow(_play, stop, _loop, _clock, _playPeak),
            WaveRow(monitorLabel, _monitor, _undoButton, _redoButton),
            WaveStack(_channelBars),
            BuildTimeline(), _levels);
        _inspector.ColumnDefinitions.Add(new ColumnDefinition());
        _inspector.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(0) });
        _inspector.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        _inspector.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        var waveform = Card(timeline);
        waveform.VerticalAlignment = VerticalAlignment.Top;
        _inspector.Children.Add(waveform);
        _inspector.SizeChanged += (_, args) => ArrangeInspector(args.NewSize.Width);
        void Page(string title, string icon, FrameworkElement tools)
        {
            var slot = new StackPanel();
            _tools.Add(tools);
            tools.VerticalAlignment = VerticalAlignment.Top;
            Grid.SetRow(tools, 1);
            _inspector.Children.Add(tools);
            AddPage(title, icon, new ScrollViewer { Content = slot }, () =>
            {
                if (_studio.Parent is Panel parent) parent.Children.Remove(_studio);
                slot.Children.Add(_studio);
                foreach (var item in _tools) item.Visibility = ShowIf(item == tools);
                if (_clip != null && _inspector.ActualWidth < WideEditor) tools.StartBringIntoView();
                return Task.CompletedTask;
            }, ActionButton("Open audio", OpenWaveAsync));
        }
        Page("Editor", "\uE8C8", EditTools());
        Page("Noise removal", "\uE9D9", NoiseTools());
        Page("Effects", "\uE9E9", EffectTools());
        Page("Convert & export", "\uE898", ExportTools());
        Page("History", "\uE81C", Card(_history));
        AddAccelerator(VirtualKey.O, VirtualKeyModifiers.Control, async () => await GuardAsync(OpenWaveAsync));
        AddAccelerator(VirtualKey.E, VirtualKeyModifiers.Control, () => GoTo(3));
        Root.KeyDown += WaveKeyDown;
    }

    private const double WideEditor = 870;

    private void ArrangeInspector(double width)
    {
        bool wide = width >= WideEditor;
        _inspector.ColumnDefinitions[1].Width = new GridLength(wide ? 328 : 0);
        foreach (var tools in _tools)
        {
            Grid.SetRow(tools, wide ? 0 : 1);
            Grid.SetColumn(tools, wide ? 1 : 0);
        }
    }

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
                _editor.Children[0].Visibility = Visibility.Collapsed;
                _inspector.Visibility = Visibility.Visible;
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
                _format.Text = $"{clip.Codec}  ·  {clip.Rate:N0} Hz  ·  {(clip.Channels == 1 ? "Mono" : "Stereo")}  ·  {clip.Frames:N0} frames  ·  {Stamp(clip.Frames)}"
                    + (clip.Saved ? "" : "\nUnsaved changes · Export the whole clip before closing.");
                _levels.Text = string.Join("   |   ", clip.Levels) + (clip.Overs > 0 ? $"  ·  {clip.Overs:N0} samples over 0 dBFS" : "");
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
        _selectedCommands.Content = WaveRow(ActionButton("Cut", () => EditAsync("cut")),
            ActionButton("Copy", () => EditAsync("copy")), ActionButton("Delete", () => EditAsync("delete")),
            _trimSelection, ActionButton("Silence", () => EditAsync("silence")));
        _trimSelection.Content = ActionButton("Trim to selection", () => EditAsync("trim"), true);
        _pasteSelection.Content = ActionButton("Paste", () => EditAsync("paste"));
        return Card(WaveStack(Heading("Selection"),
            Note("Drag across the waveform or enter frame numbers above. End is exclusive. Copy and paste use Wave’s own clipboard, even across files."),
            _selectedCommands, _pasteSelection, _clipboard,
            Note("Silence keeps the duration. Delete closes the gap. Insert adds time without replacing audio."),
            WaveRow(seconds, ActionButton("Insert at cursor", () => RunWaveAsync(new
            {
                op = "edit", action = "insert", seconds = NumberValue(seconds), revision = Revision, location = Location
            })))));
    }

    private async Task EditAsync(string action)
    {
        if (_playing) await StopWaveAsync(false);
        await RunWaveAsync(new { op = action == "copy" ? "copy" : "edit", action, revision = Revision, location = Location });
    }

    private WaveWrap EffectCommands(Func<object> options)
    {
        return WaveRow(ActionButton("Preview up to 8 s", async () =>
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
        return Card(WaveStack(Heading("Background noise"),
            Note("Select steady room tone or hiss (ideally 0.5 s or more) and learn a print. Learning clears the selection. Use a new selection or reduce the whole clip."),
            _learnPrint, _usePrint, _print, WaveRow(reduction, sensitivity, smoothing),
            _applyNoise, ActionButton("Reset settings", () =>
            {
                reduction.Value = 18;
                sensitivity.Value = 6;
                smoothing.Value = 2;
                return Task.CompletedTask;
            }), Note("Uncheck Use learned noise print for automatic estimation. Reduce sensitivity if speech sounds watery.")));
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
        var mains = WaveRow(Preset(50), Preset(60));
        var curve = new CheckBox { Content = "Equal-power fade" };
        void Update()
        {
            int index = _effectType.SelectedIndex;
            gain.Visibility = ShowIf(index == 0);
            target.Visibility = ShowIf(index == 1);
            curve.Visibility = ShowIf(index is 2 or 3);
            threshold.Visibility = ratio.Visibility = makeup.Visibility = ShowIf(index == 4);
            cutoff.Visibility = ShowIf(index == 5);
            notch.Visibility = mains.Visibility = ShowIf(index == 6);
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
        return Card(WaveStack(Heading("Shape the sound"),
            Note("Effects target the current selection or the entire clip. Preview does not change the timeline."),
            _effectType, WaveRow(gain, target, threshold, ratio, makeup, cutoff, notch, curve), mains, _effectHint, _applyEffect));
    }

    private void UpdateEffectScope()
    {
        _applyNoise.IsEnabled = _clip is { Frames: > 0 };
        _applyEffect.IsEnabled = _applyNoise.IsEnabled && (_effectType.SelectedIndex != 11 || _clip?.Channels == 2);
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
        _saveControls.IsEnabled = validRate && frames > 0 && SupportsWaveRate(_rate.Value);
        if (!_saveControls.IsEnabled)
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
        return Card(WaveStack(Heading("Render a new file"),
            Note("Save exports the selected range or whole clip without overwriting files. Convert timeline instead changes only the rate and layout of the whole in-memory clip."),
            format, WaveRow(_rate, _commonRates), _layout, guidance, WaveRow(_selectionOnly, dither, bitrate), _conversionDetails,
            _outputName, _renderName, _saveControls, _convertControls, _lastSaved));
    }

    private void ShowExportResult(Receipt? saved)
    {
        _lastSaved.Children.Clear();
        if (saved == null) return;
        _lastSaved.Children.Add(Note($"Last export: {saved.Path}\n{saved.Format} · {saved.Frames:N0} frames · {saved.Bytes:N0} bytes"
            + (saved.Clipped > 0 ? $"\n{saved.Clipped:N0} samples clipped." : "")));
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
        _history.Children.Add(Note("Choose a revision to restore it. A new edit removes later redo steps."));
        var list = new ListView { MaxHeight = 260 };
        AutomationProperties.SetName(list, "Wave revisions");
        for (int i = 0; i < current.History.Length; i++)
            list.Items.Add($"{i + 1}. {current.History[i]}{(i == current.Index ? "   ·   Current" : "")}");
        list.SelectedIndex = current.Index;
        _history.Children.Add(list);
        _history.Children.Add(ActionButton("Restore selected revision", () => GoRevisionAsync(list.SelectedIndex)));
    }
}
