// The same pattern as tests/programs/json.smp: read all of the input, then write 2000 pieces, each with its own write.
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
int main(void) {
  size_t cap = 1 << 16, n = 0; char *b = malloc(cap);
  for (;;) { if (n == cap) b = realloc(b, cap *= 2); ssize_t k = read(0, b + n, cap - n); if (k < 0) return 2; if (k == 0) break; n += k; }
  for (size_t at = 0; at < n;) { size_t m = n / 2000 + 1; if (m > n - at) m = n - at; ssize_t k = write(1, b + at, m); if (k <= 0) return 3; at += k; }
  return 0;
}
