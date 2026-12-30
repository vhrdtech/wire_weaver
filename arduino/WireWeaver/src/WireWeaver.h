// The API of a sketch: its variables and functions, used from a PC.
//
//     float setpoint = 20.0;
//     void reset() { setpoint = 20.0; }
//
//     void setup() {
//       WireWeaver.begin("oven");
//       WireWeaver.property("setpoint", setpoint, "°C").range(0, 100);
//       WireWeaver.method("reset", reset);
//       WireWeaver.start(transport);
//     }
//     void loop() { WireWeaver.poll(); }
//
// loop() may block in delay(). On SAMD, STM32 and Renesas boards delay() calls yield(), which this header defines to
// serve the PC meanwhile. Other boards have WireWeaver.delay(). A sketch with a yield() of its own defines
// WIRE_WEAVER_NO_YIELD before the include and calls WireWeaver.poll() there.
//
// A mistake, such as two properties of one name, needs no check: the PC then sees one property, `setup_error`, which
// says in words what is wrong. `error()` is its number, to blink an LED.
#ifndef WIRE_WEAVER_H
#define WIRE_WEAVER_H

#include <Arduino.h>

#include "ww_registry.h"

// Items and bytes of the description a sketch has room for; define them before the include for others.
#ifndef WIRE_WEAVER_ITEMS
#define WIRE_WEAVER_ITEMS 16
#endif
#ifndef WIRE_WEAVER_MODEL_LEN
#define WIRE_WEAVER_MODEL_LEN 2048
#endif

// What carries the packets between the sketch and the PC: USB, a serial port, a socket.
class WireWeaverTransport {
 public:
  // Sends one packet, waiting a few milliseconds at most. False when it was not sent.
  virtual bool send(const uint8_t *packet, size_t len) = 0;
  // Copies the next packet that came into `packet`, WW_PACKET_LEN_MAX bytes, and gives its length; 0 without one.
  virtual size_t receive(uint8_t *packet) = 0;

 protected:
  ~WireWeaverTransport() = default;
};

// An item just registered, to say more about it.
class WireWeaverItem {
 public:
  explicit WireWeaverItem(ww_app *app) : app_(app) {}
  // The values the PC may write.
  WireWeaverItem &range(float min, float max) { ww_range_f32(app_, min, max); return *this; }
  // The PC reads it and can't write it.
  WireWeaverItem &readOnly() { ww_read_only(app_); return *this; }
  // One line about it. A literal: the text stays in use.
  WireWeaverItem &doc(const char *text) { ww_doc(app_, text); return *this; }

 private:
  ww_app *app_;
};

class WireWeaverClass {
 public:
  // An empty API. Names are a-z, 0-9 and _, and literals: they stay in use.
  void begin(const char *name) {
    WW_STORAGE(memory, WIRE_WEAVER_ITEMS, WIRE_WEAVER_MODEL_LEN);
    if (app_ == nullptr) app_ = ww_new(memory, sizeof memory, WIRE_WEAVER_ITEMS, name);
  }

  // A global variable the PC reads and writes, with its unit: "V", "°C", "%".
  WireWeaverItem property(const char *name, float &value, const char *unit = "") {
    ww_property_f32(app_, name, &value, unit);
    return WireWeaverItem(app_);
  }
  WireWeaverItem property(const char *name, bool &value) {
    ww_property_bool(app_, name, &value);
    return WireWeaverItem(app_);
  }

  // A function the PC calls. It runs in loop(), inside poll() or delay(), and may take its time.
  WireWeaverItem method(const char *name, void (*run)()) {
    ww_method(app_, name, call, reinterpret_cast<void *>(run));
    return WireWeaverItem(app_);
  }
  // The same for a sketch that calls serve() in an interrupt: a function that can't wait for loop(), such as a stop. It
  // runs in that interrupt and returns soon: no delay() in it.
  WireWeaverItem methodInInterrupt(const char *name, void (*run)()) {
    ww_method_in_interrupt(app_, name, call, reinterpret_cast<void *>(run));
    return WireWeaverItem(app_);
  }

  // Serves the API from now on; no more items after it.
  void start(WireWeaverTransport &transport) {
    transport_ = &transport;
    error_ = ww_start(app_, send, &transport);
  }

  // Serves what the PC sent and runs the methods it called. Call it in every loop().
  void poll() {
    serve();
    // inside a method nothing happens here: a second one doesn't start in the middle of it
    ww_run(app_);
  }

  // Waits, and does the same as poll() meanwhile.
  void delay(uint32_t ms) {
    uint32_t start = static_cast<uint32_t>(millis());
    do {
      poll();
    } while (static_cast<uint32_t>(millis()) - start < ms);
  }

  // The part of poll() without the methods, for a timer interrupt: the PC is then served while loop() blocks.
  void serve() {
    // a transport that waits calls yield(): what it receives meanwhile would find the library busy
    if (transport_ == nullptr || is_serving_) return;
    is_serving_ = true;
    uint8_t packet[WW_PACKET_LEN_MAX];
    // a few at a time: loop() goes on under load
    for (int i = 0; i < 8; i++) {
      size_t len = transport_->receive(packet);
      if (len == 0) break;
      ww_received(app_, packet, len, now());
    }
    ww_poll(app_, now());
    is_serving_ = false;
  }

  // The first mistake, WW_OK without one; known after start().
  uint8_t error() const { return error_; }

 private:
  static bool send(void *transport, const uint8_t *packet, size_t len) {
    return static_cast<WireWeaverTransport *>(transport)->send(packet, len);
  }
  static void call(void *run) { reinterpret_cast<void (*)()>(run)(); }

  // micros() starts again after 71 minutes, the library's time never does.
  uint64_t now() {
    uint32_t micros32 = static_cast<uint32_t>(micros());
    now_ += static_cast<uint32_t>(micros32 - static_cast<uint32_t>(now_));
    return now_;
  }

  ww_app *app_ = nullptr;
  WireWeaverTransport *transport_ = nullptr;
  uint64_t now_ = 0;
  uint8_t error_ = WW_OK;
  volatile bool is_serving_ = false;
};

// In every file that includes the header its own; a sketch is one file.
static WireWeaverClass WireWeaver;

// The cores whose delay() calls a yield() that a sketch may define.
#if !defined(WIRE_WEAVER_NO_YIELD) && \
    (defined(ARDUINO_ARCH_SAMD) || defined(ARDUINO_ARCH_STM32) || defined(ARDUINO_ARCH_RENESAS))
extern "C" void yield(void) { WireWeaver.poll(); }
#endif

#endif
