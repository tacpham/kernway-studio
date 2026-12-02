"""Prices an order line: bulk discount, VIP discount, validation."""


def line_total(unit_cents: int, qty: int, vip: bool = False) -> int:
    if qty <= 0:
        raise ValueError("quantity must be positive")
    total = unit_cents * qty
    if qty >= 10:
        total = total * 90 // 100
    if vip:
        total -= 500
    return max(total, 0)
