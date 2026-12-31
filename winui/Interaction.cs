using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;
using Windows.UI.Core;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private int SelectionAnchor => _start == _end ? _cursor : _cursor <= _start ? _end : _start;

    private void ExtendTo(int anchor, int point) =>
        FocusWave(Math.Min(anchor, point), Math.Max(anchor, point), point);

    private async void BeginDrag(object sender, PointerRoutedEventArgs args)
    {
        if (_working || _closed || _clip is not { Frames: > 0 } || _dragPointer != null || sender is not Canvas surface) return;
        var pointer = args.GetCurrentPoint(surface);
        if (pointer.Properties.IsRightButtonPressed || !surface.CapturePointer(args.Pointer)) return;
        args.Handled = true;
        _timelineFocus.Focus(FocusState.Pointer);
        _dragPointer = args.Pointer.PointerId;
        _scrubbing = surface == _ruler;
        int frame = AtFrame(pointer.Position.X);
        bool Near(int edge) => edge >= _viewStart && edge <= _viewEnd
            && Math.Abs(edge - frame) * _plot.ActualWidth <= 6 * (_viewEnd - _viewStart);
        if (_scrubbing)
        {
            _anchor = null;
            _lastScrub = -1;
            FocusWave(frame, frame, frame);
            if (_allowed && _scrubAudio.IsChecked == true) _scrubTimer.Start();
        }
        else
        {
            _anchor = args.KeyModifiers.HasFlag(VirtualKeyModifiers.Shift) ? SelectionAnchor
                : _start < _end && Near(_start) ? _end
                : _start < _end && Near(_end) ? _start : frame;
            ExtendTo(_anchor.Value, frame);
        }
        await GuardAsync(PauseForSeekAsync);
    }

    private void ContinueDrag(object sender, PointerRoutedEventArgs args)
    {
        if (_dragPointer != args.Pointer.PointerId || _working || sender is not Canvas surface) return;
        double x = args.GetCurrentPoint(surface).Position.X;
        _edge = x < 0 ? -1 : x > surface.ActualWidth ? 1 : 0;
        if (_edge == 0) _edgeTimer.Stop(); else _edgeTimer.Start();
        int point = AtFrame(x);
        if (_anchor is int anchor) ExtendTo(anchor, point);
        else if (_scrubbing) FocusWave(point, point, point);
        args.Handled = true;
    }

    private async void EndDrag(object sender, PointerRoutedEventArgs args)
    {
        if (_dragPointer != args.Pointer.PointerId || sender is not Canvas surface) return;
        bool stop = _scrubbing && _lastScrub >= 0;
        _scrubbing = false;
        _anchor = null;
        _dragPointer = null;
        _edgeTimer.Stop();
        _scrubTimer.Stop();
        surface.ReleasePointerCapture(args.Pointer);
        args.Handled = true;
        if (stop && !_closed)
            await GuardAsync(async () => await CallAsync(new { op = "endScrub", revision = Revision }));
    }

    private async Task ScrubAsync()
    {
        if (!_allowed || !_scrubbing || _working || _sendingScrub ||
            _scrubAudio.IsChecked != true || _lastScrub == _cursor) return;
        _sendingScrub = true;
        try
        {
            _lastScrub = _cursor;
            await CallAsync(new { op = "scrub", revision = Revision, frame = _cursor, monitor = _monitor.Value, consent = true });
        }
        catch
        {
            _scrubTimer.Stop();
            _scrubAudio.IsChecked = false;
            throw;
        }
        finally { _sendingScrub = false; }
    }

    private async Task ExtendEdgeAsync()
    {
        if (_edgeBusy || _working || _clip == null || _dragPointer == null || _edge == 0) return;
        int length = _viewEnd - _viewStart;
        int start = Math.Clamp(_viewStart + _edge * Math.Max(1, length / 40), 0, _clip.Frames - length);
        if (start == _viewStart) { _edgeTimer.Stop(); return; }
        _edgeBusy = true;
        try
        {
            await ViewWaveAsync(start, start + length);
            if (_dragPointer == null || _edge == 0) return;
            int point = _edge < 0 ? _viewStart : _viewEnd;
            if (_anchor is int anchor) ExtendTo(anchor, point);
            else if (_scrubbing) FocusWave(point, point, point);
        }
        finally { _edgeBusy = false; }
    }

    private void PanOverview(PointerRoutedEventArgs args)
    {
        if (_overviewPointer != args.Pointer.PointerId || _clip == null) return;
        double x = args.GetCurrentPoint(_overview).Position.X;
        double center = Math.Clamp(x / Math.Max(1, _overview.ActualWidth), 0, 1) * _clip.Frames;
        _pan.Value = Math.Clamp(Math.Round(center - (_viewEnd - _viewStart) * .5), 0, _pan.Maximum);
        args.Handled = true;
    }

    private async void WaveWheel(object sender, PointerRoutedEventArgs args)
    {
        if (_working || _clip is not { Frames: > 0 } || _dragPointer != null) return;
        var point = args.GetCurrentPoint(_plot);
        double ticks = point.Properties.MouseWheelDelta / 120d;
        if (ticks == 0) return;
        args.Handled = true;
        if (point.Properties.IsHorizontalMouseWheel || args.KeyModifiers.HasFlag(VirtualKeyModifiers.Shift))
        {
            int length = _viewEnd - _viewStart;
            int start = Math.Clamp(_viewStart - (int)Math.Round(length * ticks * .15), 0, _clip.Frames - length);
            await GuardAsync(() => ViewWaveAsync(start, start + length));
        }
        else await GuardAsync(() => ZoomAsync(Math.Clamp(Math.Pow(1.6, -ticks), .5, 2), AtFrame(point.Position.X)));
    }

    private async void WaveKeyDown(object sender, KeyRoutedEventArgs args)
    {
        if (_closed || _working || _choosingFile || _dragPointer != null || hostDialog || hostCheckingClose ||
            _clip is not { } clip || args.Handled) return;
        for (var node = args.OriginalSource as DependencyObject; node != null && node != Root;
             node = VisualTreeHelper.GetParent(node))
            if (node is TextBox or NumberBox or ComboBox or Slider or NavigationViewItem) return;
        static bool Held(VirtualKey key) =>
            (InputKeyboardSource.GetKeyStateForCurrentThread(key) & CoreVirtualKeyStates.Down) != 0;
        if (Held(VirtualKey.Menu)) return;
        var key = args.Key;
        bool shift = Held(VirtualKey.Shift);
        Func<Task>? action;
        if (Held(VirtualKey.Control))
        {
            action = key switch
            {
                VirtualKey.Z => () => HistoryAsync(shift ? 1 : -1),
                VirtualKey.Y when !shift => () => HistoryAsync(1),
                VirtualKey.A when !shift => SelectAllAsync,
                VirtualKey.C when !shift => () => EditAsync("copy"),
                VirtualKey.X when !shift => () => EditAsync("cut"),
                VirtualKey.V when !shift => () => EditAsync("paste"),
                VirtualKey.T when !shift => () => EditAsync("trim"),
                _ => null
            };
        }
        else if (key is VirtualKey.Home or VirtualKey.End or VirtualKey.Left or VirtualKey.Right)
        {
            int target = key switch
            {
                VirtualKey.Home => 0, VirtualKey.End => clip.Frames,
                VirtualKey.Left => Math.Max(0, _cursor - 1), _ => Math.Min(clip.Frames, _cursor + 1)
            };
            int anchor = shift ? SelectionAnchor : target;
            action = async () =>
            {
                await PauseForSeekAsync();
                ExtendTo(anchor, target);
                await RevealAsync(target);
            };
        }
        else
        {
            action = key switch
            {
                VirtualKey.Space when !shift => PlayWaveAsync,
                VirtualKey.Delete or VirtualKey.Back when !shift => () => EditAsync("delete"),
                VirtualKey.Escape when !shift => ClearSelectionAsync,
                VirtualKey.Number0 when !shift => () => ViewWaveAsync(0, clip.Frames),
                VirtualKey.Add or (VirtualKey)0xBB => () => ZoomAsync(.5),
                VirtualKey.Subtract or (VirtualKey)0xBD => () => ZoomAsync(2),
                _ => null
            };
        }
        if (action == null) return;
        args.Handled = true;
        if (args.KeyStatus.WasKeyDown && key is not (VirtualKey.Left or VirtualKey.Right)) return;
        await GuardAsync(action);
    }
}
