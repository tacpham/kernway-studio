namespace Shop;

/// <summary>One line of an order.</summary>
public record Line(string Sku, int Qty);

/// <summary>Prices of products.</summary>
public static class Pricing
{
    /// <summary>The unit price of a product.</summary>
    public static double PriceOf(string sku) => sku == "A" ? 9.5 : 20.0;

    /// <summary>Unit price × quantity.</summary>
    public static double LineTotal(Line line) => PriceOf(line.Sku) * line.Qty;
}
