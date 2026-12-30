/* The C interface of ww_registry: a device API built at start from C variables and functions.
 *
 *     static float setpoint = 20.0f;
 *     WW_STORAGE(memory, 8, 1024);
 *     ww_app *app = ww_new(memory, sizeof memory, 8, "oven");
 *     ww_property_f32(app, "setpoint", &setpoint, "\xC2\xB0""C");
 *     ww_range_f32(app, 0.0f, 100.0f);
 *     ww_start(app, send_packet, NULL);
 *     for (;;) { ww_poll(app, now_us()); ww_run(app); ... }
 *
 * Rules:
 * - Every call returns WW_OK or an error, and none waits. The first mistake of a registration stays: later calls
 *   return it too, and the device serves the property `setup_error`, which says in words what is wrong. So a firmware
 *   may ignore what the calls return.
 * - Strings are UTF-8, end with 0, and stay as they are for as long as the firmware runs: literals.
 * - Variables given as properties stay for as long as the firmware runs. The library reads and writes one between
 *   ww_port_lock and ww_port_unlock. The firmware takes the same lock where the CPU needs more than one access.
 * - Calls for one app from several contexts, such as an interrupt and the loop, are allowed: one that finds another
 *   running returns WW_BUSY and does nothing.
 * - A method runs in the loop, inside ww_run, so it may take its time. Clients are served meanwhile when an interrupt
 *   calls ww_received and ww_poll, or the method itself does. Its caller has the reply after the next ww_poll. WW_CALLS
 *   calls wait at most; a client that calls once more is told that the device is overloaded.
 * - A loop that never calls ww_run leaves its callers waiting. Each gives up after its own timeout, one second by
 *   default, and the method still runs at the next ww_run. A caller that disconnected is forgotten.
 */
#ifndef WW_REGISTRY_H
#define WW_REGISTRY_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Errors. The numbers don't change. 1 to 11 are mistakes of the registration, and how often to blink an LED. Those
 * from 100 on are about the one call that returns them: it did nothing. */
#define WW_OK 0
#define WW_TABLE_FULL 1        /* more items than the storage has room for */
#define WW_DUPLICATE_NAME 2    /* another item has the name */
#define WW_BAD_NAME 3          /* not a-z, 0-9 and _, a letter first, 32 characters at most; of an enum see
                                * ww_property_choice */
#define WW_BAD_RANGE 4         /* empty, not of the number's type, an end of more than 9 decimals, or an
                                * integer end above INT64_MAX */
#define WW_BAD_ARGUMENTS 5     /* names that don't match the arguments, or an argument without a type */
#define WW_UNKNOWN_UNIT 6      /* a unit the library doesn't know */
#define WW_MODEL_TOO_LONG 7    /* more bytes of model than the storage has, found by ww_start */
#define WW_TOO_MANY_TYPES 8    /* too many different units */
#define WW_UNSUPPORTED 9       /* this library doesn't serve such an item */
#define WW_CALL_TOO_LONG 10    /* a method with more than 64 bytes of arguments or of return value */
#define WW_DUPLICATE_STREAM 11 /* another item has the same stream */
#define WW_NULL 100            /* a null pointer where none may be */
#define WW_BAD_TEXT 101        /* a string that is not UTF-8 */
#define WW_BUSY 102            /* another call for this app is running */
#define WW_WRONG_TIME 103      /* a registration after ww_start, or ww_poll before it */
#define WW_BAD_LENGTH 104      /* a packet, a text or memory of a length the call can't take */
#define WW_BAD_TYPE 105        /* another type than the item, the argument or the return value has */
#define WW_QUEUE_FULL 106      /* a stream dropped the item, and counted it */

/* The types of arguments, return values and streams. */
#define WW_BOOL 0
#define WW_U8 1
#define WW_U16 2
#define WW_U32 3
#define WW_U64 4
#define WW_I8 5
#define WW_I16 6
#define WW_I32 7
#define WW_I64 8
#define WW_F32 9
#define WW_F64 10

/* Bytes of the longest packet either way, and of the longest datagram of UDP. */
#define WW_PACKET_LEN_MAX 64
#define WW_DATAGRAM_LEN_MAX 1452

/* Bytes of the longest array of a text, its 0 included. */
#define WW_TEXT_SIZE_MAX 200

/* Calls that wait for ww_run at once. */
#define WW_CALLS 4

/* Bytes of an app without its items and its model, and of one item. */
#define WW_APP_LEN (1920 + 192 * sizeof(void *))
#define WW_ITEM_LEN (64 + 24 * sizeof(void *))

/* An enum of `names` names, and a method with `arguments` arguments or a return value, take the room of several items.
 * An enum as an argument takes WW_ITEMS_CHOICE less one beside the method. */
#define WW_ITEMS_CHOICE(names) (2 + ((names) + 3) / 4)
#define WW_ITEMS_METHOD(arguments) (2 + (arguments))

/* Memory for an app of `items` items, with `model_len` bytes for the description clients get, 256 at least: 100, 20 for
 * each item and its name and doc, 550 for the first unit or range and 170 for each other unit are enough. */
#define WW_STORAGE(name, items, model_len) \
    static uint64_t name[(WW_APP_LEN + (items) * WW_ITEM_LEN + (model_len) + 7) / 8]

/* Memory for a stream whose queue holds `count` items of the C type `type`. */
#define WW_STREAM_LEN (8 + 12 * sizeof(void *))
#define WW_STREAM(name, type, count) static uint64_t name[(WW_STREAM_LEN + (count) * sizeof(type) + 7) / 8]

/* Memory of ww_start_udp. */
#define WW_UDP_BUFFERS_LEN 3160
#define WW_UDP_BUFFERS(name) static uint8_t name[WW_UDP_BUFFERS_LEN]

/* An API being put together or served. It lives in its WW_STORAGE. */
typedef struct ww_app ww_app;

/* A call of a method, valid until the method returns. */
typedef struct ww_call ww_call;

/* Sends `len` bytes to the client: one packet, one datagram, or the next bytes of a serial line. It may wait a few
 * milliseconds for room. False when they were not sent: the client connects again. */
typedef bool (*ww_send)(void *context, const uint8_t *bytes, size_t len);

/* What a method runs. */
typedef void (*ww_callback)(void *context);

/* What a method with arguments or a return value runs. */
typedef void (*ww_function)(void *context, ww_call *call);

/* An empty API in `storage`, made by WW_STORAGE for `items` items and used by nothing else from now on. NULL when a
 * pointer is null, or the storage is too short or not aligned to 8 bytes. */
ww_app *ww_new(void *storage, size_t storage_len, size_t items, const char *name);

/* Properties */

/* A variable clients read and write. `unit` is a symbol such as "V", "ms" or "%"; "" or NULL for a plain number. */
uint8_t ww_property_bool(ww_app *app, const char *name, bool *value);
uint8_t ww_property_u8(ww_app *app, const char *name, uint8_t *value, const char *unit);
uint8_t ww_property_u16(ww_app *app, const char *name, uint16_t *value, const char *unit);
uint8_t ww_property_u32(ww_app *app, const char *name, uint32_t *value, const char *unit);
uint8_t ww_property_u64(ww_app *app, const char *name, uint64_t *value, const char *unit);
uint8_t ww_property_i8(ww_app *app, const char *name, int8_t *value, const char *unit);
uint8_t ww_property_i16(ww_app *app, const char *name, int16_t *value, const char *unit);
uint8_t ww_property_i32(ww_app *app, const char *name, int32_t *value, const char *unit);
uint8_t ww_property_i64(ww_app *app, const char *name, int64_t *value, const char *unit);
uint8_t ww_property_f32(ww_app *app, const char *name, float *value, const char *unit);
uint8_t ww_property_f64(ww_app *app, const char *name, double *value, const char *unit);

/* A text in an array of `size` bytes, 2 to WW_TEXT_SIZE_MAX, that ends with 0. Always under the lock, as a text takes
 * more than one access. */
uint8_t ww_property_text(ww_app *app, const char *name, char *value, size_t size);

/* A number with a name for each value from 0 on: ww_property_choice(app, "mode", &mode, "Mode", "Off, Heat, Hold").
 * Clients see an enum `type_name`. Its names and that of the type are A-Z, a-z and 0-9, a capital first, 32 characters
 * at most, or it is WW_BAD_NAME. It counts as WW_ITEMS_CHOICE(3) items. */
uint8_t ww_property_choice(ww_app *app, const char *name, uint8_t *value, const char *type_name, const char *names);

/* Methods */

/* A function clients call; `context` is given to it. ww_run runs it. */
uint8_t ww_method(ww_app *app, const char *name, ww_callback run, void *context);

/* The same for the few short things that can't wait, such as a stop: it runs inside ww_received, which may be an
 * interrupt. It never waits, as nothing else is served meanwhile. */
uint8_t ww_method_in_interrupt(ww_app *app, const char *name, ww_callback run, void *context);

/* A function with arguments or a return value. `arguments` names four at most, "position, speed"; "" or NULL for none.
 * Then follows the type of each, in order, and of the return value:
 *     ww_method_with(app, "move_to", move_to, NULL, "position, speed");
 *     ww_argument(app, WW_F32, "mm");
 *     ww_argument(app, WW_F32, "mm/s");
 *     ww_returns(app, WW_BOOL, NULL);
 * It counts as WW_ITEMS_METHOD(2) items. */
uint8_t ww_method_with(ww_app *app, const char *name, ww_function run, void *context, const char *arguments);
uint8_t ww_method_with_in_interrupt(ww_app *app, const char *name, ww_function run, void *context,
                                    const char *arguments);

/* The next argument: a number or `bool` of a type such as WW_F32 and its unit, a text for an array of `size` bytes, an
 * enum as for ww_property_choice. */
uint8_t ww_argument(ww_app *app, uint8_t type, const char *unit);
uint8_t ww_argument_text(ww_app *app, size_t size);
uint8_t ww_argument_choice(ww_app *app, const char *type_name, const char *names);

/* The return value, declared the same way. */
uint8_t ww_returns(ww_app *app, uint8_t type, const char *unit);
uint8_t ww_returns_text(ww_app *app, size_t size);
uint8_t ww_returns_choice(ww_app *app, const char *type_name, const char *names);

/* In the running function: copy the argument number `at`, the first is 0, to `value`. WW_BAD_TYPE leaves `value` as it
 * was: the argument has another type, or there is none. */
uint8_t ww_arg_bool(ww_call *call, size_t at, bool *value);
uint8_t ww_arg_u8(ww_call *call, size_t at, uint8_t *value);
uint8_t ww_arg_u16(ww_call *call, size_t at, uint16_t *value);
uint8_t ww_arg_u32(ww_call *call, size_t at, uint32_t *value);
uint8_t ww_arg_u64(ww_call *call, size_t at, uint64_t *value);
uint8_t ww_arg_i8(ww_call *call, size_t at, int8_t *value);
uint8_t ww_arg_i16(ww_call *call, size_t at, int16_t *value);
uint8_t ww_arg_i32(ww_call *call, size_t at, int32_t *value);
uint8_t ww_arg_i64(ww_call *call, size_t at, int64_t *value);
uint8_t ww_arg_f32(ww_call *call, size_t at, float *value);
uint8_t ww_arg_f64(ww_call *call, size_t at, double *value);
uint8_t ww_arg_text(ww_call *call, size_t at, char *value, size_t size);
uint8_t ww_arg_choice(ww_call *call, size_t at, uint8_t *value);

/* In the running function: give the return value, once. A text is copied. Without one the caller gets an error. */
uint8_t ww_return_bool(ww_call *call, bool value);
uint8_t ww_return_u8(ww_call *call, uint8_t value);
uint8_t ww_return_u16(ww_call *call, uint16_t value);
uint8_t ww_return_u32(ww_call *call, uint32_t value);
uint8_t ww_return_u64(ww_call *call, uint64_t value);
uint8_t ww_return_i8(ww_call *call, int8_t value);
uint8_t ww_return_i16(ww_call *call, int16_t value);
uint8_t ww_return_i32(ww_call *call, int32_t value);
uint8_t ww_return_i64(ww_call *call, int64_t value);
uint8_t ww_return_f32(ww_call *call, float value);
uint8_t ww_return_f64(ww_call *call, double value);
uint8_t ww_return_text(ww_call *call, const char *value);
uint8_t ww_return_choice(ww_call *call, uint8_t value);

/* In the running function: answer with an error that says `reason`, a literal, in place of a return value. */
uint8_t ww_refuse(ww_call *call, const char *reason);

/* Streams */

/* Numbers clients plot, queued in `memory`, which WW_STREAM made for the C type of `type`:
 *     WW_STREAM(temperature, float, 100);
 *     ww_stream(app, "temperature", temperature, sizeof temperature, WW_F32, "\xC2\xB0" "C");
 *     ww_push_f32(temperature, 21.5f);
 * ww_poll sends the items in batches, every 50 ms unless ww_batched says otherwise. A queue holds what comes between
 * two batches twice. */
uint8_t ww_stream(ww_app *app, const char *name, void *memory, size_t memory_len, uint8_t type, const char *unit);

/* The least time between two batches of the stream registered last; 0 for one in every poll. */
uint8_t ww_batched(ww_app *app, uint16_t interval_ms);

/* Put an item into the queue of a stream, given by its memory. From any context, also while another call runs; it never
 * waits. WW_WRONG_TIME before ww_stream, WW_BAD_TYPE for a stream of another type. */
uint8_t ww_push_bool(void *stream, bool value);
uint8_t ww_push_u8(void *stream, uint8_t value);
uint8_t ww_push_u16(void *stream, uint16_t value);
uint8_t ww_push_u32(void *stream, uint32_t value);
uint8_t ww_push_u64(void *stream, uint64_t value);
uint8_t ww_push_i8(void *stream, int8_t value);
uint8_t ww_push_i16(void *stream, int16_t value);
uint8_t ww_push_i32(void *stream, int32_t value);
uint8_t ww_push_i64(void *stream, int64_t value);
uint8_t ww_push_f32(void *stream, float value);
uint8_t ww_push_f64(void *stream, double value);

/* Items the stream dropped since the start because its queue was full. */
uint32_t ww_dropped(void *stream);

/* More about the item registered last: a line of text, no writes by clients, the values clients may write. A range of
 * floating point is for `float` and `double`, one of integers for any integer type that has both ends. The
 * description that clients get holds the ends as int64_t, so ww_range_u64 takes ends up to INT64_MAX and gives
 * WW_BAD_RANGE above it. A number without a range takes every value of its type. */
uint8_t ww_doc(ww_app *app, const char *doc);
uint8_t ww_read_only(ww_app *app);
uint8_t ww_range_f32(ww_app *app, float min, float max);
uint8_t ww_range_f64(ww_app *app, double min, double max);
uint8_t ww_range_i64(ww_app *app, int64_t min, int64_t max);
uint8_t ww_range_u64(ww_app *app, uint64_t min, uint64_t max);

/* Serving */

/* Fixes the API and serves it over USB packets of up to WW_PACKET_LEN_MAX bytes. Returns the first mistake; the app
 * then runs too, and tells it to clients. */
uint8_t ww_start(ww_app *app, ww_send send, void *context);

/* The same over a serial line: `send` gets bytes to write in their order, and ww_received takes the bytes that came, in
 * pieces of any length. Each packet has a checksum, so a wrong byte costs that packet. */
uint8_t ww_start_serial(ww_app *app, ww_send send, void *context);

/* The same over UDP, a datagram for each `send` and each ww_received. `buffers` is made by WW_UDP_BUFFERS. The firmware
 * answers the address it has datagrams from, and takes one from another address only while ww_is_connected is false. */
uint8_t ww_start_udp(ww_app *app, ww_send send, void *context, uint8_t *buffers, size_t buffers_len);

/* What the client sent, as the medium delivered it. Reads and writes in it are answered through `send` before this
 * returns, methods by a later ww_poll. */
uint8_t ww_received(ww_app *app, const uint8_t *bytes, size_t len, uint64_t now_us);

/* Keeps the link up, and sends streams, changed properties and the replies of methods; at least every 100 ms. `now_us`
 * is the time since any fixed moment and never goes back. */
uint8_t ww_poll(ww_app *app, uint64_t now_us);

/* Whether a client was connected at the last ww_received or ww_poll. */
bool ww_is_connected(ww_app *app);

/* Runs the methods clients called since the last time, in the order they came, WW_CALLS at most. Called by the loop,
 * as often as a caller may wait. WW_BUSY inside a method: a second one doesn't start in the middle of it. */
uint8_t ww_run(ww_app *app);

/* Given by the firmware to the static library: turn interrupts off and give their state before, and set them to that
 * state. Pairs may be inside each other. */
uint32_t ww_port_lock(void);
void ww_port_unlock(uint32_t state);

/* Given by the firmware too: the library found a fault in itself. Brings the outputs to their safe state and resets;
 * it never returns. */
void ww_port_panic(void);

#ifdef __cplusplus
}
#endif

#endif
