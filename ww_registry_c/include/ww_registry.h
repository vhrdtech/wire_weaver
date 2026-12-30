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

/* Errors. The numbers don't change. 1 to 10 are mistakes of the registration, and how often to blink an LED. */
#define WW_OK 0
#define WW_TABLE_FULL 1        /* more items than the storage has room for */
#define WW_DUPLICATE_NAME 2    /* another item has the name */
#define WW_BAD_NAME 3          /* not a-z, 0-9 and _, a letter first, 32 characters at most */
#define WW_BAD_RANGE 4         /* empty, or an end of more than 9 decimals */
#define WW_BAD_ARGUMENTS 5     /* argument names that don't match */
#define WW_UNKNOWN_UNIT 6      /* a unit the library doesn't know */
#define WW_MODEL_TOO_LONG 7    /* more bytes of model than the storage has, found by ww_start */
#define WW_TOO_MANY_TYPES 8    /* too many different units */
#define WW_UNSUPPORTED 9       /* this library doesn't serve such an item */
#define WW_CALL_TOO_LONG 10    /* a method with more than 64 bytes of arguments or of return value */
#define WW_NULL 100            /* a null pointer where none may be */
#define WW_BAD_TEXT 101        /* a string that is not UTF-8 */
#define WW_BUSY 102            /* another call for this app is running */
#define WW_WRONG_TIME 103      /* a registration after ww_start, or ww_poll before it */
#define WW_BAD_LENGTH 104      /* a packet longer than WW_PACKET_LEN_MAX */

/* Bytes of the longest packet either way. */
#define WW_PACKET_LEN_MAX 64

/* Calls that wait for ww_run at once. */
#define WW_CALLS 4

/* Bytes of an app without its items and its model, and of one item. */
#define WW_APP_LEN (1536 + 192 * sizeof(void *))
#define WW_ITEM_LEN (48 + 16 * sizeof(void *))

/* Memory for an app of `items` items, with `model_len` bytes for the description clients get, 256 at least: 100, 20 for
 * each item and its name and doc, 550 for the first unit or range and 170 for each other unit are enough. */
#define WW_STORAGE(name, items, model_len) \
    static uint64_t name[(WW_APP_LEN + (items) * WW_ITEM_LEN + (model_len) + 7) / 8]

/* An API being put together or served. It lives in its WW_STORAGE. */
typedef struct ww_app ww_app;

/* Sends one packet of `len` bytes to the client. It may wait a few milliseconds for room. False when the packet was not
 * sent: the client connects again. */
typedef bool (*ww_send)(void *context, const uint8_t *packet, size_t len);

/* What a method runs. */
typedef void (*ww_callback)(void *context);

/* An empty API in `storage`, made by WW_STORAGE for `items` items and used by nothing else from now on. NULL when a
 * pointer is null, or the storage is too short or not aligned to 8 bytes. */
ww_app *ww_new(void *storage, size_t storage_len, size_t items, const char *name);

/* A variable clients read and write. `unit` is a symbol such as "V" or "%"; "" or NULL for a plain number. */
uint8_t ww_property_bool(ww_app *app, const char *name, bool *value);
uint8_t ww_property_f32(ww_app *app, const char *name, float *value, const char *unit);

/* A function clients call; `context` is given to it. ww_run runs it. */
uint8_t ww_method(ww_app *app, const char *name, ww_callback run, void *context);

/* The same for the few short things that can't wait, such as a stop: it runs inside ww_received, which may be an
 * interrupt. It never waits, as nothing else is served meanwhile. */
uint8_t ww_method_in_interrupt(ww_app *app, const char *name, ww_callback run, void *context);

/* More about the item registered last: a line of text, no writes by clients, the values clients may write. */
uint8_t ww_doc(ww_app *app, const char *doc);
uint8_t ww_read_only(ww_app *app);
uint8_t ww_range_f32(ww_app *app, float min, float max);

/* Fixes the API and serves it. Returns the first mistake; the app then runs too, and tells it to clients. */
uint8_t ww_start(ww_app *app, ww_send send, void *context);

/* A packet the client sent, as the medium delivered it. Reads and writes in it are answered
 * through `send` before this returns, methods by a later ww_poll. */
uint8_t ww_received(ww_app *app, const uint8_t *packet, size_t len, uint64_t now_us);

/* Keeps the link up; at least every 100 ms. `now_us` is the time since any fixed moment and never goes back. */
uint8_t ww_poll(ww_app *app, uint64_t now_us);

/* Runs the methods clients called since the last time, in the order they came, WW_CALLS at most. Called by the loop,
 * as often as a caller may wait. WW_BUSY inside a method: a second one doesn't start in the middle of it. */
uint8_t ww_run(ww_app *app);

/* Given by the firmware to the static library: turn interrupts off and give their state before, and set them to that
 * state. Pairs may be inside each other. */
uint32_t ww_port_lock(void);
void ww_port_unlock(uint32_t state);

#ifdef __cplusplus
}
#endif

#endif
