// Prices an order line: bulk discount, VIP discount, validation.
export function lineTotal(unitCents, qty, vip = false) {
  if (qty <= 0) {
    throw new Error("quantity must be positive");
  }
  let total = unitCents * qty;
  if (qty >= 10) {
    total = Math.floor((total * 90) / 100);
  }
  if (vip) {
    total -= 500;
  }
  return Math.max(total, 0);
}
