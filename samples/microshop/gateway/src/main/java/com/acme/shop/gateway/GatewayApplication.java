package com.acme.shop.gateway;

import org.springframework.boot.SpringApplication;
import org.springframework.boot.autoconfigure.SpringBootApplication;

/** Entry point: routes /api/* to the services. Scans com.acme.shop so the shared trace filter and HTTP client apply. */
@SpringBootApplication(scanBasePackages = "com.acme.shop")
public class GatewayApplication {
    public static void main(String[] args) {
        SpringApplication.run(GatewayApplication.class, args);
    }
}
