using System;

namespace Shop;

/// <summary>Prices an order line: bulk discount, VIP discount, validation.</summary>
public static class Pricing
{
    public static long LineTotal(long unitCents, int qty, bool vip = false)
    {
        if (qty <= 0)
        {
            throw new ArgumentException("quantity must be positive");
        }
        long total = unitCents * qty;
        if (qty >= 10)
        {
            total = total * 90 / 100;
        }
        if (vip)
        {
            total -= 500;
        }
        return Math.Max(total, 0);
    }
}
