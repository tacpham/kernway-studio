#!/bin/bash
# The language matrix's bash program (tests/language_matrix.rs): bash's own
# concepts the debugger must show, set before the STOP line; what each must
# look like is concepts.json next to this file. Run with the argument `prod`.

total() {
  local sum=0 # INTO
  local i
  for ((i = 0; i < ${#items[@]}; i++)); do
    sum=$((sum + items[i])) # LOOP
  done
  t=$sum
}

count=3
declare -i qty=2+3
name="VIP-7"
empty=""
items=(10 20 30)
declare -A prices=([tea]=4)
declare -A order=([id]=7 [customer]=ann)
nums=(4 5 6)
export REGION="ap-southeast"
readonly LIMIT=100
env_name="$1"
grep -q nothing-here /dev/null
status=$?
echo "start" # STOP
total # CALL
echo "$name $t $count $qty ${prices[tea]} ${order[customer]} ${nums[0]} $REGION $LIMIT $env_name $status" # AFTER
