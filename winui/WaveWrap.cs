using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.Foundation;

namespace RustyPreview;

internal sealed partial class WaveWrap : Panel
{
    private const double Gap = 8;

    protected override Size MeasureOverride(Size availableSize) => LayoutItems(availableSize.Width, false);

    protected override Size ArrangeOverride(Size finalSize)
    {
        LayoutItems(finalSize.Width, true);
        return finalSize;
    }

    private Size LayoutItems(double width, bool arrange)
    {
        double x = 0, y = 0, row = 0, used = 0;
        foreach (var child in Children)
        {
            if (child.Visibility == Visibility.Collapsed) continue;
            if (!arrange) child.Measure(new Size(width, double.PositiveInfinity));
            var size = child.DesiredSize;
            if (x > 0 && x + size.Width > width)
            {
                x = 0;
                y += row + Gap;
                row = 0;
            }
            if (arrange) child.Arrange(new Rect(x, y, size.Width, size.Height));
            used = Math.Max(used, x + size.Width);
            row = Math.Max(row, size.Height);
            x += size.Width + Gap;
        }
        return new Size(used, y + row);
    }
}
