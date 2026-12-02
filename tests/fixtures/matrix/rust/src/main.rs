// The language matrix's program (tests/language_matrix.rs): the same in every language.
use std::collections::HashMap;

#[derive(Debug)]
struct Order {
    id: i32,
    customer: String,
}

fn total(items: &[i32]) -> i32 {
    let mut sum = 0; // INTO
    for i in 0..items.len() {
        sum += items[i]; // LOOP
    }
    sum
}

fn main() {
    let count = 3;
    let name = String::from("VIP-7");
    let items = vec![10, 20, 30];
    let mut prices = HashMap::new();
    prices.insert("tea", 4);
    let order = Order { id: 7, customer: String::from("ann") };
    let nums = [4, 5, 6];
    println!("start"); // STOP
    let t = total(&items); // CALL
    println!("{} {} {} {:?} {:?} {}", name, t, count, prices, order, order.id); let _ = nums; // AFTER
}
