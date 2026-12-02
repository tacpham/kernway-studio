package com.acme;

import java.math.BigDecimal;
import java.util.ArrayList;
import java.util.List;

public class OrderService {
    private final String region = "eu-west";
    private int placed = 0;

    public record Cart(long userId, List<Integer> items) {}

    public BigDecimal place(Cart cart) {
        BigDecimal total = BigDecimal.ZERO;
        for (Integer price : cart.items()) {
            total = total.add(BigDecimal.valueOf(price));
        }
        placed++;
        String label = "order#" + placed;
        return total;
    }

    public static void main(String[] args) throws Exception {
        OrderService svc = new OrderService();
        while (true) {
            List<Integer> items = new ArrayList<>(List.of(10, 20, 30));
            Cart cart = new Cart(1042L, items);
            BigDecimal t = svc.place(cart);
            Thread.sleep(200);
        }
    }
}
