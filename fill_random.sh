#!/bin/sh
WORDS=/usr/share/dict/words
TOTAL=$(wc -l < "$WORDS" | tr -d ' ')
SEEN=$(mktemp)

rand_word() {
  n=$(jot -r 1 1 "$TOTAL")
  sed -n "${n}p" "$WORDS"
}

make_sentence() {
  count=$(jot -r 1 4 8)
  s=""
  i=0
  while [ "$i" -lt "$count" ]; do
    s="${s:+$s }$(rand_word)"
    i=$((i + 1))
  done
  printf '%s.' "$s"
}

find testdata -type f | while IFS= read -r file; do
  while :; do
    sentence=$(make_sentence)
    grep -qxF "$sentence" "$SEEN" || break
  done
  printf '%s\n' "$sentence" >> "$SEEN"
  printf '%s\n' "$sentence" > "$file"
  echo "$file: $sentence"
done

rm -f "$SEEN"
