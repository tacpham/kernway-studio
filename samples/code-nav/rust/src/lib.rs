pub mod pricing;

use pricing::{line_total, Line};

/// The total of an order: the sum of its lines.
pub fn order_total(lines: &[Line]) -> f64 {
    lines.iter().map(line_total).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totals() {
        let lines = [Line { sku: "A".into(), qty: 2 }, Line { sku: "B".into(), qty: 1 }];
        assert_eq!(order_total(&lines), 2.0 * 9.5 + 20.0);
    }
}
