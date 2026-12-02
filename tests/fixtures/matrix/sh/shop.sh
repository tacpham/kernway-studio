#!/bin/sh
# The language matrix's program (tests/language_matrix.rs), in POSIX sh: no
# arrays or maps in the language, so a list is a text of words.

total() {
  sum=0 # INTO
  i=0
  for x in $items; do
    sum=$((sum + x)) # LOOP
    i=$((i + 1))
  done
  t=$sum
}

count=3
name="VIP-7"
items="10 20 30"
echo "start" # STOP
total # CALL
echo "$name $t $count" # AFTER
