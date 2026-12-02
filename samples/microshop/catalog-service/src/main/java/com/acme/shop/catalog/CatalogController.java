package com.acme.shop.catalog;

import com.acme.shop.common.Dtos.Product;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.jdbc.core.JdbcTemplate;
import org.springframework.web.bind.annotation.*;

@RestController
@RequestMapping("/products")
public class CatalogController {
    private final JdbcTemplate jdbc;

    public CatalogController(JdbcTemplate jdbc) {
        this.jdbc = jdbc;
    }

    @GetMapping("/{sku}")
    public ResponseEntity<Product> get(@PathVariable String sku) {
        var rows = jdbc.query("SELECT sku, name, price_cents, stock FROM products WHERE sku = ?",
                (rs, n) -> new Product(rs.getString("sku"), rs.getString("name"), rs.getLong("price_cents"), rs.getInt("stock")), sku);
        return rows.isEmpty() ? ResponseEntity.notFound().build() : ResponseEntity.ok(rows.getFirst());
    }

    /** Reserve stock; 409 when there is not enough. */
    @PostMapping("/{sku}/reserve")
    public ResponseEntity<Void> reserve(@PathVariable String sku, @RequestParam int qty) {
        int updated = jdbc.update("UPDATE products SET stock = stock - ? WHERE sku = ? AND stock >= ?", qty, sku, qty);
        return updated == 1 ? ResponseEntity.ok().build() : ResponseEntity.status(HttpStatus.CONFLICT).build();
    }
}
