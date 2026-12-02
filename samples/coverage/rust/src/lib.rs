//! Prices an order line: bulk discount, VIP discount, validation.

pub fn line_total(unit_cents: i64, qty: i64, vip: bool) -> Result<i64, String> {
    if qty <= 0 {
        return Err("quantity must be positive".into());
    }
    let mut total = unit_cents * qty;
    if qty >= 10 {
        total = total * 90 / 100;
    }
    if vip {
        total -= 500;
    }
    Ok(total.max(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_order_pays_full_price() {
        assert_eq!(line_total(1000, 3, false), Ok(3000));
    }

    #[test]
    fn bulk_order_gets_ten_percent_off() {
        assert_eq!(line_total(1000, 10, false), Ok(9000));
    }
}
