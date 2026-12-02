package com.acme.shop;

import org.springframework.web.bind.annotation.*;

import java.util.List;
import java.util.Map;

@RestController
@RequestMapping("/orders")
public class OrderController {
    private final OrderService orders;

    public OrderController(OrderService orders) {
        this.orders = orders;
    }

    public record OrderRequest(long customerId, List<Line> lines) {}

    public record Line(String sku, int qty, double price) {}

    @PostMapping
    public OrderService.Order place(@RequestBody OrderRequest req) {
        return orders.place(req.customerId(), req.lines());
    }

    @GetMapping("/{customerId}")
    public List<Map<String, Object>> history(@PathVariable long customerId) {
        return orders.history(customerId);
    }
}
