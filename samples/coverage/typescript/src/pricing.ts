// Prices an order line: bulk discount, VIP discount, validation.
export interface Line {
  unitCents: number;
  qty: number;
  vip?: boolean;
}

export type Cents = number;

export function lineTotal({ unitCents, qty, vip = false }: Line): Cents {
  if (qty <= 0) {
    throw new Error("quantity must be positive");
  }
  let total: Cents = unitCents * qty;
  if (qty >= 10) {
    total = Math.floor((total * 90) / 100);
  }
  if (vip) {
    total -= 500;
  }
  return Math.max(total, 0);
}
