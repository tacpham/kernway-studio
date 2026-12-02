using Shop;
using Xunit;

namespace Shop.Tests;

public class PricingTests
{
    [Fact]
    public void SmallOrderPaysFullPrice() => Assert.Equal(3000, Pricing.LineTotal(1000, 3));

    [Fact]
    public void BulkOrderGetsTenPercentOff() => Assert.Equal(9000, Pricing.LineTotal(1000, 10));
}
