#!/bin/bash
# The language matrix's program (tests/language_matrix.rs) for bash 3.2 —
# macOS's own bash, run for real: no associative arrays before bash 4.

total() {
  local sum=0 # INTO
  local i
  for ((i = 0; i < ${#items[@]}; i++)); do
    sum=$((sum + items[i])) # LOOP
  done
  t=$sum
}

count=3
name="VIP-7"
items=(10 20 30)
nums=(4 5 6)
echo "start" # STOP
total # CALL
echo "$name $t $count ${nums[0]}" # AFTER
