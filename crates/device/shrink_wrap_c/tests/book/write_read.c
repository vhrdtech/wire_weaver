/* The writer and the reader of docs/c.md. */
#include <stdio.h>

#include "shrink_wrap.h"

int main(void) {
    /* --8<-- [start:write] */
    sw_octet buf[64];
    sw_writer wr;
    size_t len;

    sw_writer_init(&wr, buf, sizeof buf / sizeof buf[0]);
    sw_write_bool(&wr, true);
    sw_write_un8(&wr, 3, 5); /* 3 bits */
    sw_write_u16(&wr, 420);  /* aligns to the byte, little endian */
    sw_write_str(&wr, "hi", 2); /* the length goes to the back of the buffer */
    if (sw_writer_finish(&wr, &len) != SW_OK) {
        return 1; /* the buffer is too small: the error of the first write that failed */
    }
    /* --8<-- [end:write] */
    {
        size_t i;
        for (i = 0; i < len; i++) {
            printf("%02X%s", buf[i], i + 1 < len ? " " : "\n");
        }
    }

    {
        /* --8<-- [start:read] */
        sw_reader rd;
        sw_reader_init(&rd, buf, len);
        bool flag = sw_read_bool(&rd);
        uint_least8_t three_bits = sw_read_un8(&rd, 3);
        uint_least16_t num = sw_read_u16(&rd);
        sw_bytes name = sw_read_str(&rd); /* points into buf, no NUL */
        if (sw_reader_error(&rd) != SW_OK) {
            return 1; /* malformed or truncated */
        }
        /* --8<-- [end:read] */
        printf("%d %u %u %.*s\n", flag, (unsigned)three_bits, (unsigned)num, (int)name.len, (const char *)name.ptr);
    }
    return 0;
}
