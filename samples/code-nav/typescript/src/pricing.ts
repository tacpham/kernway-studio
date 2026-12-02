/** One line of an order. */
export interface Line {
  sku: string;
  qty: number;
}

/** The unit price of a product. */
export function priceOf(sku: string): number {
  return sku === "A" ? 9.5 : 20.0;
}

/** Unit price × quantity. */
export function lineTotal(line: Line): number {
  return priceOf(line.sku) * line.qty;
}
