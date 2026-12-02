package com.acme.shop.order;

import com.acme.shop.common.Dtos.*;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.jdbc.core.JdbcTemplate;
import org.springframework.kafka.core.KafkaTemplate;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.client.RestClient;

@RestController
@RequestMapping("/orders")
public class OrderController {
    private final JdbcTemplate jdbc;
    private final RestClient http;
    private final KafkaTemplate<String, String> kafka;
    private final String customers, catalog, payments;

    public OrderController(JdbcTemplate jdbc, RestClient http, KafkaTemplate<String, String> kafka,
                           @Value("${CUSTOMER_URL:http://localhost:8081}") String customers,
                           @Value("${CATALOG_URL:http://localhost:8082}") String catalog,
                           @Value("${PAYMENT_URL:http://localhost:8084}") String payments) {
        this.jdbc = jdbc;
        this.http = http;
        this.kafka = kafka;
        this.customers = customers;
        this.catalog = catalog;
        this.payments = payments;
    }

    @PostMapping
    public Order place(@RequestBody OrderRequest req) {
        Customer customer = http.get().uri(customers + "/customers/{id}", req.customerId()).retrieve().body(Customer.class);
        long total = 0;
        for (Line line : req.lines()) {
            Product p = http.get().uri(catalog + "/products/{sku}", line.sku()).retrieve().body(Product.class);
            http.post().uri(catalog + "/products/{sku}/reserve?qty={qty}", line.sku(), line.qty()).retrieve().toBodilessEntity();
            total += p.priceCents() * line.qty();
        }
        if ("gold".equals(customer.tier())) {
            total = total * 90 / 100; // gold customers: 10% off
        }
        long id = jdbc.queryForObject("SELECT nextval('order_ids')", Long.class);
        PaymentResult pay = http.post().uri(payments + "/payments")
                .body(new PaymentRequest(id, customer.id(), customer.tier(), total))
                .retrieve().body(PaymentResult.class);
        String status = "APPROVED".equals(pay.status()) ? "CONFIRMED" : "PAYMENT_DECLINED";
        jdbc.update("INSERT INTO orders (id, customer_id, total_cents, status, reason) VALUES (?, ?, ?, ?, ?)",
                id, customer.id(), total, status, pay.reason());
        kafka.send("order-events", String.valueOf(id),
                "{\"orderId\":" + id + ",\"customerId\":" + customer.id() + ",\"totalCents\":" + total + ",\"status\":\"" + status + "\"}");
        return new Order(id, customer.id(), total, status, pay.reason());
    }

    @GetMapping("/{id}")
    public Order get(@PathVariable long id) {
        return jdbc.queryForObject("SELECT id, customer_id, total_cents, status, reason FROM orders WHERE id = ?",
                (rs, n) -> new Order(rs.getLong(1), rs.getLong(2), rs.getLong(3), rs.getString(4), rs.getString(5)), id);
    }
}
