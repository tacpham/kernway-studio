// Package coverageshop prices an order line: bulk discount, VIP discount, validation.
package coverageshop

import "errors"

func LineTotal(unitCents, qty int64, vip bool) (int64, error) {
	if qty <= 0 {
		return 0, errors.New("quantity must be positive")
	}
	total := unitCents * qty
	if qty >= 10 {
		total = total * 90 / 100
	}
	if vip {
		total -= 500
	}
	if total < 0 {
		total = 0
	}
	return total, nil
}
