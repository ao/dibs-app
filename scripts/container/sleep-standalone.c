/* A standalone sleep(1) for the devops container: Alpine's busybox and GNU coreutils are both
   multi-call binaries that pick the program from argv[0], so a symlink to them named anything
   else (Dibs's instance tests name it "Dibs") refuses to run. GNU semantics: each operand is
   a decimal number with an optional s/m/h/d suffix, and the operands are summed. */
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
int main(int argc, char **argv) {
  double total = 0;
  if (argc < 2) { fprintf(stderr, "sleep: missing operand\n"); return 1; }
  for (int i = 1; i < argc; i++) {
    char *end; double n = strtod(argv[i], &end);
    double unit = 1;
    if (*end == 'm') unit = 60, end++; else if (*end == 'h') unit = 3600, end++;
    else if (*end == 'd') unit = 86400, end++; else if (*end == 's') end++;
    if (end == argv[i] || *end || n < 0) { fprintf(stderr, "sleep: invalid time interval '%s'\n", argv[i]); return 1; }
    total += n * unit;
  }
  struct timespec ts = { (time_t)total, (long)((total - (time_t)total) * 1e9) };
  while (nanosleep(&ts, &ts) == -1 && errno == EINTR) {}
  return 0;
}
