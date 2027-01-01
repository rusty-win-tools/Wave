using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using System.Text.Json;
using Windows.Foundation;
using Windows.Globalization.NumberFormatting;
using Windows.System;
using Line = Microsoft.UI.Xaml.Shapes.Line;
using Polygon = Microsoft.UI.Xaml.Shapes.Polygon;
using Polyline = Microsoft.UI.Xaml.Shapes.Polyline;
using Rectangle = Microsoft.UI.Xaml.Shapes.Rectangle;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly Canvas _plot = new() { Height = 144, Background = new SolidColorBrush(Colors.Transparent) };
    private readonly Canvas _ruler = new() { Height = 26, Background = new SolidColorBrush(Colors.Transparent) };
    private readonly Canvas _overview = new() { Height = 38, Background = new SolidColorBrush(Colors.Transparent) };
    private readonly ContentControl _timelineFocus = new() { IsTabStop = true, HorizontalContentAlignment = HorizontalAlignment.Stretch };
    private readonly Rectangle _highlight = new() { IsHitTestVisible = false, Opacity = .24 };
    private readonly Rectangle _startGrip = new() { IsHitTestVisible = false, Width = 8, Height = 12, RadiusX = 2, RadiusY = 2 };
    private readonly Rectangle _endGrip = new() { IsHitTestVisible = false, Width = 8, Height = 12, RadiusX = 2, RadiusY = 2 };
    private readonly Rectangle _playhead = new() { IsHitTestVisible = false, Width = 2 };
    private readonly Rectangle _viewport = new() { IsHitTestVisible = false, Height = 38, StrokeThickness = 2 };
    private readonly Rectangle _cursorMark = new() { IsHitTestVisible = false, Width = 2, Height = 38 };
    private readonly Rectangle _selectionMark = new() { IsHitTestVisible = false, Height = 4 };
    private readonly NumberBox _startFrame = Number("Start frame", 0, 0, 1);
    private readonly NumberBox _endFrame = Number("End frame", 0, 0, 1);
    private readonly NumberBox _cursorFrame = Number("Cursor frame", 0, 0, 1);
    private readonly TextBlock _span = Note("");
    private readonly TextBlock _range = Note("");
    private readonly ContentControl _zoomSelection = new();
    private readonly Slider _pan = new() { Minimum = 0, Maximum = 1, StepFrequency = 1 };
    private readonly DispatcherTimer _panTimer = new() { Interval = TimeSpan.FromMilliseconds(120) };
    private readonly DispatcherTimer _edgeTimer = new() { Interval = TimeSpan.FromMilliseconds(40) };
    private readonly DispatcherTimer _scrubTimer = new() { Interval = TimeSpan.FromMilliseconds(75) };
    private readonly CheckBox _follow = new() { Content = "Follow", IsChecked = true };
    private readonly CheckBox _seconds = new() { Content = "Seconds" };
    private readonly CheckBox _scrubAudio = new() { Content = "Scrub audio" };
    private readonly Button _displayGain = new() { Content = "1× Y" };
    private double[][][] _samples = [];
    private double[][][] _overviewSamples = [];
    private ulong? _overviewRevision;
    private int _viewStart, _viewEnd, _start, _end, _cursor, _viewSerial;
    private int _gain = 1, _edge, _lastScrub = -1;
    private int? _anchor;
    private uint? _dragPointer, _overviewPointer;
    private bool _settingRange, _settingPan, _scrubbing, _sendingScrub, _edgeBusy;

    private FrameworkElement BuildTimeline()
    {
        AutomationProperties.SetName(_plot, "Waveform. Drag to select or enter frame numbers below.");
        AutomationProperties.SetName(_pan, "Scroll visible audio range");
        AutomationProperties.SetName(_timelineFocus, "Timeline. Left and right move by a frame. Shift extends a selection. Space plays or pauses.");
        AutomationProperties.SetName(_ruler, "Time ruler. Drag to seek, or enable Scrub audio to hear short bursts.");
        AutomationProperties.SetName(_overview, "Overview. Drag to pan a zoomed timeline.");
        ToolTipService.SetToolTip(_displayGain, "Magnify the waveform without affecting audio.");
        ToolTipService.SetToolTip(_ruler, "Drag to seek. Turn on Scrub audio to hear short bursts.");
        ToolTipService.SetToolTip(_overview, "Drag to pan the visible range.");
        _displayGain.Click += (_, _) =>
        {
            _gain = _gain == 8 ? 1 : _gain * 2;
            _displayGain.Content = $"{_gain}× Y";
            DrawWave();
        };
        _scrubAudio.Click += async (_, _) =>
        {
            if (_scrubAudio.IsChecked != true) return;
            _scrubAudio.IsChecked = false;
            await GuardAsync(async () => _scrubAudio.IsChecked = await AllowListeningAsync());
        };
        _seconds.Click += (_, _) => FocusWave(_start, _end, _cursor);
        _plot.SizeChanged += (_, _) => DrawWave();
        _overview.SizeChanged += (_, _) => DrawOverview();
        _ruler.SizeChanged += (_, _) => DrawRuler();
        _plot.ActualThemeChanged += (_, _) => DrawWave();
        foreach (var surface in new[] { _plot, _ruler })
        {
            surface.PointerPressed += BeginDrag;
            surface.PointerMoved += ContinueDrag;
            surface.PointerReleased += EndDrag;
            surface.PointerCaptureLost += EndDrag;
            surface.PointerCanceled += EndDrag;
            surface.PointerWheelChanged += WaveWheel;
        }
        _plot.DoubleTapped += async (_, _) => await GuardAsync(SelectAllAsync);
        _overview.PointerPressed += (_, args) =>
        {
            if (_working || _clip is not { Frames: > 0 } || !_overview.CapturePointer(args.Pointer)) return;
            _overviewPointer = args.Pointer.PointerId;
            PanOverview(args);
        };
        _overview.PointerMoved += (_, args) => PanOverview(args);
        _overview.PointerReleased += (_, args) =>
        {
            PanOverview(args);
            _overview.ReleasePointerCapture(args.Pointer);
        };
        _overview.PointerCaptureLost += (_, _) => _overviewPointer = null;
        _scrubTimer.Tick += async (_, _) => await GuardAsync(ScrubAsync);
        _edgeTimer.Tick += async (_, _) => await GuardAsync(ExtendEdgeAsync);
        foreach (var box in new[] { _cursorFrame, _startFrame, _endFrame })
        {
            AttachFrameDrag(box);
            box.ValueChanged += async (_, args) =>
            {
                if (_settingRange || _clip == null) return;
                if (_working || !double.IsFinite(args.NewValue)) { FocusWave(_start, _end, _cursor); return; }
                int frame = (int)Math.Round(args.NewValue * (_seconds.IsChecked == true ? _clip.Rate : 1));
                if (box == _cursorFrame) FocusWave(_start, _end, frame);
                else if (box == _startFrame) FocusWave(frame, Math.Max(frame, _end), frame);
                else FocusWave(Math.Min(frame, _start), frame, frame);
                await GuardAsync(async () =>
                {
                    await PauseForSeekAsync();
                    await RevealAsync(_cursor);
                });
            };
        }
        _pan.ValueChanged += (_, _) =>
        {
            if (_settingPan || _working) return;
            _panTimer.Stop();
            _panTimer.Start();
        };
        _panTimer.Tick += async (_, _) =>
        {
            _panTimer.Stop();
            int start = (int)_pan.Value;
            if (!_working) await GuardAsync(() => ViewWaveAsync(start, start + _viewEnd - _viewStart));
        };
        Button ZoomButton(string text, string description, Func<Task> action)
        {
            var button = ActionButton(text, action);
            AutomationProperties.SetName(button, description);
            ToolTipService.SetToolTip(button, description);
            return button;
        }
        _zoomSelection.Content = ZoomButton("Selection", "Zoom to selection", () => ViewWaveAsync(_start, _end));
        _timelineFocus.Content = WaveStack(_ruler, _plot, _overview);
        _range.TextAlignment = TextAlignment.Right;
        var zoom = RustyUi.Toolbar(
            ZoomButton("−", "Zoom out", () => ZoomAsync(2)), ZoomButton("+", "Zoom in", () => ZoomAsync(.5)),
            ZoomButton("Fit", "Fit the whole clip (0)", () => ViewWaveAsync(0, _clip?.Frames ?? 0)),
            _zoomSelection, ZoomButton("1:1", "One frame per screen point", OneToOneAsync), _displayGain,
            ActionButton("Select all", SelectAllAsync), ActionButton("Deselect", ClearSelectionAsync));
        var positions = RustyUi.Tiles(new[] { _cursorFrame, _startFrame, _endFrame }, 152, 3);
        var navigation = RustyUi.Toolbar(_seconds, _follow, _scrubAudio);
        return WaveStack(_timelineFocus, _pan, RustyUi.Pair(_span, _range, 505), zoom, positions, navigation,
            Note("Drag to select or adjust an edge. Shift+click extends. Wheel zooms; Shift+wheel pans. Drag number labels to move by frames."));
    }

    private void AttachFrameDrag(NumberBox box)
    {
        var label = Caption("");
        ToolTipService.SetToolTip(label, "Drag left or right to adjust by single frames.");
        box.Header = label;
        uint? pointer = null;
        double origin = 0;
        int start = 0;
        label.PointerPressed += async (_, args) =>
        {
            if (_working || _closed || _clip == null || pointer != null || _dragPointer != null) return;
            var point = args.GetCurrentPoint(Root);
            if (point.Properties.IsRightButtonPressed || !label.CapturePointer(args.Pointer)) return;
            pointer = args.Pointer.PointerId;
            origin = point.Position.X;
            start = box == _cursorFrame ? _cursor : box == _startFrame ? _start : _end;
            args.Handled = true;
            await GuardAsync(PauseForSeekAsync);
        };
        label.PointerMoved += (_, args) =>
        {
            if (_working || _clip == null || pointer != args.Pointer.PointerId) return;
            double frames = Math.Clamp(start + Math.Round(args.GetCurrentPoint(Root).Position.X - origin), 0, _clip.Frames);
            box.Value = frames / (_seconds.IsChecked == true ? _clip.Rate : 1);
            args.Handled = true;
        };
        label.PointerReleased += (_, args) =>
        {
            if (pointer == args.Pointer.PointerId) label.ReleasePointerCapture(args.Pointer);
        };
        label.PointerCaptureLost += (_, _) => pointer = null;
    }

    private async Task PauseForSeekAsync()
    {
        if (!_playing) return;
        SetPlayback(false);
        await CallAsync(new { op = "pause" });
    }

    private async Task SelectAllAsync()
    {
        if (_working || _clip == null) return;
        await PauseForSeekAsync();
        FocusWave(0, _clip.Frames, _clip.Frames);
    }

    private async Task ClearSelectionAsync()
    {
        await PauseForSeekAsync();
        FocusWave(_cursor, _cursor, _cursor);
    }

    private int AtFrame(double x) => _viewStart +
        (int)Math.Round(Math.Clamp(x / Math.Max(1, _plot.ActualWidth), 0, 1) * (_viewEnd - _viewStart));

    private void FocusWave(int start, int end, int cursor)
    {
        if (_clip == null) return;
        int frames = _clip.Frames;
        int selected = _end - _start;
        _start = Math.Clamp(start, 0, frames);
        _end = Math.Clamp(end, _start, frames);
        _cursor = Math.Clamp(cursor, 0, frames);
        if (_start == _end) _start = _end = _cursor;
        _settingRange = true;
        bool seconds = _seconds.IsChecked == true;
        double scale = seconds ? _clip.Rate : 1;
        void Position(NumberBox box, int frame, string label)
        {
            string header = $"{label} ({(seconds ? "s" : "frames")})";
            if (box.Header is TextBlock title && title.Text != header)
            {
                title.Text = header;
                AutomationProperties.SetName(box, header);
                box.NumberFormatter = new DecimalFormatter { FractionDigits = seconds ? 6 : 0, IntegerDigits = 1 };
            }
            box.SmallChange = 1 / scale;
            box.Maximum = frames / scale;
            box.Value = frame / scale;
        }
        Position(_cursorFrame, _cursor, "Cursor");
        Position(_startFrame, _start, "Start");
        Position(_endFrame, _end, "End · exclusive");
        _settingRange = false;
        _selectionOnly.IsEnabled = _end > _start;
        if (_end == _start) _selectionOnly.IsChecked = false;
        _selectedCommands.IsEnabled = _learnPrint.IsEnabled = _zoomSelection.IsEnabled = _start < _end;
        _trimSelection.IsEnabled = _end - _start < frames;
        _pasteSelection.IsEnabled = _clip.Clipboard != null;
        if (!_playing || selected != _end - _start) ShowConversion();
        _clock.Text = Stamp(_cursor);
        DrawSelection();
    }

    private Task ZoomAsync(double scale, int? anchor = null)
    {
        if (_clip == null || _clip.Frames == 0) return Task.CompletedTask;
        int length = Math.Clamp((int)Math.Round((_viewEnd - _viewStart) * scale), 1, _clip.Frames);
        int center = anchor ?? _cursor;
        double fraction = center >= _viewStart && center <= _viewEnd
            ? (center - _viewStart) / (double)Math.Max(1, _viewEnd - _viewStart) : .5;
        int start = Math.Clamp(center - (int)Math.Round(fraction * length), 0, _clip.Frames - length);
        return ViewWaveAsync(start, start + length);
    }

    private Task OneToOneAsync()
    {
        if (_clip is not { Frames: > 0 }) return Task.CompletedTask;
        int length = Math.Clamp((int)Math.Round(_plot.ActualWidth), 1, _clip.Frames);
        int start = Math.Clamp(_cursor - length / 2, 0, _clip.Frames - length);
        return ViewWaveAsync(start, start + length);
    }

    private Task RevealAsync(int frame)
    {
        if (_clip == null || frame >= _viewStart && frame <= _viewEnd) return Task.CompletedTask;
        int length = _viewEnd - _viewStart;
        int start = Math.Clamp(frame - length / 4, 0, Math.Max(0, _clip.Frames - length));
        return ViewWaveAsync(start, start + length);
    }

    private async Task ViewWaveAsync(int start, int end)
    {
        if (_clip == null) return;
        int serial = ++_viewSerial;
        var clip = _clip;
        int from = Math.Clamp(start, 0, Math.Max(0, clip.Frames - 1));
        int to = Math.Min(clip.Frames, Math.Max(from + 1, end));
        double[][][] samples = [];
        double[][][] overview = [];
        if (clip.Frames > 0)
        {
            int columns = Math.Clamp((int)Math.Ceiling(_plot.ActualWidth), 1024, 4096);
            var response = await CallAsync(new { op = "waveform", revision = clip.Revision, from, to, columns });
            samples = response.Deserialize<double[][][]>() ?? [];
            if (_overviewRevision == clip.Revision) overview = _overviewSamples;
            else if (from == 0 && to == clip.Frames) overview = samples;
            else
            {
                var whole = await CallAsync(new { op = "waveform", revision = clip.Revision, from = 0, to = clip.Frames });
                overview = whole.Deserialize<double[][][]>() ?? [];
            }
        }
        if (serial != _viewSerial || _clip.Revision != clip.Revision) return;
        _samples = samples;
        _overviewSamples = overview;
        _overviewRevision = clip.Revision;
        _viewStart = from;
        _viewEnd = to;
        _settingPan = true;
        int extra = clip.Frames - (to - from);
        _pan.Maximum = Math.Max(1, extra);
        _pan.Value = from;
        _pan.Visibility = ShowIf(extra > 0);
        _settingPan = false;
        DrawWave();
    }

    private void DrawWave()
    {
        double width = _plot.ActualWidth;
        if (width <= 0 || _clip == null) return;
        _plot.Children.Clear();
        DrawOverview();
        DrawRuler();
        if (_samples.Length == 0)
        {
            _plot.Children.Add(Note("Timeline is empty. Paste audio, insert silence or undo."));
            DrawSelection();
            return;
        }
        var accent = (Brush)Application.Current.Resources["PreviewAccent"];
        var foreground = _span.Foreground;
        double height = _plot.Height / _samples.Length;
        for (int channel = 0; channel < _samples.Length; channel++)
        {
            var samples = _samples[channel];
            double middle = (channel + .5) * height;
            double Y(double sample) => middle - Math.Clamp(sample * _gain, -1, 1) * (height / 2 - 4);
            _plot.Children.Add(new Line { X1 = 0, Y1 = middle, X2 = width, Y2 = middle,
                Stroke = foreground, Opacity = .4, IsHitTestVisible = false });
            var points = new PointCollection();
            bool precise = samples.Length == _viewEnd - _viewStart;
            double step = width / samples.Length;
            double X(int i) => (i + .5) * step;
            if (precise) points.Add(new Point(0, Y(samples[0][0])));
            for (int i = 0; i < samples.Length; i++)
                points.Add(new Point(X(i), Y(samples[i][1]) - (precise ? 0 : .5)));
            if (precise)
            {
                points.Add(new Point(width, Y(samples[^1][1])));
                _plot.Children.Add(new Polyline { Points = points, Stroke = accent, StrokeThickness = 1.5, IsHitTestVisible = false });
            }
            else
            {
                for (int i = samples.Length - 1; i >= 0; i--) points.Add(new Point(X(i), Y(samples[i][0]) + .5));
                _plot.Children.Add(new Polygon { Points = points, Fill = accent, Stroke = accent,
                    StrokeThickness = 1, Opacity = .88, IsHitTestVisible = false });
            }
            DrawOvers(samples, width, channel * height + 1, (channel + 1) * height - 2);
            var lane = Caption(_samples.Length == 1 ? "Mono" : channel == 0 ? "L" : "R");
            lane.IsHitTestVisible = false;
            Canvas.SetTop(lane, channel * height);
            _plot.Children.Add(lane);
        }
        _highlight.Fill = accent;
        _startGrip.Fill = _endGrip.Fill = _playhead.Fill = _file.Foreground;
        _playhead.Height = _highlight.Height = _plot.Height;
        Canvas.SetTop(_endGrip, _plot.Height - _endGrip.Height);
        _plot.Children.Add(_highlight);
        _plot.Children.Add(_playhead);
        _plot.Children.Add(_startGrip);
        _plot.Children.Add(_endGrip);
        DrawSelection();
    }

    private void DrawSelection()
    {
        double X(int frame) => Math.Clamp((frame - _viewStart) / (double)Math.Max(1, _viewEnd - _viewStart), 0, 1) * _plot.ActualWidth;
        void PlaceGrip(Rectangle grip, int frame)
        {
            grip.Visibility = ShowIf(_start < _end && frame >= _viewStart && frame <= _viewEnd);
            Canvas.SetLeft(grip, Math.Clamp(X(frame) - grip.Width / 2, 0, Math.Max(0, _plot.ActualWidth - grip.Width)));
        }
        PlaceGrip(_startGrip, _start);
        PlaceGrip(_endGrip, _end);
        Canvas.SetLeft(_highlight, X(_start));
        _highlight.Width = Math.Max(0, X(_end) - X(_start));
        Canvas.SetLeft(_playhead, Math.Min(X(_cursor), Math.Max(0, _plot.ActualWidth - _playhead.Width)));
        _playhead.Visibility = ShowIf(_cursor >= _viewStart && _cursor <= _viewEnd);
        double overviewScale = _overview.ActualWidth / Math.Max(1, _clip?.Frames ?? 0);
        Canvas.SetLeft(_selectionMark, _start * overviewScale);
        _selectionMark.Width = (_end - _start) * overviewScale;
        Canvas.SetLeft(_cursorMark, _cursor * overviewScale);
        _span.Text = $"View  {Stamp(_viewStart)} – {Stamp(_viewEnd)}";
        string selection = _end == _start ? "No selection"
            : $"Selected  {Stamp(_end - _start)} · {_end - _start:N0} frames";
        if (_range.Text == selection) return;
        _range.Text = selection;
        _editRange.Text = _end > _start ? selection : "Select audio on the waveform or enter a start and end. End is exclusive.";
        _effectRange.Text = _noiseRange.Text = _end > _start ? selection : "Target: whole clip";
    }
}
