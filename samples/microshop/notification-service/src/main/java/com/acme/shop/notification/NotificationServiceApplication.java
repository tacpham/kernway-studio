package com.acme.shop.notification;

import org.springframework.boot.SpringApplication;
import org.springframework.boot.autoconfigure.SpringBootApplication;

/** Consumes order events and records notifications. Scans com.acme.shop so the shared trace filter and HTTP client apply. */
@SpringBootApplication(scanBasePackages = "com.acme.shop")
public class NotificationServiceApplication {
    public static void main(String[] args) {
        SpringApplication.run(NotificationServiceApplication.class, args);
    }
}
