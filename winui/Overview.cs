using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Foundation;
using Line = Microsoft.UI.Xaml.Shapes.Line;
using Polygon = Microsoft.UI.Xaml.Shapes.Polygon;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private void DrawRuler()
    {
        double width = _ruler.ActualWidth;
        _ruler.Children.Clear();
        if (width < 1 || _viewEnd <= _viewStart || _clip == null) return;
        int divisions = Math.Min(_viewEnd - _viewStart, Math.Clamp((int)(width / 145), 1, 12));
        bool frames = _viewEnd - _viewStart < _clip.Rate / 10;
        for (int i = 0; i <= divisions; i++)
        {
            int frame = _viewStart + (int)Math.Round((_viewEnd - _viewStart) * (i / (double)divisions));
            double x = width * i / divisions;
            _ruler.Children.Add(new Line { X1 = x, X2 = x, Y1 = 18, Y2 = 26, Stroke = _span.Foreground, IsHitTestVisible = false });
            var label = Caption(frames ? $"{frame:N0}" : Stamp(frame));
            label.IsHitTestVisible = false;
            label.Measure(new Size(double.PositiveInfinity, 26));
            Canvas.SetLeft(label, Math.Clamp(x - label.DesiredSize.Width / 2, 0, Math.Max(0, width - label.DesiredSize.Width)));
            _ruler.Children.Add(label);
        }
    }

    private void DrawOverview()
    {
        double width = _overview.ActualWidth;
        _overview.Children.Clear();
        if (width < 1 || _overviewSamples.Length == 0 || _clip is not { Frames: > 0 }) return;
        int count = _overviewSamples[0].Length;
        double Y(int i) => Math.Clamp(_overviewSamples.Max(c => Math.Max(Math.Abs(c[i][0]), Math.Abs(c[i][1]))) * 16, .6, 16);
        var shape = new PointCollection();
        for (int i = 0; i < count; i++) shape.Add(new Point(width * (i + .5) / count, 19 - Y(i)));
        for (int i = count - 1; i >= 0; i--) shape.Add(new Point(width * (i + .5) / count, 19 + Y(i)));
        _overview.Children.Add(new Polygon { Points = shape, Fill = _span.Foreground, Opacity = .7, IsHitTestVisible = false });
        var accent = (Brush)Application.Current.Resources["PreviewAccent"];
        _viewport.Stroke = _selectionMark.Fill = accent;
        _viewport.Fill = (Brush)Application.Current.Resources["PreviewTint"];
        _cursorMark.Fill = _span.Foreground;
        double scale = width / _clip.Frames;
        Canvas.SetTop(_selectionMark, 34);
        Canvas.SetLeft(_viewport, _viewStart * scale);
        _viewport.Width = Math.Max(2, (_viewEnd - _viewStart) * scale);
        _overview.Children.Add(_viewport);
        _overview.Children.Add(_selectionMark);
        _overview.Children.Add(_cursorMark);
        DrawSelection();
    }

    private void DrawOvers(double[][] samples, double width, double top, double bottom)
    {
        var marks = new GeometryGroup();
        for (int edge = 0; edge < 2; edge++)
        {
            bool Over(int i) => edge == 0 ? samples[i][0] < -1 : samples[i][1] > 1;
            int i = 0;
            while (i < samples.Length)
            {
                if (!Over(i)) { i++; continue; }
                int first = i++;
                while (i < samples.Length && Over(i)) i++;
                marks.Children.Add(new RectangleGeometry
                {
                    Rect = new Rect(width * first / samples.Length, edge == 0 ? bottom : top,
                        Math.Max(1, width * (i - first) / samples.Length), 2)
                });
            }
        }
        if (marks.Children.Count > 0)
            _plot.Children.Add(new Microsoft.UI.Xaml.Shapes.Path
            {
                Data = marks, Fill = new SolidColorBrush(Colors.OrangeRed), IsHitTestVisible = false
            });
    }
}
