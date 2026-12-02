package com.acme.shop.payment;

import com.acme.shop.common.Dtos.PaymentRequest;
import com.acme.shop.common.Dtos.PaymentResult;
import org.springframework.jdbc.core.JdbcTemplate;
import org.springframework.web.bind.annotation.*;

import java.util.Map;

@RestController
@RequestMapping("/payments")
public class PaymentController {
    /** Spending limit per order by customer tier (in dollars). */
    private static final Map<String, Long> LIMITS = Map.of("basic", 500L, "gold", 5_000L);

    private final JdbcTemplate jdbc;

    public PaymentController(JdbcTemplate jdbc) {
        this.jdbc = jdbc;
    }

    @PostMapping
    public PaymentResult authorize(@RequestBody PaymentRequest req) {
        long limit = LIMITS.getOrDefault(req.tier(), 0L);
        PaymentResult result = req.amountCents() > limit
                ? new PaymentResult("DECLINED", "over the " + req.tier() + " limit")
                : new PaymentResult("APPROVED", null);
        jdbc.update("INSERT INTO payments (order_id, customer_id, amount_cents, status, reason) VALUES (?, ?, ?, ?, ?)",
                req.orderId(), req.customerId(), req.amountCents(), result.status(), result.reason());
        return result;
    }
}
