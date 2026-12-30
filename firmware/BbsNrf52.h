// The board on an nRF52840: the log has a flash chip of its own, and updates
// come over USB. MeshCore keeps its settings in the processor's own flash.
// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <CustomLFS_QSPIFlash.h>
#include <nrf_sdm.h>
#include <nrf_soc.h>

extern "C" {
uint32_t bbs_open(uint32_t seed);
uint32_t bbs_untidy();
uint32_t bbs_sweep();
uint32_t bbs_chip_size();
uint32_t bbs_chip_read(uint32_t at, uint8_t *to, uint32_t len);
uint32_t bbs_chip_write(uint32_t at, const uint8_t *from, uint32_t len);
uint32_t bbs_chip_erase(uint32_t at);
}

// MeshCore's library knows the chip and how to talk to it, but also insists on a
// file system. It gets the last 16 KB for that, which nobody uses. Everything
// before that is for the log.
class BbsChip : public CustomLFS_QSPIFlash {
  static const uint32_t SECTOR = 4096, SPARE = 4;

  static uint32_t place(const struct lfs_config *c, lfs_block_t block) {
    return ((BbsChip *)c->context)->room() + block * SECTOR;
  }
  static int fsRead(const struct lfs_config *c, lfs_block_t b, lfs_off_t off, void *to, lfs_size_t n) {
    return ((BbsChip *)c->context)->rawRead(place(c, b) + off, to, n) ? 0 : -1;
  }
  static int fsWrite(const struct lfs_config *c, lfs_block_t b, lfs_off_t off, const void *from, lfs_size_t n) {
    return ((BbsChip *)c->context)->rawWrite(place(c, b) + off, from, n) ? 0 : -1;
  }
  static int fsErase(const struct lfs_config *c, lfs_block_t b) {
    return ((BbsChip *)c->context)->rawErase(place(c, b)) ? 0 : -1;
  }
  static int fsSync(const struct lfs_config *) { return 0; }

  void _configure_lfs() override {
    static uint32_t reading[64], writing[64], looking[8];
    memset(&_lfs_config, 0, sizeof(_lfs_config));
    _lfs_config.context = this;
    _lfs_config.read = fsRead;
    _lfs_config.prog = fsWrite;
    _lfs_config.erase = fsErase;
    _lfs_config.sync = fsSync;
    _lfs_config.read_size = _lfs_config.prog_size = sizeof(reading);
    _lfs_config.block_size = SECTOR;
    _lfs_config.block_count = SPARE;
    _lfs_config.lookahead = 32;
    _lfs_config.read_buffer = reading;
    _lfs_config.prog_buffer = writing;
    _lfs_config.lookahead_buffer = looking;
  }

public:
  uint32_t room() const { return getFlashSize() - SPARE * SECTOR; }
};

static BbsChip bbs_chip;

uint32_t bbs_chip_size() { return bbs_chip.room(); }
uint32_t bbs_chip_read(uint32_t at, uint8_t *to, uint32_t len) { return bbs_chip.rawRead(at, to, len); }
uint32_t bbs_chip_write(uint32_t at, const uint8_t *from, uint32_t len) { return bbs_chip.rawWrite(at, from, len); }
uint32_t bbs_chip_erase(uint32_t at) { return bbs_chip.rawErase(at); }

class BbsHost {
  uint32_t _last = 0, _rounds = 0;

  static uint32_t random() {
    uint32_t r = 0;
    uint8_t bluetooth = 0;
    sd_softdevice_is_enabled(&bluetooth);
    if (bluetooth && sd_rand_application_vector_get((uint8_t *)&r, sizeof(r)) == NRF_SUCCESS) return r;
    NRF_RNG->CONFIG = 1;
    NRF_RNG->TASKS_START = 1;
    for (int i = 0; i < 4; i++) {
      NRF_RNG->EVENTS_VALRDY = 0;
      while (!NRF_RNG->EVENTS_VALRDY) {}
      r = r << 8 | (NRF_RNG->VALUE & 0xFF);
    }
    NRF_RNG->TASKS_STOP = 1;
    return r;
  }

public:
  void begin() {
    while (!bbs_chip.begin() || !bbs_open(random())) {
      Serial.println("NanoBBS can't use this radio's flash chip");
      delay(5000);
    }
  }

  bool untidy() { return bbs_untidy(); }

  // millis() starts again after 49 days
  uint64_t now() {
    uint32_t ms = millis();
    if (ms < _last) _rounds++;
    _last = ms;
    return (uint64_t)_rounds << 32 | ms;
  }

  static void restart() { NVIC_SystemReset(); }
  void works() {}

  // Erase what the log has left behind, a little at a time
  void loop() {
    if (!_sweeping || millis() - _swept < 200) return;
    _swept = millis();
    _sweeping = bbs_sweep() == 1;
  }

private:
  bool _sweeping = true;
  uint32_t _swept = 0;
};
