package shop

// OrderTotal is the sum of the lines of an order.
func OrderTotal(lines []Line) float64 {
	total := 0.0
	for _, l := range lines {
		total += LineTotal(l)
	}
	return total
}
