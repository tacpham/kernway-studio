package shop;

import java.util.List;

/** Orders. */
public final class Orders {
    private Orders() {}

    /** The total of an order: the sum of its lines. */
    public static double orderTotal(List<Line> lines) {
        return lines.stream().mapToDouble(Pricing::lineTotal).sum();
    }
}
