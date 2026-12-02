package shop

/** One line of an order. */
class Line {
    String sku
    int qty
}

/** Prices of products. */
class Pricing {
    /** The unit price of a product. */
    static double priceOf(String sku) {
        return sku == 'A' ? 9.5 : 20.0
    }

    /** Unit price × quantity. (groovy-language-server resolves qualified calls only: `Pricing.priceOf`.) */
    static double lineTotal(Line line) {
        return Pricing.priceOf(line.sku) * line.qty
    }
}
