package com.acme.shop.catalog;

import org.springframework.boot.SpringApplication;
import org.springframework.boot.autoconfigure.SpringBootApplication;

/** Products, prices (cents) and stock reservations. Scans com.acme.shop so the shared trace filter and HTTP client apply. */
@SpringBootApplication(scanBasePackages = "com.acme.shop")
public class CatalogServiceApplication {
    public static void main(String[] args) {
        SpringApplication.run(CatalogServiceApplication.class, args);
    }
}
