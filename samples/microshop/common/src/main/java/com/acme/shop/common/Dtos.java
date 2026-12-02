package com.acme.shop.common;

import java.util.List;

/** Messages exchanged between services. Money is always in cents. */
public final class Dtos {
    private Dtos() {}

    public record Customer(long id, String name, String tier) {}

    public record Product(String sku, String name, long priceCents, int stock) {}

    public record Line(String sku, int qty) {}

    public record OrderRequest(long customerId, List<Line> lines) {}

    public record Order(long id, long customerId, long totalCents, String status, String reason) {}

    public record PaymentRequest(long orderId, long customerId, String tier, long amountCents) {}

    public record PaymentResult(String status, String reason) {}

    public record OrderEvent(long orderId, long customerId, long totalCents, String status) {}
}
