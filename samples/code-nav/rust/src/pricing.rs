/// One line of an order.
pub struct Line {
    pub sku: String,
    pub qty: u32,
}

/// Something that has a price.
pub trait Priced {
    fn price(&self) -> f64;
}

impl Priced for Line {
    fn price(&self) -> f64 {
        price_of(&self.sku)
    }
}

/// The unit price of a product.
pub fn price_of(sku: &str) -> f64 {
    match sku {
        "A" => 9.5,
        _ => 20.0,
    }
}

/// Unit price × quantity.
pub fn line_total(line: &Line) -> f64 {
    price_of(&line.sku) * line.qty as f64
}
