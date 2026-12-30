// An Arduino sketch over WireWeaver.h, driven by src/c_interface.rs through setup() and loop().
#include <WireWeaver.h>

extern "C" {
bool sim_send(const uint8_t *packet, size_t len);
size_t sim_receive(uint8_t *packet);
void sketch_setup();
void sketch_loop();
uint8_t sketch_error();
}

class SimTransport final : public WireWeaverTransport {
 public:
  bool send(const uint8_t *packet, size_t len) override { return sim_send(packet, len); }
  size_t receive(uint8_t *packet) override { return sim_receive(packet); }
};

static SimTransport transport;
static float supply = 3.3f;
static bool led = false;

static bool go = false;
static bool running = false;

static void toggle() { led = !led; }
static void home() {
  running = true;
  while (!go) delay(1);
  running = false;
}

void sketch_setup() {
  WireWeaver.begin("blinky");
  WireWeaver.property("supply", supply, "V").readOnly().doc("Of the board.");
  WireWeaver.property("led", led);
  WireWeaver.method("toggle", toggle);
  WireWeaver.property("go", go);
  WireWeaver.property("running", running).readOnly();
  WireWeaver.method("home", home);
  WireWeaver.start(transport);
}

// blocks in delay(), as sketches do
void sketch_loop() { delay(5); }

uint8_t sketch_error() { return WireWeaver.error(); }
