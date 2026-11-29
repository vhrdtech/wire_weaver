/* The requantize example of docs/c_requantize.md. */
#include <stdio.h>

#include "sw_requantize.h"

/* --8<-- [start:factor] */
static const sw_requantizer mv_to_dv = {
    {.ratio = true, .num_hi = 0, .num_lo = 1, .den_hi = 0, .den_lo = 100},
    {SW_NUM_INT, 8},
    SW_ROUND_NEAREST_EVEN,
    SW_OVERFLOW_CHECKED,
};
/* --8<-- [end:factor] */

int main(void) {
    /* --8<-- [start:convert] */
    sw_num x = {SW_NUM_INT, {.i = 1250}}, dv;
    if (!sw_requantize(&mv_to_dv, x, &dv)) {
        return 1; /* overflow, with SW_OVERFLOW_CHECKED */
    }
    /* dv.v.i == 12 */
    /* --8<-- [end:convert] */
    printf("%d\n", (int)dv.v.i);
    return 0;
}
