#if defined(ESP8266)
#include <ESP8266WiFi.h>
#include <bearssl/bearssl.h>
#include <EEPROM.h>
#elif defined(ESP32)
#include <WiFi.h>
#include <ETH.h>
#include <Network.h>
#include <esp_random.h>
#include <mbedtls/base64.h>
#include <mbedtls/gcm.h>
#include <mbedtls/md.h>
#include <mbedtls/sha256.h>
#include <EEPROM.h>
#else
#error "This sketch supports ESP8266 or ESP32 boards."
#endif

#include <ArduinoJson.h>
#include <WebSocketsClient.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

// ==================== DEVICE CONFIGURATION ====================
// Copy the vendo ID and one-time credential from Admin > Registered vendos.
// Never reuse another vendo's credential.
const char *WIFI_SSID = "Netsnoop PisoWifi 2.4GHz";
const char *WIFI_PASS = "";
const char *WS_HOST = "10.40.0.1";
const uint16_t WS_PORT = 80;
const char *WS_PATH = "/ws/vendo";
const char *VENDO_ID = "PASTE_VENDO_ID_HERE";
const char *VENDO_CREDENTIAL = "PASTE_ONE_TIME_VENDO_CREDENTIAL_HERE";
// =============================================================

// Existing hardware wiring; do not change.
#define COIN_PIN 4
#define SLOT_PIN 14
#define LED_PIN 15

// Preserve the approved timing.
static const uint32_t DEFAULT_DEBOUNCE_TIME_MS = 50;
static const uint32_t DEFAULT_CREDIT_DELAY_MS = 200;
static const uint32_t STATUS_INTERVAL_MS = 1000;
static const uint32_t PAYMENT_RETRY_MS = 1500;
static const uint32_t ACCEPTOR_LEASE_MAX_MS = 3000;

static const uint32_t EEPROM_BYTES = 512;
static const uint32_t STATE_MAGIC = 0x4C465632; // "LFV2"
static const uint16_t STATE_VERSION = 2;

struct __attribute__((packed)) DeviceState {
  uint32_t magic;
  uint16_t version;
  uint64_t nextSequence;
  uint8_t pending;
  uint8_t reservationClosing;
  uint16_t reserved;
  uint32_t coinValuePerPulse;
  uint32_t pulseDebounceMs;
  uint32_t pulseBatchDelayMs;
  uint32_t pendingPulseCount;
  uint32_t pendingAmount;
  uint64_t pendingSequence;
  uint64_t pendingTimestamp;
  uint32_t queuedPulseCount;
  char reservationSessionId[129];
  char pendingEventId[80];
  uint32_t checksum;
};

DeviceState deviceState;
bool storageHealthy = false;
bool authenticated = false;
bool authSent = false;
bool acceptorEnabled = false;
bool sessionActive = false;
bool serverReservationKnown = false;
bool forceBatch = false;
uint32_t acceptorLeaseDeadline = 0;
uint32_t lastStatusSent = 0;
uint32_t lastPaymentSent = 0;
uint32_t lastDrainSent = 0;
uint32_t lastPulseBatchAt = 0;
volatile uint32_t configuredDebounceMs = DEFAULT_DEBOUNCE_TIME_MS;
uint32_t configuredBatchDelayMs = DEFAULT_CREDIT_DELAY_MS;
uint32_t lastLedToggleAt = 0;
bool ledState = false;
String deviceTag;

volatile uint32_t pulseBuffer = 0;
volatile uint32_t diagnosticPulseCount = 0; // Permanent GPIO4 troubleshooting counter.
int lastCoinPinDiagnosticState = -1; // -1 forces a reading at each acceptor opening.
volatile uint32_t lastAcceptedPulseMs = 0;
uint32_t uncommittedPulseCount = 0;
WebSocketsClient webSocket;

#if defined(ESP32)
enum class ActiveNetwork : uint8_t { NONE, ETHERNET, WIFI };
static const uint32_t ETHERNET_STARTUP_GRACE_MS = 10000;
static const uint32_t WIFI_RETRY_INTERVAL_MS = 10000;
static const uint8_t WT32_ETH_PHY_ADDR = 1;
static const int WT32_ETH_PHY_MDC = 23;
static const int WT32_ETH_PHY_MDIO = 18;
static const int WT32_ETH_PHY_POWER = 16;
ActiveNetwork activeNetwork = ActiveNetwork::NONE;
bool wifiStarted = false;
bool networkManagerStarted = false;
uint32_t networkStartedAt = 0;
uint32_t lastWifiRetryAt = 0;
#endif

uint8_t verifier[32];
uint8_t sessionKey[32];
uint8_t authChallenge[32];

// -------------------- Persistent state --------------------
uint32_t stateChecksum(const DeviceState &state) {
  const uint8_t *bytes = reinterpret_cast<const uint8_t *>(&state);
  uint32_t crc = 0xFFFFFFFF;
  for (size_t i = 0; i < offsetof(DeviceState, checksum); ++i) {
    crc ^= bytes[i];
    for (uint8_t bit = 0; bit < 8; ++bit) {
      crc = (crc >> 1) ^ (0xEDB88320UL & (-(int32_t)(crc & 1)));
    }
  }
  return ~crc;
}

bool saveState() {
  if (!storageHealthy) return false;
  deviceState.magic = STATE_MAGIC;
  deviceState.version = STATE_VERSION;
  deviceState.checksum = stateChecksum(deviceState);
  EEPROM.put(0, deviceState);
  if (!EEPROM.commit()) {
    storageHealthy = false;
    digitalWrite(SLOT_PIN, LOW);
    acceptorEnabled = false;
    sessionActive = false;
    Serial.println("[STORE] EEPROM commit failed; acceptor locked closed.");
    return false;
  }
  return true;
}

bool loadState() {
  bool erased = true;
  for (size_t i = 0; i < sizeof(DeviceState); ++i) {
    if (EEPROM.read(i) != 0xFF) {
      erased = false;
      break;
    }
  }

  if (erased) {
    memset(&deviceState, 0, sizeof(deviceState));
    deviceState.magic = STATE_MAGIC;
    deviceState.version = STATE_VERSION;
    deviceState.nextSequence = 1;
    deviceState.coinValuePerPulse = 1;
    deviceState.pulseDebounceMs = DEFAULT_DEBOUNCE_TIME_MS;
    deviceState.pulseBatchDelayMs = DEFAULT_CREDIT_DELAY_MS;
    storageHealthy = true;
    return saveState();
  }

  EEPROM.get(0, deviceState);
  if (deviceState.magic != STATE_MAGIC ||
      deviceState.version != STATE_VERSION ||
      deviceState.nextSequence == 0 ||
      deviceState.coinValuePerPulse == 0 ||
      deviceState.coinValuePerPulse > 1000 ||
      deviceState.pulseDebounceMs < 10 || deviceState.pulseDebounceMs > 500 ||
      deviceState.pulseBatchDelayMs < 50 || deviceState.pulseBatchDelayMs > 1000 ||
      deviceState.checksum != stateChecksum(deviceState) ||
      deviceState.reservationSessionId[sizeof(deviceState.reservationSessionId) - 1] != '\0' ||
      deviceState.pendingEventId[sizeof(deviceState.pendingEventId) - 1] != '\0') {
    storageHealthy = false;
    Serial.println("[STORE] State is invalid/corrupt; refusing to reset payment sequence.");
    return false;
  }

  configuredDebounceMs = deviceState.pulseDebounceMs;
  configuredBatchDelayMs = deviceState.pulseBatchDelayMs;
  storageHealthy = true;
  return true;
}

// -------------------- Base64 --------------------
#if defined(ESP8266)
static const char B64_CHARS[] =
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

String base64Encode(const uint8_t *data, size_t len) {
  String out;
  out.reserve(((len + 2) / 3) * 4);
  for (size_t i = 0; i < len; i += 3) {
    uint32_t a = data[i];
    uint32_t b = (i + 1 < len) ? data[i + 1] : 0;
    uint32_t c = (i + 2 < len) ? data[i + 2] : 0;
    uint32_t triple = (a << 16) | (b << 8) | c;
    out += B64_CHARS[(triple >> 18) & 0x3F];
    out += B64_CHARS[(triple >> 12) & 0x3F];
    out += (i + 1 < len) ? B64_CHARS[(triple >> 6) & 0x3F] : '=';
    out += (i + 2 < len) ? B64_CHARS[triple & 0x3F] : '=';
  }
  return out;
}

int base64Value(char ch) {
  if (ch >= 'A' && ch <= 'Z') return ch - 'A';
  if (ch >= 'a' && ch <= 'z') return ch - 'a' + 26;
  if (ch >= '0' && ch <= '9') return ch - '0' + 52;
  if (ch == '+') return 62;
  if (ch == '/') return 63;
  return -1;
}

bool base64Decode(const String &input, uint8_t **output, size_t *outputLen) {
  size_t capacity = (input.length() * 3) / 4 + 4;
  uint8_t *buffer = static_cast<uint8_t *>(malloc(capacity));
  if (!buffer) return false;
  uint32_t accumulator = 0;
  int bits = 0;
  size_t used = 0;
  for (size_t i = 0; i < input.length(); ++i) {
    char ch = input[i];
    if (ch == '=') break;
    int value = base64Value(ch);
    if (value < 0) {
      if (ch == '\r' || ch == '\n' || ch == ' ' || ch == '\t') continue;
      free(buffer);
      return false;
    }
    accumulator = (accumulator << 6) | (uint32_t)value;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      if (used >= capacity) {
        free(buffer);
        return false;
      }
      buffer[used++] = (uint8_t)((accumulator >> bits) & 0xFF);
    }
  }
  *output = buffer;
  *outputLen = used;
  return true;
}
#else
String base64Encode(const uint8_t *data, size_t len) {
  size_t required = 0;
  mbedtls_base64_encode(nullptr, 0, &required, data, len);
  unsigned char *buffer = static_cast<unsigned char *>(malloc(required + 1));
  if (!buffer) return "";
  if (mbedtls_base64_encode(buffer, required + 1, &required, data, len) != 0) {
    free(buffer);
    return "";
  }
  buffer[required] = 0;
  String result(reinterpret_cast<char *>(buffer));
  free(buffer);
  return result;
}

bool base64Decode(const String &input, uint8_t **output, size_t *outputLen) {
  size_t required = 0;
  if (mbedtls_base64_decode(nullptr, 0, &required,
                            reinterpret_cast<const unsigned char *>(input.c_str()),
                            input.length()) != MBEDTLS_ERR_BASE64_BUFFER_TOO_SMALL &&
      required == 0) return false;
  uint8_t *buffer = static_cast<uint8_t *>(malloc(required + 1));
  if (!buffer) return false;
  if (mbedtls_base64_decode(buffer, required + 1, outputLen,
                            reinterpret_cast<const unsigned char *>(input.c_str()),
                            input.length()) != 0) {
    free(buffer);
    return false;
  }
  *output = buffer;
  return true;
}
#endif

// -------------------- SHA-256 and HMAC-SHA256 --------------------
bool sha256Bytes(const uint8_t *input, size_t length, uint8_t output[32]) {
#if defined(ESP8266)
  br_sha256_context ctx;
  br_sha256_init(&ctx);
  br_sha256_update(&ctx, input, length);
  br_sha256_out(&ctx, output);
  return true;
#else
  return mbedtls_sha256(input, length, output, 0) == 0;
#endif
}

bool hmacSha256(const uint8_t key[32], const uint8_t *data, size_t length,
                uint8_t output[32]) {
#if defined(ESP8266)
  br_hmac_key_context keyContext;
  br_hmac_context context;
  br_hmac_key_init(&keyContext, &br_sha256_vtable, key, 32);
  br_hmac_init(&context, &keyContext, 32);
  br_hmac_update(&context, data, length);
  return br_hmac_out(&context, output) == 32;
#else
  const mbedtls_md_info_t *info = mbedtls_md_info_from_type(MBEDTLS_MD_SHA256);
  return info && mbedtls_md_hmac(info, key, 32, data, length, output) == 0;
#endif
}

bool makeAuthMaterial(const char *domain, const uint8_t challenge[32],
                      uint8_t output[32]) {
  const size_t idLength = strlen(VENDO_ID);
  if (idLength > 128) return false;
  uint8_t message[24 + 4 + 128 + 32];
  size_t offset = 0;
  const size_t domainLength = strlen(domain);
  memcpy(message + offset, domain, domainLength);
  offset += domainLength;
  uint32_t length = (uint32_t)idLength;
  message[offset++] = (uint8_t)(length >> 24);
  message[offset++] = (uint8_t)(length >> 16);
  message[offset++] = (uint8_t)(length >> 8);
  message[offset++] = (uint8_t)length;
  memcpy(message + offset, VENDO_ID, idLength);
  offset += idLength;
  memcpy(message + offset, challenge, 32);
  offset += 32;
  return hmacSha256(verifier, message, offset, output);
}

// -------------------- AES-256-GCM --------------------
// The server envelope is Base64([12-byte nonce][ciphertext][16-byte tag]).
bool encryptPayload(const String &plain, String &encoded) {
  const size_t plainLength = plain.length();
  uint8_t *combined = static_cast<uint8_t *>(malloc(12 + plainLength + 16));
  if (!combined) return false;
  uint8_t *ciphertext = combined + 12;
  uint8_t tag[16];
  uint8_t *iv = combined;
#if defined(ESP8266)
  for (int i = 0; i < 12; ++i) iv[i] = (uint8_t)os_random();
  br_gcm_context gcm;
  br_aes_ct_ctr_keys aes;
  br_aes_ct_ctr_init(&aes, sessionKey, sizeof(sessionKey));
  br_gcm_init(&gcm, &aes.vtable, br_ghash_ctmul32);
  br_gcm_reset(&gcm, iv, 12);
  br_gcm_flip(&gcm);
  memcpy(ciphertext, plain.c_str(), plainLength);
  br_gcm_run(&gcm, 1, ciphertext, plainLength);
  br_gcm_get_tag(&gcm, tag);
#else
  for (int i = 0; i < 12; ++i) iv[i] = (uint8_t)esp_random();
  mbedtls_gcm_context gcm;
  mbedtls_gcm_init(&gcm);
  if (mbedtls_gcm_setkey(&gcm, MBEDTLS_CIPHER_ID_AES, sessionKey, 256) != 0 ||
      mbedtls_gcm_crypt_and_tag(&gcm, MBEDTLS_GCM_ENCRYPT, plainLength,
                                iv, 12, nullptr, 0,
                                reinterpret_cast<const unsigned char *>(plain.c_str()),
                                ciphertext, 16, tag) != 0) {
    mbedtls_gcm_free(&gcm);
    free(combined);
    return false;
  }
  mbedtls_gcm_free(&gcm);
#endif
  memcpy(combined + 12 + plainLength, tag, 16);
  encoded = base64Encode(combined, 12 + plainLength + 16);
  free(combined);
  return encoded.length() > 0;
}

bool decryptPayload(const uint8_t *input, size_t inputLength, String &plain) {
  if (inputLength < 28) return false;
  const size_t cipherLength = inputLength - 28;
  uint8_t *buffer = static_cast<uint8_t *>(malloc(cipherLength + 1));
  if (!buffer) return false;
  memcpy(buffer, input + 12, cipherLength);
  const uint8_t *iv = input;
  const uint8_t *tag = input + 12 + cipherLength;
  bool valid = false;
#if defined(ESP8266)
  br_gcm_context gcm;
  br_aes_ct_ctr_keys aes;
  br_aes_ct_ctr_init(&aes, sessionKey, sizeof(sessionKey));
  br_gcm_init(&gcm, &aes.vtable, br_ghash_ctmul32);
  br_gcm_reset(&gcm, iv, 12);
  br_gcm_flip(&gcm);
  br_gcm_run(&gcm, 0, buffer, cipherLength);
  valid = br_gcm_check_tag(&gcm, tag) == 1;
#else
  mbedtls_gcm_context gcm;
  mbedtls_gcm_init(&gcm);
  if (mbedtls_gcm_setkey(&gcm, MBEDTLS_CIPHER_ID_AES, sessionKey, 256) == 0) {
    valid = mbedtls_gcm_auth_decrypt(&gcm, cipherLength, iv, 12, nullptr, 0,
                                     tag, 16, input + 12, buffer) == 0;
  }
  mbedtls_gcm_free(&gcm);
#endif
  if (!valid) {
    free(buffer);
    return false;
  }
  buffer[cipherLength] = 0;
  plain = String(reinterpret_cast<char *>(buffer));
  free(buffer);
  return true;
}

// -------------------- Protocol framing --------------------
bool sendEncryptedJson(const String &plain) {
  if (!authenticated || !webSocket.isConnected()) return false;
  String payload;
  if (!encryptPayload(plain, payload)) return false;
  JsonDocument envelope;
  envelope["type"] = "ENCRYPTED";
  envelope["payload"] = payload;
  String wire;
  serializeJson(envelope, wire);
  return webSocket.sendTXT(wire);
}

void sendStatus() {
  sendEncryptedJson("{\"type\":\"STATUS\"}");
}

void sendHello() {
  JsonDocument hello;
  hello["type"] = "HELLO";
  hello["vendo_id"] = VENDO_ID;
  String wire;
  serializeJson(hello, wire);
  webSocket.sendTXT(wire);
}

bool sendAuth(const uint8_t challenge[32]) {
  uint8_t proof[32];
  if (!makeAuthMaterial("LibreFi/vendo-auth/v1", challenge, proof)) return false;
  JsonDocument auth;
  auth["type"] = "AUTH";
  auth["proof"] = base64Encode(proof, sizeof(proof));
  String wire;
  serializeJson(auth, wire);
  if (!webSocket.sendTXT(wire)) return false;
  if (!makeAuthMaterial("LibreFi/vendo-session/v1", challenge, sessionKey)) return false;
  authSent = true;
  return true;
}

// -------------------- Acceptor and durable payment queue --------------------
void closeAcceptorNow() {
  const bool wasOpen = acceptorEnabled;
  acceptorEnabled = false;
  if (wasOpen) Serial.println("[ACCEPTOR] CLOSED");
  digitalWrite(SLOT_PIN, LOW); // Approved polarity: LOW = inhibit/closed.
  sessionActive = false;
  forceBatch = true;
}

void openAcceptorForLease(uint32_t leaseMs) {
  if (!storageHealthy || !serverReservationKnown ||
      strlen(deviceState.reservationSessionId) == 0 ||
      leaseMs == 0) {
    closeAcceptorNow();
    return;
  }
  if (leaseMs > ACCEPTOR_LEASE_MAX_MS) leaseMs = ACCEPTOR_LEASE_MAX_MS;
  acceptorLeaseDeadline = millis() + leaseMs;
  if (!acceptorEnabled) Serial.println("[ACCEPTOR] OPEN");
  acceptorEnabled = true;
  sessionActive = true;
  lastCoinPinDiagnosticState = -1;
  digitalWrite(SLOT_PIN, HIGH); // Approved polarity: HIGH = accept/open.
}

void IRAM_ATTR onCoinInterrupt() {
  if (!acceptorEnabled) return;
  const uint32_t now = millis();
  if ((uint32_t)(now - lastAcceptedPulseMs) < configuredDebounceMs) return;
  lastAcceptedPulseMs = now;
  if (pulseBuffer < UINT32_MAX) pulseBuffer++;
  if (diagnosticPulseCount < UINT32_MAX) diagnosticPulseCount++; // Diagnostic only; payment count remains pulseBuffer.
}

void failClosed(const char *reason) {
  closeAcceptorNow();
  storageHealthy = false;
  Serial.print("[SAFE] ");
  Serial.println(reason);
}

bool createPendingEventFromQueue(bool persist = true) {
  if (deviceState.pending || deviceState.queuedPulseCount == 0) return true;
  if (strlen(deviceState.reservationSessionId) == 0 ||
      deviceState.nextSequence == 0 ||
      deviceState.nextSequence == UINT64_MAX) return false;

  const uint64_t amount =
      (uint64_t)deviceState.queuedPulseCount * deviceState.coinValuePerPulse;
  if (amount == 0 || amount > UINT32_MAX) return false;

  deviceState.pending = 1;
  deviceState.pendingPulseCount = deviceState.queuedPulseCount;
  deviceState.pendingAmount = (uint32_t)amount;
  deviceState.pendingSequence = deviceState.nextSequence;
  deviceState.pendingTimestamp = millis();
  deviceState.queuedPulseCount = 0;

  char sequenceText[24];
  snprintf(sequenceText, sizeof(sequenceText), "%llu",
           (unsigned long long)deviceState.pendingSequence);
  String eventId = deviceTag + "-" + sequenceText;
  if (eventId.length() >= sizeof(deviceState.pendingEventId)) return false;
  memset(deviceState.pendingEventId, 0, sizeof(deviceState.pendingEventId));
  eventId.toCharArray(deviceState.pendingEventId, sizeof(deviceState.pendingEventId));
  return persist ? saveState() : true;
}

void processPulseBatch() {
  uint32_t received = 0;
  noInterrupts();
  received = pulseBuffer;
  pulseBuffer = 0;
  interrupts();

  const uint32_t now = millis();
  if (received > 0) {
    if (UINT32_MAX - uncommittedPulseCount < received) {
      failClosed("Uncommitted pulse buffer overflow.");
      return;
    }
    uncommittedPulseCount += received;
    lastPulseBatchAt = now;
  }

  if (uncommittedPulseCount > 0 &&
      (forceBatch || (uint32_t)(now - lastPulseBatchAt) >= configuredBatchDelayMs)) {
    if (strlen(deviceState.reservationSessionId) == 0) {
      failClosed("Received coin pulses without a reservation ID.");
      return;
    }
    if (UINT32_MAX - deviceState.queuedPulseCount < uncommittedPulseCount) {
      failClosed("Persistent pulse queue overflow.");
      return;
    }
    deviceState.queuedPulseCount += uncommittedPulseCount;
    Serial.printf("[PAYMENT] Batch queued: %lu pulse(s)\n",
                  (unsigned long)uncommittedPulseCount);
    uncommittedPulseCount = 0;
    forceBatch = false;

    // Persist queued pulses and a newly created pending event in one commit.
    if (!deviceState.pending && deviceState.queuedPulseCount > 0) {
      if (!createPendingEventFromQueue(false)) {
        failClosed("Could not create a payment event from the pulse batch.");
        return;
      }
    }
    if (!saveState()) return;
  } else if (!deviceState.pending && deviceState.queuedPulseCount > 0) {
    if (!createPendingEventFromQueue()) {
      failClosed("Could not create or persist a payment event.");
      return;
    }
  }
  if (forceBatch && uncommittedPulseCount == 0) forceBatch = false;
}

void sendPendingPayment() {
  if (!storageHealthy || !authenticated || !serverReservationKnown ||
      !deviceState.pending || strlen(deviceState.reservationSessionId) == 0) return;

  const uint32_t now = millis();
  if ((uint32_t)(now - lastPaymentSent) < PAYMENT_RETRY_MS) return;

  JsonDocument payment;
  payment["type"] = "PAYMENT";
  payment["event_id"] = deviceState.pendingEventId;
  payment["sequence"] = deviceState.pendingSequence;
  payment["reservation_session_id"] = deviceState.reservationSessionId;
  payment["amount"] = deviceState.pendingAmount;
  payment["pulse_count"] = deviceState.pendingPulseCount;
  payment["device_timestamp"] = deviceState.pendingTimestamp;
  String plain;
  serializeJson(payment, plain);
  if (sendEncryptedJson(plain)) {
    lastPaymentSent = now;
    Serial.printf("[PAYMENT] Sent event %s (%lu pulses, amount %lu)\n",
                  deviceState.pendingEventId,
                  (unsigned long)deviceState.pendingPulseCount,
                  (unsigned long)deviceState.pendingAmount);
  }
}

void sendReservationDrained() {
  uint32_t bufferedPulses = 0;
  noInterrupts();
  bufferedPulses = pulseBuffer;
  interrupts();

  if (!storageHealthy || !authenticated || !serverReservationKnown ||
      !deviceState.reservationClosing || deviceState.pending ||
      deviceState.queuedPulseCount != 0 || uncommittedPulseCount != 0 ||
      bufferedPulses != 0 ||
      strlen(deviceState.reservationSessionId) == 0) return;

  const uint32_t now = millis();
  if ((uint32_t)(now - lastDrainSent) < PAYMENT_RETRY_MS) return;

  JsonDocument drained;
  drained["type"] = "RESERVATION_DRAINED";
  drained["reservation_session_id"] = deviceState.reservationSessionId;
  String plain;
  serializeJson(drained, plain);
  if (sendEncryptedJson(plain)) lastDrainSent = now;
}

void handlePaymentAck(const JsonDocument &doc) {
  const char *eventId = doc["event_id"] | "";
  if (!deviceState.pending || strcmp(eventId, deviceState.pendingEventId) != 0) return;

  // Keep the event until the ACK state is durably committed. If commit fails,
  // the old event will be retried after reboot and deduplicated by the server.
  deviceState.pending = 0;
  deviceState.pendingPulseCount = 0;
  deviceState.pendingAmount = 0;
  deviceState.pendingSequence = 0;
  deviceState.pendingTimestamp = 0;
  memset(deviceState.pendingEventId, 0, sizeof(deviceState.pendingEventId));
  if (deviceState.nextSequence == UINT64_MAX) {
    failClosed("Payment sequence exhausted.");
    return;
  }
  deviceState.nextSequence++;
  if (!saveState()) return;

  lastPaymentSent = 0;
  if (deviceState.queuedPulseCount > 0) {
    if (!createPendingEventFromQueue()) {
      failClosed("Could not persist the next queued payment.");
      return;
    }
  }
  sendPendingPayment();
  sendReservationDrained();
}

void handleReservationStatus(const JsonDocument &doc) {
  const char *serverSession = doc["reservation_session_id"] | "";
  const uint32_t configuredCoinValue = doc["coin_value_per_pulse"] | 1;
  const uint32_t configuredDebounce = doc["pulse_debounce_ms"] | DEFAULT_DEBOUNCE_TIME_MS;
  const uint32_t configuredBatchDelay = doc["pulse_batch_delay_ms"] | DEFAULT_CREDIT_DELAY_MS;
  const bool openCommand = doc["type"] == "COIN_ACCEPTOR_OPEN";
  const bool closingCommand = doc["type"] == "COIN_ACCEPTOR_CLOSE";

  serverReservationKnown = true;
  if (strlen(serverSession) == 0) {
    closeAcceptorNow();
    serverReservationKnown = false;
    return;
  }

  uint32_t bufferedPulses = 0;
  noInterrupts();
  bufferedPulses = pulseBuffer;
  interrupts();

  const bool hasQueuedPayments =
      deviceState.pending || deviceState.queuedPulseCount > 0 ||
      uncommittedPulseCount > 0 || bufferedPulses > 0;
  const bool sameReservation =
      strcmp(deviceState.reservationSessionId, serverSession) == 0;

  if (!sameReservation && hasQueuedPayments) {
    closeAcceptorNow();
    serverReservationKnown = false;
    Serial.println("[SAFE] Server reservation differs from persisted pending payment.");
    return;
  }

  if (!sameReservation) {
    memset(deviceState.reservationSessionId, 0, sizeof(deviceState.reservationSessionId));
    strncpy(deviceState.reservationSessionId, serverSession,
            sizeof(deviceState.reservationSessionId) - 1);
  }

  if (configuredCoinValue == 0 || configuredCoinValue > 1000 ||
      configuredDebounce < 10 || configuredDebounce > 500 ||
      configuredBatchDelay < 50 || configuredBatchDelay > 1000) {
    failClosed("Server supplied invalid coin pulse settings.");
    return;
  }

  bool stateChanged = !sameReservation;
  if (!hasQueuedPayments) {
    if (deviceState.coinValuePerPulse != configuredCoinValue) {
      deviceState.coinValuePerPulse = configuredCoinValue;
      stateChanged = true;
    }
    if (deviceState.pulseDebounceMs != configuredDebounce) {
      deviceState.pulseDebounceMs = configuredDebounce;
      stateChanged = true;
    }
    if (deviceState.pulseBatchDelayMs != configuredBatchDelay) {
      deviceState.pulseBatchDelayMs = configuredBatchDelay;
      stateChanged = true;
    }
  }
  const uint8_t nextReservationClosing = closingCommand ? 1 : 0;
  if (deviceState.reservationClosing != nextReservationClosing) {
    deviceState.reservationClosing = nextReservationClosing;
    stateChanged = true;
  }
  if (stateChanged && !saveState()) return;
  configuredDebounceMs = deviceState.pulseDebounceMs;
  configuredBatchDelayMs = deviceState.pulseBatchDelayMs;

  if (closingCommand) {
    closeAcceptorNow();
    processPulseBatch();
    sendPendingPayment();
    sendReservationDrained();
  } else if (openCommand) {
    openAcceptorForLease(doc["lease_ms"] | 0);
  } else {
    closeAcceptorNow();
  }
}

void processApplicationMessage(const String &plain) {
  JsonDocument doc;
  if (deserializeJson(doc, plain)) {
    Serial.println("[JSON] Invalid decrypted application message.");
    return;
  }

  const char *type = doc["type"] | "";
  if (strcmp(type, "COIN_ACCEPTOR_OPEN") == 0 ||
      strcmp(type, "COIN_ACCEPTOR_CLOSE") == 0) {
    handleReservationStatus(doc);
  } else if (strcmp(type, "PAYMENT_ACCEPTED") == 0 ||
             strcmp(type, "PAYMENT_DUPLICATE") == 0) {
    handlePaymentAck(doc);
  } else if (strcmp(type, "PAYMENT_REJECTED") == 0) {
    Serial.printf("[PAYMENT] Server rejected pending event; retaining it: %s\n",
                  doc["reason"] | "unspecified reason");
    lastPaymentSent = millis();
  } else if (strcmp(type, "RESERVATION_DRAINED_ACK") == 0) {
    const char *sessionId = doc["reservation_session_id"] | "";
    const bool released = doc["released"] | false;
    const bool alreadyReleased = doc["already_released"] | false;
    if (strcmp(sessionId, deviceState.reservationSessionId) == 0 &&
        !deviceState.pending && deviceState.queuedPulseCount == 0) {
      if (released || alreadyReleased) {
        memset(deviceState.reservationSessionId, 0, sizeof(deviceState.reservationSessionId));
        deviceState.reservationClosing = 0;
        serverReservationKnown = false;
        if (!saveState()) return;
        Serial.println("[RESERVATION] Server confirmed reservation release.");
      } else {
        // The server still owns this reservation. Keep its identity and retry
        // the drain request after the normal retry interval.
        Serial.println("[RESERVATION] Drain not confirmed; retaining reservation and retrying.");
      }
    }
  }
}

void processWebSocketText(const String &message) {
  JsonDocument doc;
  if (deserializeJson(doc, message)) return;
  const char *type = doc["type"] | "";

  if (!authenticated) {
    if (strcmp(type, "CHALLENGE") == 0 && !authSent) {
      const String challengeText = doc["challenge"] | "";
      uint8_t *decoded = nullptr;
      size_t decodedLength = 0;
      if (!base64Decode(challengeText, &decoded, &decodedLength) || decodedLength != 32) {
        if (decoded) free(decoded);
        Serial.println("[AUTH] Invalid challenge.");
        return;
      }
      memcpy(authChallenge, decoded, 32);
      free(decoded);
      if (!sendAuth(authChallenge)) {
        Serial.println("[AUTH] Could not create/send authentication proof.");
        return;
      }
      Serial.println("[AUTH] Proof sent.");
      return;
    }

    if (strcmp(type, "AUTH_OK") == 0 && authSent) {
      authenticated = true;
      lastStatusSent = 0;
      Serial.println("[AUTH] Authenticated with /ws/vendo.");
      sendStatus();
      lastStatusSent = millis();
    }
    return;
  }

  if (strcmp(type, "ENCRYPTED") != 0) return;
  const String payload = doc["payload"] | "";
  uint8_t *decoded = nullptr;
  size_t decodedLength = 0;
  if (!base64Decode(payload, &decoded, &decodedLength)) return;

  String plain;
  const bool valid = decryptPayload(decoded, decodedLength, plain);
  free(decoded);
  if (!valid) {
    Serial.println("[ENC] Rejected invalid AES-GCM frame.");
    return;
  }
  processApplicationMessage(plain);
}

// -------------------- WebSocket lifecycle --------------------
void webSocketEvent(WStype_t type, uint8_t *payload, size_t length) {
  switch (type) {
  case WStype_DISCONNECTED:
    Serial.println("[WS] Disconnected; closing coin acceptor.");
    authenticated = false;
    authSent = false;
    serverReservationKnown = false;
    closeAcceptorNow();
    break;

  case WStype_CONNECTED:
    Serial.println("[WS] Connected to authenticated vendo endpoint.");
    authenticated = false;
    authSent = false;
    serverReservationKnown = false;
    closeAcceptorNow();
    sendHello();
    break;

  case WStype_TEXT: {
    String message;
    message.reserve(length + 1);
    for (size_t i = 0; i < length; ++i) message += (char)payload[i];
    processWebSocketText(message);
    break;
  }

  case WStype_ERROR:
    Serial.println("[WS] Error; coin acceptor remains closed.");
    closeAcceptorNow();
    break;

  default:
    break;
  }
}

// -------------------- Network selection --------------------
#if defined(ESP32)
void markNetworkChanged(ActiveNetwork nextNetwork) {
  if (activeNetwork == nextNetwork) return;

  // A route change invalidates the old TCP/WebSocket connection. The
  // durable payment queue is deliberately left untouched.
  closeAcceptorNow();
  authenticated = false;
  authSent = false;
  serverReservationKnown = false;
  webSocket.disconnect();
  activeNetwork = nextNetwork;

  if (nextNetwork == ActiveNetwork::ETHERNET) {
    Serial.println("[NET] Using WT32-ETH01 Ethernet.");
  } else if (nextNetwork == ActiveNetwork::WIFI) {
    Serial.println("[NET] Ethernet unavailable; using Wi-Fi fallback.");
  } else {
    Serial.println("[NET] No network interface currently has an IP address.");
  }
}

void manageNetwork() {
  if (!networkManagerStarted) return;
  const uint32_t now = millis();

  // Ethernet always wins. Wi-Fi is stopped while Ethernet is active so
  // connections to the same LAN cannot accidentally use the wrong NIC.
  if (ETH.hasIP()) {
    if (activeNetwork != ActiveNetwork::ETHERNET) {
      Network.setDefaultInterface(ETH);
      if (wifiStarted) {
        WiFi.disconnect(true);
        WiFi.mode(WIFI_OFF);
        wifiStarted = false;
      }
      markNetworkChanged(ActiveNetwork::ETHERNET);
    }
    return;
  }

  const bool ethernetWasActive = activeNetwork == ActiveNetwork::ETHERNET;
  if (ethernetWasActive) {
    markNetworkChanged(ActiveNetwork::NONE);
  }

  // Give Ethernet time to obtain DHCP at boot. If its link/IP is lost
  // later, start the Wi-Fi fallback immediately.
  const bool ethernetStartupExpired =
      (uint32_t)(now - networkStartedAt) >= ETHERNET_STARTUP_GRACE_MS;
  if (!wifiStarted && (ethernetStartupExpired || ethernetWasActive)) {
    WiFi.mode(WIFI_STA);
    WiFi.begin(WIFI_SSID, WIFI_PASS);
    wifiStarted = true;
    lastWifiRetryAt = now;
    Serial.println("[WiFi] Starting fallback connection...");
  }

  if (wifiStarted && WiFi.status() == WL_CONNECTED) {
    if (activeNetwork != ActiveNetwork::WIFI) {
      Network.setDefaultInterface(WiFi.STA);
      markNetworkChanged(ActiveNetwork::WIFI);
      Serial.print("[WiFi] Connected: ");
      Serial.println(WiFi.localIP());
    }
    return;
  }

  if (activeNetwork == ActiveNetwork::WIFI) {
    markNetworkChanged(ActiveNetwork::NONE);
  }

  if (wifiStarted && (uint32_t)(now - lastWifiRetryAt) >= WIFI_RETRY_INTERVAL_MS) {
    lastWifiRetryAt = now;
    Serial.println("[WiFi] Retrying fallback connection...");
    WiFi.reconnect();
  }
}
#endif

// -------------------- Arduino setup and main loop --------------------
void handleLed() {
  const uint32_t now = millis();
  if (!authenticated) {
    if ((uint32_t)(now - lastLedToggleAt) >= 1000) {
      ledState = !ledState;
      digitalWrite(LED_PIN, ledState ? HIGH : LOW);
      lastLedToggleAt = now;
    }
  } else {
    digitalWrite(LED_PIN, sessionActive ? HIGH : LOW);
  }
}

void setup() {
  Serial.begin(115200);
  delay(100);
  Serial.println("\n--- LibreFi Authenticated Vendo Starting ---");

  pinMode(COIN_PIN, INPUT_PULLUP);
  pinMode(SLOT_PIN, OUTPUT);
  pinMode(LED_PIN, OUTPUT);
  digitalWrite(SLOT_PIN, LOW);
  digitalWrite(LED_PIN, LOW);

  EEPROM.begin(EEPROM_BYTES);
  if (!loadState()) {
    digitalWrite(SLOT_PIN, LOW);
    acceptorEnabled = false;
  }

#if defined(ESP8266)
  deviceTag = String(ESP.getChipId(), HEX);
#elif defined(ESP32)
  deviceTag = String((uint32_t)(ESP.getEfuseMac() >> 32), HEX) +
              String((uint32_t)ESP.getEfuseMac(), HEX);
#endif

  if (String(VENDO_ID).startsWith("PASTE_") ||
      String(VENDO_CREDENTIAL).startsWith("PASTE_") ||
      strlen(VENDO_ID) == 0 || strlen(VENDO_CREDENTIAL) == 0) {
    Serial.println("[CONFIG] Set VENDO_ID and VENDO_CREDENTIAL from Admin before use.");
    storageHealthy = false;
    return;
  }

  if (!sha256Bytes(reinterpret_cast<const uint8_t *>(VENDO_CREDENTIAL),
                   strlen(VENDO_CREDENTIAL), verifier)) {
    failClosed("Could not hash the vendo credential.");
    return;
  }

#if defined(ESP32)
  // WT32-ETH01: LAN8720A, PHY address 1, MDC 23, MDIO 18,
  // oscillator enable GPIO16, 50 MHz reference clock on GPIO0.
  Network.begin();
  networkManagerStarted = true;
  networkStartedAt = millis();
  if (!ETH.begin(ETH_PHY_LAN8720, WT32_ETH_PHY_ADDR,
                 WT32_ETH_PHY_MDC, WT32_ETH_PHY_MDIO,
                 WT32_ETH_PHY_POWER, ETH_CLOCK_GPIO0_IN)) {
    Serial.println("[ETH] WT32-ETH01 Ethernet initialization failed.");
  } else {
    Serial.println("[ETH] WT32-ETH01 Ethernet started; waiting for link/DHCP.");
  }
  // Do not block startup waiting for Ethernet or Wi-Fi. The loop manages
  // Ethernet-first selection and starts Wi-Fi only when it is needed.
#else
  WiFi.mode(WIFI_STA);
  WiFi.begin(WIFI_SSID, WIFI_PASS);
  Serial.print("[WiFi] Connecting");
  while (WiFi.status() != WL_CONNECTED) {
    delay(500);
    Serial.print(".");
    handleLed();
  }
  Serial.println();
  Serial.print("[WiFi] Connected: ");
  Serial.println(WiFi.localIP());
#endif

  attachInterrupt(digitalPinToInterrupt(COIN_PIN), onCoinInterrupt, FALLING);

  webSocket.begin(WS_HOST, WS_PORT, WS_PATH);
  webSocket.onEvent(webSocketEvent);
  webSocket.setReconnectInterval(3000);
  Serial.printf("[WS] Connecting to ws://%s:%u%s\n", WS_HOST, WS_PORT, WS_PATH);
}

void loop() {
#if defined(ESP32)
  manageNetwork();
#endif
  webSocket.loop();

  uint32_t detectedPulses = 0;
  noInterrupts();
  detectedPulses = diagnosticPulseCount;
  diagnosticPulseCount = 0;
  interrupts();
  if (detectedPulses > 0) {
    Serial.printf("[COIN] GPIO4 detected %lu pulse(s)\n",
                  (unsigned long)detectedPulses);
  }

  if (acceptorEnabled) {
    const int coinPinState = digitalRead(COIN_PIN);
    if (coinPinState != lastCoinPinDiagnosticState) {
      Serial.printf("[DIAG] GPIO4=%s\\n", coinPinState == HIGH ? "HIGH" : "LOW");
      lastCoinPinDiagnosticState = coinPinState;
    }
  } else {
    lastCoinPinDiagnosticState = -1;
  }

  processPulseBatch();

  const uint32_t now = millis();
  if (acceptorEnabled &&
      (int32_t)(now - acceptorLeaseDeadline) >= 0) {
    Serial.println("[LEASE] Status lease expired; closing coin acceptor.");
    closeAcceptorNow();
  }

  if (authenticated && webSocket.isConnected()) {
    if ((uint32_t)(now - lastStatusSent) >= STATUS_INTERVAL_MS) {
      sendStatus();
      lastStatusSent = now;
    }
    sendPendingPayment();
    sendReservationDrained();
  }

  handleLed();
}
