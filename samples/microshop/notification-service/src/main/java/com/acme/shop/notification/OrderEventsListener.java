package com.acme.shop.notification;

import org.springframework.jdbc.core.JdbcTemplate;
import org.springframework.kafka.annotation.KafkaListener;
import org.springframework.stereotype.Component;

/** Turns order events into customer notifications. */
@Component
public class OrderEventsListener {
    private final JdbcTemplate jdbc;

    public OrderEventsListener(JdbcTemplate jdbc) {
        this.jdbc = jdbc;
    }

    @KafkaListener(topics = "order-events", groupId = "notification-service")
    public void onOrderEvent(String json) {
        long orderId = Long.parseLong(json.replaceAll(".*\"orderId\":(\\d+).*", "$1"));
        String status = json.replaceAll(".*\"status\":\"([A-Z_]+)\".*", "$1");
        String message = "CONFIRMED".equals(status)
                ? "Your order #" + orderId + " is confirmed"
                : "Your order #" + orderId + " could not be paid";
        jdbc.update("INSERT INTO notifications (order_id, message) VALUES (?, ?)", orderId, message);
    }
}
