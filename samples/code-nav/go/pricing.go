package shop

// Line is one line of an order.
type Line struct {
	Sku string
	Qty int
}

// PriceOf is the unit price of a product.
func PriceOf(sku string) float64 {
	if sku == "A" {
		return 9.5
	}
	return 20.0
}

// LineTotal is unit price × quantity.
func LineTotal(l Line) float64 {
	return PriceOf(l.Sku) * float64(l.Qty)
}
