package shop;

/** Prices of products. */
public final class Pricing {
    private Pricing() {}

    /** The unit price of a product. */
    public static double priceOf(String sku) {
        return "A".equals(sku) ? 9.5 : 20.0;
    }

    /** Unit price × quantity. */
    public static double lineTotal(Line line) {
        return priceOf(line.sku()) * line.qty();
    }
}
