package com.acme.shop;

import org.springframework.jdbc.core.JdbcTemplate;
import org.springframework.stereotype.Service;

import java.util.List;
import java.util.Map;
import java.util.concurrent.atomic.AtomicLong;

@Service
public class OrderService {
    private final AtomicLong ids = new AtomicLong(1000);
    private final double vipDiscount = 0.10;
    private final JdbcTemplate jdbc;

    public OrderService(JdbcTemplate jdbc) {
        this.jdbc = jdbc;
    }

    public record Order(long id, long customerId, double total, String status) {}

    public Order place(long customerId, List<OrderController.Line> lines) {
        double subtotal = 0;
        for (OrderController.Line line : lines) {
            subtotal += line.qty() * line.price();
        }
        double discount = customerId < 100 ? subtotal * vipDiscount : 0;
        double total = subtotal - discount;
        long id = ids.incrementAndGet();
        String status = total > 500 ? "REVIEW" : "CONFIRMED";
        jdbc.update("INSERT INTO orders (id, customer_id, total, status) VALUES (?, ?, ?, ?)", id, customerId, total, status);
        return new Order(id, customerId, total, status);
    }

    public List<Map<String, Object>> history(long customerId) {
        return jdbc.queryForList("SELECT id, total, status FROM orders WHERE customer_id = ? ORDER BY id", customerId);
    }
}
