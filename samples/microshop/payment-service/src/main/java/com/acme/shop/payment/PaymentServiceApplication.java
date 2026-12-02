package com.acme.shop.payment;

import org.springframework.boot.SpringApplication;
import org.springframework.boot.autoconfigure.SpringBootApplication;

/** Authorises payments by customer tier. Scans com.acme.shop so the shared trace filter and HTTP client apply. */
@SpringBootApplication(scanBasePackages = "com.acme.shop")
public class PaymentServiceApplication {
    public static void main(String[] args) {
        SpringApplication.run(PaymentServiceApplication.class, args);
    }
}
