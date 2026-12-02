package com.acme.shop.order;

import org.springframework.boot.SpringApplication;
import org.springframework.boot.autoconfigure.SpringBootApplication;

/** Places orders: customer → stock → payment → event. Scans com.acme.shop so the shared trace filter and HTTP client apply. */
@SpringBootApplication(scanBasePackages = "com.acme.shop")
public class OrderServiceApplication {
    public static void main(String[] args) {
        SpringApplication.run(OrderServiceApplication.class, args);
    }
}
