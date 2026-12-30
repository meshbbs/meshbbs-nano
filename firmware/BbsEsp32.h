// The board on an ESP32: the log is a file, and updates come over Wi-Fi.
// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <SPIFFS.h>
#include "BbsUpdate.h"

extern "C" {
uint32_t bbs_memory();
void bbs_place(uint8_t *at);
void bbs_start(uint32_t seed);
uint32_t bbs_log_size();
uint32_t bbs_compact(uint32_t most);
void bbs_space(uint32_t most);
uint32_t bbs_disk_read(uint32_t disk, uint32_t at, uint8_t *to, uint32_t len);
uint32_t bbs_disk_write(uint32_t disk, uint32_t at, const uint8_t *from, uint32_t len);
}

static const char *const BBS_LOG = "/bbs.log";
static const char *const BBS_NEW = "/bbs.new";
static File bbs_files[2];

// Survives a restart, but not a power cut
RTC_NOINIT_ATTR static uint32_t bbs_tidy_failed;
static const uint32_t TIDY_FAILED = 0x7D1FA11E;

uint32_t bbs_disk_read(uint32_t disk, uint32_t at, uint8_t *to, uint32_t len) {
  File &f = bbs_files[disk & 1];
  return at < f.size() && f.seek(at) ? f.read(to, len) : 0;
}

uint32_t bbs_disk_write(uint32_t disk, uint32_t at, const uint8_t *from, uint32_t len) {
  File &f = bbs_files[disk & 1];
  if (!f.seek(at)) return 0;
  uint32_t n = f.write(from, len);
  f.flush();
  return n;
}

class BbsHost {
  BbsUpdate _update;
  uint32_t _space = 0;
  bool _skip_tidy = false;

  static void open(int i, const char *name) {
    if (!SPIFFS.exists(name)) SPIFFS.open(name, "w").close();
    bbs_files[i] = SPIFFS.open(name, "r+");
  }

  void tidy() {
    SPIFFS.remove(BBS_NEW);
    open(1, BBS_NEW);
    bool ok = bbs_compact(_space / 5 * 2);
    bbs_files[0].close();
    bbs_files[1].close();
    if (ok) {
      SPIFFS.remove(BBS_LOG);
      SPIFFS.rename(BBS_NEW, BBS_LOG);
    }
    // Rather run with a long log than restart forever
    bbs_tidy_failed = ok ? 0 : TIDY_FAILED;
    restart();
  }

public:
  void begin() {
    // Power failed between the last two steps of tidying
    if (!SPIFFS.exists(BBS_LOG) && SPIFFS.exists(BBS_NEW)) SPIFFS.rename(BBS_NEW, BBS_LOG);
    open(0, BBS_LOG);
    _space = SPIFFS.totalBytes();
    // The board is too large for the fast memory
    void *at = heap_caps_aligned_calloc(8, 1, bbs_memory(), MALLOC_CAP_SPIRAM);
    while (!at) {
      Serial.println("NanoBBS needs a radio with extra RAM (PSRAM)");
      delay(5000);
    }
    bbs_place((uint8_t *)at);
    bbs_start(esp_random());
    bbs_space(_space / 5 * 2);
    _update.begin();
    _skip_tidy = bbs_tidy_failed == TIDY_FAILED;
    bbs_tidy_failed = 0;
    if (untidy()) tidy();
  }

  // While tidying there are two logs: at most half full plus two fifths
  bool untidy() { return !bbs_trial && !_skip_tidy && bbs_log_size() > _space / 2; }

  static uint64_t now() { return esp_timer_get_time() / 1000; }
  static void restart() { ESP.restart(); }

  // The board has been running for a minute
  void works() { bbs_trial_passed(); }

  void loop() { _update.loop(); }
};
