/* A firmware in C with every kind of item, over the medium of the test's choice, driven by src/c_interface.rs. */
#include "ww_registry.h"

#include <string.h>

/* Seven variables, an enum, three methods, two enums beside one of them, and a stream. */
#define ITEMS                                                                               \
    (7 + WW_ITEMS_CHOICE(3) + WW_ITEMS_METHOD(2) + 2 * WW_ITEMS_METHOD(1) +                 \
     2 * (WW_ITEMS_CHOICE(3) - 1) + 1)

/* The clients' view of the firmware. */
static uint16_t period = 500;
static uint32_t count = 7;
static uint64_t uptime = 1ull << 40;
static int8_t trim = -3;
static int64_t offset = -5000000000ll;
static double gain = 1.5;
static char label[8] = "bench";
static uint8_t mode = 0;

/* --8<-- [start:stream] */
WW_STREAM(temperature, float, 16);

/* From an interrupt, or anywhere else. */
void lab_measured(float celsius);
void lab_measured(float celsius) { ww_push_f32(temperature, celsius); }
/* --8<-- [end:stream] */

ww_app *lab_start(uint8_t medium, ww_send send, void *context, uint8_t *error);
uint32_t lab_dropped(void);
uint32_t lab_misuse(ww_send send);

uint32_t lab_dropped(void) { return ww_dropped(temperature); }

/* --8<-- [start:function] */
static void move_to(void *context, ww_call *call) {
    float *position = context;
    float target = 0.0f;
    uint16_t steps = 0;
    ww_arg_f32(call, 0, &target);
    ww_arg_u16(call, 1, &steps);
    if (target > 100.0f) {
        ww_refuse(call, "the axis ends at 100 mm");
        return;
    }
    *position = target;
    ww_return_f32(call, *position / (float)steps);
}
/* --8<-- [end:function] */

static void greet(void *context, ww_call *call) {
    char name[8];
    char text[16] = "hello ";
    (void)context;
    if (ww_arg_text(call, 0, name, sizeof name) != WW_OK) return;
    memcpy(text + 6, name, sizeof name);
    ww_return_text(call, text);
}

static void next_mode(void *context, ww_call *call) {
    uint8_t now = 0;
    (void)context;
    if (ww_arg_choice(call, 0, &now) == WW_OK) ww_return_choice(call, (uint8_t)((now + 1) % 3));
}

ww_app *lab_start(uint8_t medium, ww_send send, void *context, uint8_t *error) {
    WW_STORAGE(memory, ITEMS, 3072);
    WW_UDP_BUFFERS(datagrams);
    static float position = 0.0f;
    ww_app *app = ww_new(memory, sizeof memory, ITEMS, "lab");

    ww_property_u16(app, "period", &period, "ms");
    ww_range_u64(app, 10, 1000);
    ww_property_u32(app, "count", &count, NULL);
    ww_property_u64(app, "uptime", &uptime, "");
    ww_read_only(app);
    ww_property_i8(app, "trim", &trim, NULL);
    ww_range_i64(app, -10, 10);
    ww_property_i64(app, "offset", &offset, NULL);
    ww_property_f64(app, "gain", &gain, NULL);
    ww_range_f64(app, 0.5, 2.25);
    ww_property_text(app, "label", label, sizeof label);
    ww_property_choice(app, "mode", &mode, "Mode", "Off, Heat, Hold");

    /* --8<-- [start:method] */
    ww_method_with(app, "move_to", move_to, &position, "position, steps");
    ww_argument(app, WW_F32, "mm");
    ww_argument(app, WW_U16, NULL);
    ww_returns(app, WW_F32, "mm");
    ww_doc(app, "Moves the axis. Returns the length of a step.");
    /* --8<-- [end:method] */
    ww_method_with_in_interrupt(app, "greet", greet, NULL, "name");
    ww_argument_text(app, 8);
    ww_returns_text(app, 16);
    ww_method_with(app, "next_mode", next_mode, NULL, "mode");
    ww_argument_choice(app, "Mode", "Off, Heat, Hold");
    ww_returns_choice(app, "Mode", "Off, Heat, Hold");

    /* --8<-- [start:register-stream] */
    ww_stream(app, "temperature", temperature, sizeof temperature, WW_F32, "\xC2\xB0" "C");
    ww_batched(app, 5);
    /* --8<-- [end:register-stream] */

    switch (medium) {
        case 0: *error = ww_start(app, send, context); break;
        case 1: *error = ww_start_serial(app, send, context); break;
        default: *error = ww_start_udp(app, send, context, datagrams, sizeof datagrams); break;
    }
    return app;
}

/* Misuse. Each check is a call that must give the number; the function returns the line of the first that doesn't. */
#define EXPECT(code, call)                       \
    do {                                         \
        if ((call) != (code)) return __LINE__;   \
    } while (0)

/* A new app with room for `items` items, in memory of its own for each line. */
#define FRESH(app, items)                                  \
    WW_STORAGE(memory_of_##app, items, 1024);              \
    ww_app *app = ww_new(memory_of_##app, sizeof memory_of_##app, items, "misuse")

static uint32_t properties(void) {
    static uint8_t byte;
    static float number;
    static uint64_t big;
    static char text[WW_TEXT_SIZE_MAX + 1];
    FRESH(app, 8);
    FRESH(unit, 2);
    FRESH(wide, 2);
    FRESH(huge, 2);
    FRESH(fraction, 2);
    FRESH(no_number, 2);
    FRESH(last_end, 2);
    FRESH(above_i64, 2);
    FRESH(whole_u64, 2);
    FRESH(full_enum, 2);
    FRESH(bad_enum, 8);
    FRESH(same_value, 8);

    EXPECT(WW_NULL, ww_property_u8(NULL, "a", &byte, NULL));
    EXPECT(WW_NULL, ww_property_u8(app, NULL, &byte, NULL));
    EXPECT(WW_NULL, ww_property_u8(app, "a", NULL, NULL));
    EXPECT(WW_BAD_TEXT, ww_property_u8(app, "a", &byte, "\xff"));
    EXPECT(WW_NULL, ww_property_text(app, "a", NULL, 8));
    EXPECT(WW_BAD_LENGTH, ww_property_text(app, "a", text, 0));
    EXPECT(WW_BAD_LENGTH, ww_property_text(app, "a", text, 1));
    EXPECT(WW_BAD_LENGTH, ww_property_text(app, "a", text, sizeof text));
    EXPECT(WW_NULL, ww_property_choice(app, "a", NULL, "Mode", "Off"));
    EXPECT(WW_NULL, ww_property_choice(app, "a", &byte, NULL, "Off"));
    EXPECT(WW_NULL, ww_property_choice(app, "a", &byte, "Mode", NULL));
    /* none of these was an item or stays as a mistake */
    EXPECT(WW_OK, ww_property_u8(app, "a", &byte, NULL));

    EXPECT(WW_UNKNOWN_UNIT, ww_property_u8(unit, "a", &byte, "furlong"));
    EXPECT(WW_UNKNOWN_UNIT, ww_property_u8(unit, "b", &byte, NULL));
    ww_property_u8(wide, "a", &byte, NULL);
    EXPECT(WW_BAD_RANGE, ww_range_i64(wide, 0, 256));
    ww_property_f32(huge, "a", &number, NULL);
    EXPECT(WW_BAD_RANGE, ww_range_u64(huge, 0, 1));
    ww_property_u8(fraction, "a", &byte, NULL);
    EXPECT(WW_BAD_RANGE, ww_range_f64(fraction, 0.0, 1.0));
    ww_property_text(no_number, "a", text, 8);
    EXPECT(WW_BAD_RANGE, ww_range_u64(no_number, 0, 1));
    /* the ends are kept as `int64_t` */
    ww_property_u64(last_end, "a", &big, NULL);
    EXPECT(WW_OK, ww_range_u64(last_end, 0, INT64_MAX));
    ww_property_u64(above_i64, "a", &big, NULL);
    EXPECT(WW_BAD_RANGE, ww_range_u64(above_i64, 0, (uint64_t)INT64_MAX + 1));
    ww_property_u64(whole_u64, "a", &big, NULL);
    EXPECT(WW_BAD_RANGE, ww_range_u64(whole_u64, 0, UINT64_MAX));

    EXPECT(WW_TABLE_FULL, ww_property_choice(full_enum, "a", &byte, "Mode", "Off, Heat, Hold"));
    EXPECT(WW_BAD_NAME, ww_property_choice(bad_enum, "a", &byte, "Mode", "Off, heat"));
    EXPECT(WW_BAD_NAME, ww_property_choice(same_value, "a", &byte, "Mode", "Off, Off"));
    return 0;
}

static void nothing(void *context, ww_call *call) {
    (void)context;
    (void)call;
}

static uint32_t methods(void) {
    float number;
    char text[4];
    FRESH(app, 8);
    FRESH(five, 8);
    FRESH(names, 8);
    FRESH(few, 8);
    FRESH(few_at_start, 8);
    FRESH(many, 8);
    FRESH(no_method, 8);
    FRESH(two_returns, 8);
    FRESH(too_long, 8);
    FRESH(short_storage, 2);

    EXPECT(WW_NULL, ww_method_with(NULL, "a", nothing, NULL, NULL));
    EXPECT(WW_NULL, ww_method_with(app, "a", NULL, NULL, NULL));
    EXPECT(WW_BAD_TEXT, ww_method_with(app, "a", nothing, NULL, "\xff"));
    EXPECT(WW_OK, ww_method_with(app, "a", nothing, NULL, "x"));
    EXPECT(WW_BAD_TYPE, ww_argument(app, 11, NULL));
    EXPECT(WW_BAD_LENGTH, ww_argument_text(app, 1));
    EXPECT(WW_NULL, ww_argument_choice(app, NULL, "Off"));
    EXPECT(WW_OK, ww_argument(app, WW_U8, NULL));
    EXPECT(WW_OK, ww_method_with(app, "b", nothing, NULL, NULL));

    EXPECT(WW_BAD_ARGUMENTS, ww_method_with(five, "a", nothing, NULL, "a, b, c, d, e"));
    EXPECT(WW_BAD_ARGUMENTS, ww_method_with(names, "a", nothing, NULL, "x, x"));
    ww_method_with(few, "a", nothing, NULL, "x");
    EXPECT(WW_BAD_ARGUMENTS, ww_method_with(few, "b", nothing, NULL, NULL));
    EXPECT(WW_OK, ww_method_with(few_at_start, "a", nothing, NULL, "x"));
    ww_method_with(many, "a", nothing, NULL, "x");
    ww_argument(many, WW_U8, NULL);
    EXPECT(WW_BAD_ARGUMENTS, ww_argument(many, WW_U8, NULL));
    EXPECT(WW_BAD_ARGUMENTS, ww_returns(no_method, WW_U8, NULL));
    ww_method_with(two_returns, "a", nothing, NULL, NULL);
    EXPECT(WW_OK, ww_returns(two_returns, WW_U8, NULL));
    EXPECT(WW_BAD_ARGUMENTS, ww_returns(two_returns, WW_U8, NULL));
    ww_method_with(too_long, "a", nothing, NULL, "x");
    EXPECT(WW_CALL_TOO_LONG, ww_argument_text(too_long, 100));
    EXPECT(WW_TABLE_FULL, ww_method_with(short_storage, "a", nothing, NULL, "x, y"));

    EXPECT(WW_NULL, ww_arg_f32(NULL, 0, &number));
    EXPECT(WW_NULL, ww_arg_text(NULL, 0, text, sizeof text));
    EXPECT(WW_NULL, ww_return_f32(NULL, 1.0f));
    EXPECT(WW_NULL, ww_return_text(NULL, "a"));
    EXPECT(WW_NULL, ww_refuse(NULL, "a"));
    return 0;
}

static uint32_t streams(ww_send send) {
    WW_STREAM(queue, uint16_t, 2);
    WW_STREAM(unknown, uint16_t, 2);
    FRESH(app, 2);
    FRESH(unit, 2);

    EXPECT(WW_NULL, ww_push_u16(NULL, 1));
    EXPECT(WW_WRONG_TIME, ww_push_u16(queue, 1));
    EXPECT(0, ww_dropped(NULL));
    EXPECT(0, ww_dropped(queue));
    EXPECT(WW_NULL, ww_stream(app, "a", NULL, sizeof queue, WW_U16, NULL));
    EXPECT(WW_NULL, ww_stream(NULL, "a", queue, sizeof queue, WW_U16, NULL));
    EXPECT(WW_BAD_LENGTH, ww_stream(app, "a", queue, 8, WW_U16, NULL));
    EXPECT(WW_BAD_TYPE, ww_stream(app, "a", queue, sizeof queue, 11, NULL));
    EXPECT(WW_OK, ww_stream(app, "a", queue, WW_STREAM_LEN + 2 * sizeof(uint16_t), WW_U16, NULL));
    EXPECT(WW_WRONG_TIME, ww_stream(app, "b", queue, sizeof queue, WW_U16, NULL));
    EXPECT(WW_UNKNOWN_UNIT, ww_stream(unit, "a", unknown, sizeof unknown, WW_U16, "furlong"));
    EXPECT(WW_BAD_TYPE, ww_push_i16(queue, 1));
    EXPECT(WW_OK, ww_push_u16(queue, 1));
    EXPECT(WW_OK, ww_push_u16(queue, 2));
    EXPECT(WW_QUEUE_FULL, ww_push_u16(queue, 3));
    EXPECT(1, ww_dropped(queue));

    EXPECT(WW_OK, ww_start(app, send, NULL));
    EXPECT(WW_WRONG_TIME, ww_batched(app, 5));
    EXPECT(WW_WRONG_TIME, ww_returns(app, WW_U8, NULL));
    return 0;
}

static uint32_t starts(ww_send send) {
    static uint8_t bytes[WW_DATAGRAM_LEN_MAX + 1];
    WW_UDP_BUFFERS(datagrams);
    FRESH(serial, 1);
    FRESH(udp, 1);
    FRESH(few, 8);

    EXPECT(false, ww_is_connected(NULL));
    EXPECT(WW_NULL, ww_start_serial(NULL, send, NULL));
    EXPECT(WW_NULL, ww_start_serial(serial, NULL, NULL));
    EXPECT(WW_WRONG_TIME, ww_received(serial, bytes, 1, 0));
    EXPECT(WW_OK, ww_start_serial(serial, send, NULL));
    EXPECT(WW_WRONG_TIME, ww_start(serial, send, NULL));
    /* a serial line has no packets that could be too long */
    EXPECT(WW_OK, ww_received(serial, bytes, sizeof bytes, 0));

    EXPECT(WW_NULL, ww_start_udp(udp, send, NULL, NULL, sizeof datagrams));
    EXPECT(WW_BAD_LENGTH, ww_start_udp(udp, send, NULL, datagrams, sizeof datagrams - 1));
    EXPECT(WW_OK, ww_start_udp(udp, send, NULL, datagrams, sizeof datagrams));
    EXPECT(WW_BAD_LENGTH, ww_received(udp, bytes, sizeof bytes, 0));
    EXPECT(WW_OK, ww_received(udp, bytes, sizeof bytes - 1, 0));
    EXPECT(false, ww_is_connected(udp));

    ww_method_with(few, "a", nothing, NULL, "x");
    EXPECT(WW_BAD_ARGUMENTS, ww_start(few, send, NULL));
    return 0;
}

uint32_t lab_misuse(ww_send send) {
    uint32_t line = properties();
    if (line == 0) line = methods();
    if (line == 0) line = streams(send);
    if (line == 0) line = starts(send);
    return line;
}
