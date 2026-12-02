namespace Shop.Core;

/// <summary>A line of an order: product and quantity.</summary>
public record OrderLine(string Sku, int Qty);

/// <summary>A priced order.</summary>
public record Quote(int CustomerId, string Tier, decimal Subtotal, decimal Total);

/// <summary>
/// Prices orders. Gold customers get 10% off, silver 5%.
///
/// There is a deliberate bug for debugging practice: discounts never apply.
/// (Spoiler: look at the type of <c>percent</c>.)
/// </summary>
public static class Pricing
{
    static readonly Dictionary<string, decimal> Prices = new()
    {
        ["KB-01"] = 129.00m,  // keyboard
        ["MS-02"] = 49.90m,   // mouse
        ["MON-27"] = 329.00m, // monitor
    };

    static readonly Dictionary<int, string> Tiers = new() { [1] = "gold", [2] = "silver", [3] = "basic", [7] = "gold" };

    public static string TierOf(int customerId) => Tiers.TryGetValue(customerId, out var t) ? t : "basic";

    public static Quote Price(int customerId, IReadOnlyList<OrderLine> lines)
    {
        decimal subtotal = 0;
        foreach (var line in lines)
        {
            if (!Prices.TryGetValue(line.Sku, out var price))
                throw new KeyNotFoundException($"unknown product {line.Sku}");
            subtotal += price * line.Qty;
        }
        var tier = TierOf(customerId);
        int percent = tier switch { "gold" => 10, "silver" => 5, _ => 0 };
        decimal total = subtotal * (1 - percent / 100);
        return new Quote(customerId, tier, subtotal, Math.Round(total, 2));
    }
}
