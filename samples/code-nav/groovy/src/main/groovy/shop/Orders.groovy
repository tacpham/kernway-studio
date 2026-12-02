package shop

/** Orders. */
class Orders {
    /** The total of an order: the sum of its lines. */
    static double orderTotal(List<Line> lines) {
        double total = 0
        for (Line l : lines) {
            total += Pricing.lineTotal(l)
        }
        return total
    }

    static void main(String[] args) {
        def lines = [new Line(sku: 'A', qty: 2), new Line(sku: 'B', qty: 1)]
        println "order total: ${orderTotal(lines)}"
    }
}
