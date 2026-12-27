// Updates without a cable: the radio opens a Wi-Fi network of its own when the
// sysop sends .UP. It never joins any other network, and Wi-Fi is off the rest
// of the time.
// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <Arduino.h>
#include <AsyncElegantOTA.h>
#include <ESPAsyncWebServer.h>
#include <Update.h>
#include <WiFi.h>
#include <esp_ota_ops.h>

extern "C" {
uint8_t *bbs_input();
void bbs_can_update();
uint32_t bbs_wants_update();
void bbs_tell_updater(uint32_t len);
}

// New firmware is on trial until the board has run for a minute. If it hangs,
// crashes or can't reach the radio, the chip goes back to the old one.
static bool bbs_trial = false;

// Called by the ESP32 core before setup(). True: we decide ourselves.
extern "C" bool verifyRollbackLater() {
  esp_ota_img_states_t state;
  bbs_trial = esp_ota_get_state_partition(esp_ota_get_running_partition(), &state) == ESP_OK &&
              state == ESP_OTA_IMG_PENDING_VERIFY;
  if (bbs_trial) {
    static esp_timer_handle_t timer;
    esp_timer_create_args_t args = {};
    args.callback = [](void *) { if (bbs_trial) esp_restart(); };
    if (esp_timer_create(&args, &timer) == ESP_OK) esp_timer_start_once(timer, 3 * 60 * 1000000ULL);
  }
  return true;
}

static void bbs_trial_passed() {
  if (bbs_trial && esp_ota_mark_app_valid_cancel_rollback() == ESP_OK) bbs_trial = false;
}

class BbsUpdate {
  static const uint32_t OPEN_MS = 10 * 60 * 1000;

  bool _open = false;
  uint32_t _since = 0;
  AsyncWebServer *_server = nullptr;

  // The same page as MeshCore's own repeaters, but behind a password
  void open() {
    WiFi.persistent(false);
    // Random numbers are only truly random with Wi-Fi on
    WiFi.mode(WIFI_AP);
    static const char letters[] = "abcdefghijkmnpqrstuvwxyz23456789"; // 32: no l, o, 0 or 1
    char pass[11] = {0};
    for (int i = 0; i < 10; i++) pass[i] = letters[esp_random() & 31];
    WiFi.softAP("NanoBBS-update", pass, 1, 0, 2);
    if (!_server) {
      _server = new AsyncWebServer(80);
      _server->on("/", [](AsyncWebServerRequest *r) { r->redirect("/update"); });
      AsyncElegantOTA.setID("NanoBBS");
      AsyncElegantOTA.begin(_server);
    }
    _server->begin();
    int n = snprintf((char *)bbs_input(), 150,
                     "Within 10 minutes: join Wi-Fi NanoBBS-update, password %s, open http://%s and pick the new file.",
                     pass, WiFi.softAPIP().toString().c_str());
    bbs_tell_updater(n);
    _since = millis();
    _open = true;
  }

  void close() {
    _server->end();
    WiFi.softAPdisconnect(true);
    WiFi.mode(WIFI_OFF);
    _open = false;
  }

public:
  void begin() { bbs_can_update(); }

  void loop() {
    if (!_open) {
      if (bbs_wants_update()) open();
    } else if (millis() - _since > (Update.isRunning() ? 2 : 1) * OPEN_MS) {
      // An upload that has started may finish
      close();
    }
  }
};
