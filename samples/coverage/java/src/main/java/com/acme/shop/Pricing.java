package com.acme.shop;

/** Prices an order line: bulk discount, VIP discount, validation. */
public final class Pricing {
    private Pricing() {}

    public static long lineTotal(long unitCents, int qty, boolean vip) {
        if (qty <= 0) {
            throw new IllegalArgumentException("quantity must be positive");
        }
        long total = unitCents * qty;
        if (qty >= 10) {
            total = total * 90 / 100;
        }
        if (vip) {
            total -= 500;
        }
        return Math.max(total, 0);
    }
}
