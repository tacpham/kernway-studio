package coverageshop

import "testing"

func TestSmallOrderPaysFullPrice(t *testing.T) {
	if got, _ := LineTotal(1000, 3, false); got != 3000 {
		t.Fatalf("got %d", got)
	}
}

func TestBulkOrderGetsTenPercentOff(t *testing.T) {
	if got, _ := LineTotal(1000, 10, false); got != 9000 {
		t.Fatalf("got %d", got)
	}
}
