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
#include <helpers/ArduinoSerialInterface.h>
#include <target.h>

extern "C" {
uint8_t *bbs_input();
const uint8_t *bbs_output();
uint32_t bbs_receive(uint32_t len, uint64_t ms, uint32_t unix_time);
uint32_t bbs_tick(uint64_t ms, uint32_t unix_time, uint32_t quiet);
uint32_t bbs_alive();
}

// BbsHost: where the log lives, and other things that differ between chips
#if defined(NRF52_PLATFORM)
#include "BbsNrf52.h"
#else
#include "BbsEsp32.h"
#endif

class BbsInterface : public BaseSerialInterface {
  static const uint32_t APP_GONE_MS = 5 * 60 * 1000;
  static const uint8_t FRAMES = 8;

  ArduinoSerialInterface _usb;
  BbsHost _host;
  uint8_t _out[512];
  size_t _len = 0, _pos = 0;
  // From the radio, until there is time for them. MeshCore calls writeFrame
  // from deep within its own work, where little of the stack is left.
  struct { uint8_t len, data[MAX_FRAME_SIZE]; } _in[FRAMES];
  uint8_t _first = 0, _waiting = 0;
  uint32_t _ticked = 0, _app_at = 0;
  bool _app = false, _enabled = false;

  // What the board wants to say, until the firmware asks for it
  void collect(uint32_t n) {
    _pos = _len = 0;
    if (n > sizeof(_out)) return;
    memcpy(_out, bbs_output(), n);
    _len = n;
  }

public:
  void begin(Stream &usb) {
    _usb.begin(usb);
    _host.begin();
  }

  void enable() override { _enabled = true; _usb.enable(); }
  void disable() override { _enabled = false; _usb.disable(); }
  bool isEnabled() const override { return _enabled; }
  bool isConnected() const override { return _enabled; }
  // There is always room for a few more than one: not everybody asks first
  bool isWriteBusy() const override { return _app ? _usb.isWriteBusy() : _waiting > FRAMES / 2; }

  // From the radio
  size_t writeFrame(const uint8_t src[], size_t len) override {
    if (_app) return _usb.writeFrame(src, len);
    if (len == 0 || len > MAX_FRAME_SIZE || _waiting == FRAMES) return 0;
    auto &f = _in[(_first + _waiting++) % FRAMES];
    f.len = len;
    memcpy(f.data, src, len);
    return len;
  }

  // To the radio
  size_t checkRecvFrame(uint8_t dest[]) override {
    if (millis() > 60000 && bbs_alive()) _host.works();
    size_t n = _usb.checkRecvFrame(dest);
    if (n > 0) {
      _app = true;
      _app_at = millis();
      return n;
    }
    if (_app) {
      if (millis() - _app_at > APP_GONE_MS) _host.restart();
      return 0;
    }
    if (_pos == _len && _waiting > 0) {
      auto &f = _in[_first];
      uint8_t *in = bbs_input();
      in[0] = '>';
      in[1] = f.len;
      in[2] = 0;
      memcpy(in + 3, f.data, f.len);
      _first = (_first + 1) % FRAMES;
      _waiting--;
      collect(bbs_receive(in[1] + 3, _host.now(), rtc_clock.getCurrentTime()));
    }
    if (_pos == _len && millis() - _ticked >= 100) {
      _ticked = millis();
      collect(bbs_tick(_host.now(), rtc_clock.getCurrentTime(), 1));
      if (!bbs_alive() || _host.untidy()) _host.restart();
      _host.loop();
    }
    if (_pos + 3 > _len) return 0;
    // Strip the '<' and length used on a real cable
    n = _out[_pos + 1];
    memcpy(dest, _out + _pos + 3, n);
    _pos += 3 + n;
    return n;
  }
};
