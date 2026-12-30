/* A firmware in C over ww_registry.h, driven by src/c_interface.rs. */
#include "ww_registry.h"

#define ITEMS 6

static float setpoint = 20.0f;
static bool heater = false;
static ww_app *app;
static uint8_t polled_inside = WW_OK;
static uint8_t run_inside = WW_OK;

float oven_setpoint(void);
void oven_set_heater(bool is_on);
uint8_t oven_polled_inside(void);
uint8_t oven_run_inside(void);
ww_app *oven_start(ww_send send, void *context, uint8_t *error);

float oven_setpoint(void) { return setpoint; }
void oven_set_heater(bool is_on) { heater = is_on; }
uint8_t oven_polled_inside(void) { return polled_inside; }
uint8_t oven_run_inside(void) { return run_inside; }

static void reset(void *context) {
    run_inside = ww_run(app);
    *(float *)context = 20.0f;
}
static void stop(void *context) {
    polled_inside = ww_poll(app, 0);
    *(bool *)context = false;
}

/* --8<-- [start:start] */
ww_app *oven_start(ww_send send, void *context, uint8_t *error) {
    WW_STORAGE(memory, ITEMS, 1024);
    app = ww_new(memory, sizeof memory, ITEMS, "oven");
    ww_property_f32(app, "setpoint", &setpoint, "\xC2\xB0" "C");
    ww_range_f32(app, 0.0f, 100.0f);
    ww_doc(app, "Target of the oven.");
    ww_property_bool(app, "heater", &heater);
    ww_read_only(app);
    ww_method(app, "reset", reset, &setpoint);
    ww_method_in_interrupt(app, "stop", stop, &heater);
    *error = ww_start(app, send, context);
    return app;
}
/* --8<-- [end:start] */
