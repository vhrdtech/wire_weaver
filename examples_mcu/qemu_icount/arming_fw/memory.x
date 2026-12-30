/* fits both of QEMU's machines: lm3s6965evb (Cortex-M3) and mps2-an500 (Cortex-M7) */
MEMORY
{
  FLASH : ORIGIN = 0x00000000, LENGTH = 256K
  RAM : ORIGIN = 0x20000000, LENGTH = 64K
}
