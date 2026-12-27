// The bulletin board, living where the phone app would normally connect.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
// MeshCore's companion firmware talks to an app through two functions:
// writeFrame (radio to app) and checkRecvFrame (app to radio). Here the app
// is the board itself. The rest of the firmware is unchanged.
//
// If a real app connects over USB, the board steps aside so the radio can be
// set up. Five minutes after the app goes quiet, the radio restarts as a board.
#pragma once

#include <Arduino.h>
#include <SPIFFS.h>
#include <helpers/ArduinoSerialInterface.h>
#include <target.h>
#include "BbsUpdate.h"

extern "C" {
const uint8_t *bbs_output();
uint32_t bbs_memory();
void bbs_place(uint8_t *at);
void bbs_start(uint32_t seed);
uint32_t bbs_receive(uint32_t len, uint64_t ms, uint32_t unix_time);
uint32_t bbs_tick(uint64_t ms, uint32_t unix_time, uint32_t quiet);
uint32_t bbs_alive();
uint32_t bbs_log_size();
uint32_t bbs_compact(uint32_t most);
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

class BbsInterface : public BaseSerialInterface {
  static const uint32_t APP_GONE_MS = 5 * 60 * 1000;

  ArduinoSerialInterface _usb;
  BbsUpdate _update;
  uint8_t _out[512];
  size_t _len = 0, _pos = 0;
  uint32_t _ticked = 0, _app_at = 0, _space = 0;
  bool _app = false, _enabled = false, _skip_tidy = false;

  static uint64_t now() { return esp_timer_get_time() / 1000; }

  static void open(int i, const char *name) {
    if (!SPIFFS.exists(name)) SPIFFS.open(name, "w").close();
    bbs_files[i] = SPIFFS.open(name, "r+");
  }

  // Keep what the board wants to say until the firmware asks for it
  void collect(uint32_t n) {
    if (_pos == _len) _pos = _len = 0;
    if (n <= sizeof(_out) - _len) {
      memcpy(_out + _len, bbs_output(), n);
      _len += n;
    }
  }

  // While tidying there are two logs: at most half full plus two fifths
  bool untidy() { return !bbs_trial && !_skip_tidy && bbs_log_size() > _space / 2; }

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
    ESP.restart();
  }

public:
  void begin(Stream &usb) {
    _usb.begin(usb);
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
    _update.begin();
    _skip_tidy = bbs_tidy_failed == TIDY_FAILED;
    bbs_tidy_failed = 0;
    if (untidy()) tidy();
  }

  void enable() override { _enabled = true; _usb.enable(); }
  void disable() override { _enabled = false; _usb.disable(); }
  bool isEnabled() const override { return _enabled; }
  bool isConnected() const override { return _enabled; }
  bool isWriteBusy() const override { return _app ? _usb.isWriteBusy() : _pos < _len; }

  // From the radio
  size_t writeFrame(const uint8_t src[], size_t len) override {
    if (_app) return _usb.writeFrame(src, len);
    if (len == 0 || len > MAX_FRAME_SIZE) return 0;
    uint8_t *in = bbs_input();
    in[0] = '>';
    in[1] = len;
    in[2] = 0;
    memcpy(in + 3, src, len);
    collect(bbs_receive(len + 3, now(), rtc_clock.getCurrentTime()));
    return len;
  }

  // To the radio
  size_t checkRecvFrame(uint8_t dest[]) override {
    if (millis() > 60000 && bbs_alive()) bbs_trial_passed();
    size_t n = _usb.checkRecvFrame(dest);
    if (n > 0) {
      _app = true;
      _app_at = millis();
      return n;
    }
    if (_app) {
      if (millis() - _app_at > APP_GONE_MS) ESP.restart();
      return 0;
    }
    if (_pos == _len && millis() - _ticked >= 100) {
      _ticked = millis();
      collect(bbs_tick(now(), rtc_clock.getCurrentTime(), 1));
      if (!bbs_alive() || untidy()) ESP.restart();
      _update.loop();
    }
    if (_pos + 3 > _len) return 0;
    // Strip the '<' and length used on a real cable
    n = _out[_pos + 1];
    memcpy(dest, _out + _pos + 3, n);
    _pos += 3 + n;
    return n;
  }
};
