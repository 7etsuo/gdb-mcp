/*
 * Minimal debug target for GDB MCP integration tests.
 *
 * Build with debug symbols:
 *   gcc -g -O0 -o /tmp/test_victim mcp-server-gdb/tests/test_target.c
 *
 * The binary contains a clear main() and a few functions that are easy
 * to set breakpoints on and step through. It loops a few times so tests
 * have time to attach, set breakpoints, continue, and observe stops.
 */

#include <stdio.h>
#include <unistd.h>

static int compute(int x) {
    int y = x * 2;
    return y + 1;
}

int main(void) {
    printf("test_target starting\n");

    for (int i = 0; i < 5; i++) {
        int val = compute(i);
        (void)val;
        usleep(10000); /* 10ms — gives tests a window to observe stops */
    }

    printf("test_target exiting cleanly\n");
    return 0;
}
