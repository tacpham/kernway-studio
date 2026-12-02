package com.acme.shop.customer;

import com.acme.shop.common.Dtos.Customer;
import org.springframework.http.ResponseEntity;
import org.springframework.jdbc.core.JdbcTemplate;
import org.springframework.web.bind.annotation.*;

@RestController
@RequestMapping("/customers")
public class CustomerController {
    private final JdbcTemplate jdbc;

    public CustomerController(JdbcTemplate jdbc) {
        this.jdbc = jdbc;
    }

    @GetMapping("/{id}")
    public ResponseEntity<Customer> get(@PathVariable long id) {
        var rows = jdbc.query("SELECT id, name, tier FROM customers WHERE id = ?",
                (rs, n) -> new Customer(rs.getLong("id"), rs.getString("name"), rs.getString("tier")), id);
        return rows.isEmpty() ? ResponseEntity.notFound().build() : ResponseEntity.ok(rows.getFirst());
    }
}
