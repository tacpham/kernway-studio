package com.acme.shop.gateway;

import jakarta.servlet.http.HttpServletRequest;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.http.HttpMethod;
import org.springframework.http.ResponseEntity;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.client.RestClient;

/** The public API: forwards /api/{service}/** to the owning service. */
@RestController
@RequestMapping("/api")
public class GatewayController {
    private final RestClient http;
    private final String orders, customers, catalog;

    public GatewayController(RestClient http,
                             @Value("${ORDER_URL:http://localhost:8083}") String orders,
                             @Value("${CUSTOMER_URL:http://localhost:8081}") String customers,
                             @Value("${CATALOG_URL:http://localhost:8082}") String catalog) {
        this.http = http;
        this.orders = orders;
        this.customers = customers;
        this.catalog = catalog;
    }

    @RequestMapping("/{area}/**")
    public ResponseEntity<String> forward(@PathVariable String area, HttpServletRequest req,
                                          @RequestBody(required = false) String body) {
        String base = switch (area) {
            case "orders" -> orders;
            case "customers" -> customers;
            case "products" -> catalog;
            default -> null;
        };
        if (base == null) {
            return ResponseEntity.notFound().build();
        }
        String path = req.getRequestURI().substring("/api".length());
        var spec = http.method(HttpMethod.valueOf(req.getMethod())).uri(base + path)
                .header("Content-Type", "application/json");
        if (body != null) {
            spec = spec.body(body);
        }
        // Pass on the status and body only: copying the upstream's hop-by-hop
        // headers (Transfer-Encoding, Connection…) would corrupt our own response.
        var upstream = spec.retrieve().toEntity(String.class);
        return ResponseEntity.status(upstream.getStatusCode())
                .header("Content-Type", "application/json")
                .body(upstream.getBody());
    }
}
