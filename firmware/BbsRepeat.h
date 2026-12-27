// Which packets a board that is also a repeater passes on.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The same rules as MeshCore's repeater with its default settings: at most 64
// hops, 8 for adverts, nothing meant for a named region, and nothing that has
// already been here too often.
#pragma once

#include <Mesh.h>
#include <helpers/RoutingPolicy.h>

inline bool bbsMayForward(const mesh::Packet *packet, const mesh::LocalIdentity &self) {
  if (!packet->isRouteFlood()) return true;
  if (packet->getRouteType() == ROUTE_TYPE_TRANSPORT_FLOOD) return false;
  if (mesh::isFloodHopLimitExceeded(packet, 64, 64, 8)) return false;
  static const uint8_t most[] = {0, 4, 2, 1};
  const uint8_t size = packet->getPathHashSize();
  if (size == 0 || size > 3) return false;
  uint8_t times = 0;
  for (uint8_t i = 0; i < packet->getPathHashCount(); i++) {
    if (self.isHashMatch(packet->path + i * size, size)) times++;
  }
  return times < most[size];
}
