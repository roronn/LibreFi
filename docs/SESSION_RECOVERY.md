# Customer Session Recovery

LibreFi keeps one current recovery credential for each customer session. A recovery operation restores only the session's remaining time; it does not add credit.

## Credential formats

- Retail voucher codes are six lowercase alphanumeric characters.
- Coin-funded session recovery codes are seven lowercase alphanumeric characters. Their extra character distinguishes them from retail voucher codes.
- Neither format contains punctuation, spaces, or uppercase letters.

## Coin payments

The first accepted coin payment creates a seven-character coin recovery code and associates it with the customer session. The code is sent to the customer's active coin-insertion WebSocket and shown in the Insert Coin dialog. The browser also saves it locally as `librefi_last_voucher` so the existing recovery dialog can display it later.

Further coin payments reuse the same current coin recovery code. They do not generate a new code for every coin.

Existing six-character coin recovery codes remain valid for sessions created by older LibreFi versions. The next coin payment on such a session upgrades its current coin recovery code to the seven-character format.

## Retail voucher replacement

When a customer redeems a new retail voucher, that voucher becomes the session's current recovery credential and replaces the previous coin recovery code or retail voucher. The previous credential is superseded and cannot recover the session. Its stored record is retained for the existing sales/audit retention rules.

If a later coin payment is accepted after a retail voucher redemption, LibreFi issues a new seven-character coin recovery code and makes that the current credential.

## Recovery eligibility and seven-minute grace period

The seven-minute Wi-Fi disconnect grace period serves two purposes: it limits how much credit is consumed while disconnected, and it prevents immediate recovery during a brief interruption.

1. Recovery remains pending during the first seven minutes after disconnection.
2. During those seven minutes, the session countdown continues.
3. At seven minutes after disconnection, the countdown stops consuming credit.
4. Recovery becomes eligible after the full seven-minute grace period, provided the session still has remaining credit and has not expired.
5. If the session runs out of credit during the first seven minutes, recovery is rejected because the session has expired.
6. When recovery succeeds, LibreFi reconnects the existing session, clears the previous disconnect timestamp, and resumes the countdown.
7. A later disconnection starts a new seven-minute credit-accounting and recovery-grace period.

For example, if a customer disconnects with 30 minutes remaining and recovers after the seven-minute grace period, 23 minutes remain. If the customer disconnects with less than seven minutes remaining, the session may expire before recovery becomes eligible.

Recovery restores only the session's actual remaining credit. It never adds new credit or restores time already consumed.

## Device identity and recovery

- A registered browser token or Ed25519 key continues to identify its existing logical device, even if the observed MAC address changes.
- Multiple browser keys may belong to one logical device when the gateway observes the same registered MAC and the customer presents that session's original current used voucher.
- If browser storage is cleared but the MAC address is unchanged, the original used voucher can recover the existing logical device after the seven-minute grace period. This does not consume another device slot.
- If browser storage is cleared and the MAC address has also changed, LibreFi cannot prove that the browser belongs to the previously registered device. Recovery of that existing device slot is unsupported; the system must not bypass the device limit or transfer the slot.
- A browser in that situation may join only as a new logical device if the voucher is a multi-device voucher with an unused slot. That consumes a separate slot; it does not recover or take over the original device's slot.
- A different physical device may likewise join only when the voucher's configured device limit has an available slot. It receives a separate logical device identity.
- MAC recognition alone never authorizes a session. The original used voucher is also required for MAC-based recovery.

## Repeated recovery and credential replacement

- A current retail purchase voucher remains reusable for recovery from its registered device after repeated disconnects. Recovery does not redeem its purchased time again.
- The original current coin recovery code remains reusable by its original registered device after repeated disconnects. Successful recovery does not invalidate or replace it.
- A disconnect or successful recovery does not generate a new recovery code.
- Redeeming a new retail purchase voucher replaces the previous recovery credential.
- If a subsequent coin payment is accepted while a retail voucher is the current credential, LibreFi issues a new seven-character coin recovery code. Further coin payments reuse that new code.
- A superseded credential cannot recover the session.
## Recovery dialog

The user recovery dialog accepts both retail voucher codes and seven-character coin recovery codes. When session initialization reports that recovery is required, LibreFi opens that dialog automatically.
