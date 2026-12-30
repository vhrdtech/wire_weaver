// What the header of the library uses of Arduino's core, given by the test.
#ifndef ARDUINO_H
#define ARDUINO_H
#include <stddef.h>
#include <stdint.h>
extern "C" unsigned long micros();
extern "C" unsigned long millis();
// as on SAMD: delay() calls yield(), which a sketch may define
extern "C" void yield(void);
inline void delay(unsigned long ms) {
  unsigned long start = millis();
  while (millis() - start < ms) yield();
}
#endif
