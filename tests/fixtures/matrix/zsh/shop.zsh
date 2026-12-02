#!/bin/zsh
# The language matrix's zsh program (tests/language_matrix.rs): zsh's own
# concepts (arrays start at 1, maps are `typeset -A`); what each must look
# like is concepts.json next to this file.

total() {
  local sum=0 # INTO
  local i
  for ((i = 1; i <= ${#items}; i++)); do
    sum=$((sum + items[i])) # LOOP
  done
  t=$sum
}

count=3
typeset -i qty=2+3
name="VIP-7"
items=(10 20 30)
typeset -A prices
prices=(tea 4)
typeset -A order
order=(id 7 customer ann)
nums=(4 5 6)
first=${items[1]}
echo "start" # STOP
total # CALL
echo "$name $t $count $qty ${prices[tea]} ${order[customer]} ${nums[1]} $first" # AFTER
