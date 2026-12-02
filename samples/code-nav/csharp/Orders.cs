namespace Shop;

/// <summary>Orders.</summary>
public static class Orders
{
    /// <summary>The total of an order: the sum of its lines.</summary>
    public static double OrderTotal(IEnumerable<Line> lines) => lines.Sum(Pricing.LineTotal);
}
