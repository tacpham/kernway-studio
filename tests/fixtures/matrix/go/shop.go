// The language matrix's program (tests/language_matrix.rs): the same in every language.
package main

import "fmt"

type Order struct {
	ID       int
	Customer string
}

func total(items []int) int {
	sum := 0 // INTO
	for i := 0; i < len(items); i++ {
		sum += items[i] // LOOP
	}
	return sum
}

func main() {
	count := 3
	name := "VIP-7"
	items := []int{10, 20, 30}
	prices := map[string]int{"tea": 4}
	order := Order{ID: 7, Customer: "ann"}
	nums := [3]int{4, 5, 6}
	fmt.Println("start") // STOP
	t := total(items) // CALL
	fmt.Println(name, t, count, prices, order, nums) // AFTER
}
