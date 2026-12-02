package com.acme.shop;

import static org.junit.jupiter.api.Assertions.assertEquals;

import org.junit.jupiter.api.Test;

class PricingTest {
    @Test
    void smallOrderPaysFullPrice() {
        assertEquals(3000, Pricing.lineTotal(1000, 3, false));
    }

    @Test
    void bulkOrderGetsTenPercentOff() {
        assertEquals(9000, Pricing.lineTotal(1000, 10, false));
    }
}
