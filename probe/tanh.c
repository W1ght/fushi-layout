#include <math.h>
#include <stdio.h>
#include <stdint.h>
#include <string.h>
int main(void) {
  char line[64];
  while (fgets(line, sizeof line, stdin)) {
    uint64_t u; double x, r;
    if (sscanf(line, "%lx", &u) != 1) continue;
    memcpy(&x, &u, 8);
    r = tanh(x);
    memcpy(&u, &r, 8);
    printf("%016lx\n", u);
  }
  return 0;
}
