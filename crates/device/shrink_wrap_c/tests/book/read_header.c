/* The generated reader of docs/c_readers.md: `demo.h` is written by the test from the Rust types. */
#include <stdio.h>

#include "demo.h"

int main(void) {
    static const uint8_t msg[] = {0xd0, 0x34, 0x12, 0x09, 0x80, 0xef, 0xbe};

    /* --8<-- [start:view] */
    demo_header_view_t h;
    uint16_t extra;
    if (demo_header_view(msg, sizeof msg, &h) != 0) {
        return 1; /* too short, or malformed */
    }
    printf("count %u\n", (unsigned)demo_header_count(h));
    printf("inner id %u\n", (unsigned)demo_inner_id(demo_header_inner(h)));
    if (demo_header_extra(h, &extra) == 0) {
        printf("extra %04X\n", (unsigned)extra);
    }
    /* --8<-- [end:view] */

    /* --8<-- [start:cut] */
    if (demo_header_view(msg, 4, &h) != 0) {
        printf("cut off after 4 bytes: refused, view length %u\n", (unsigned)h.len);
    }
    /* --8<-- [end:cut] */
    return 0;
}
