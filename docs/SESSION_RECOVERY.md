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

## Shared countdown and seven-minute auto-pause

The voucher countdown is shared by every phone registered to that voucher. The seven-minute Wi-Fi grace period starts only when **all registered phones are disconnected**.

1. If at least one registered phone remains connected, the shared countdown continues and the seven-minute timer does not start.
2. One phone disconnecting does not pause the voucher or affect another connected phone.
3. When the last connected phone disconnects, the seven-minute grace period starts. The shared countdown continues consuming time during this period.
4. If any registered phone reconnects during the grace period, the shared session continues and the disconnect timer is cleared.
5. If every registered phone remains disconnected for the full seven minutes, LibreFi automatically pauses the shared session. The remaining voucher time is preserved from that point.
6. A registered phone may reconnect after the automatic pause. The session resumes with its existing remaining time; reconnection does not add credit or consume another device slot.
7. A later time when all registered phones disconnect starts a new seven-minute grace period.

For example, if Phone A disconnects while Phone B remains connected, the countdown continues because Phone B is still using the Wi-Fi. If Phone B later disconnects too, the seven-minute timer starts. If neither phone reconnects during those seven minutes, the shared session pauses and preserves the remaining balance.

Recovery restores only the session's actual remaining credit. It never adds new credit or restores time already consumed.

## Device identity and recovery

- A registered browser token, Ed25519 identity key, or unique registered MAC match can identify its existing logical device. Any one valid match is sufficient.
- MAC matching is accepted only when it resolves to one unambiguous registered logical device. An ambiguous MAC must fail safely.
- A registered device can reconnect before or after the shared seven-minute auto-pause. The grace period is not a deadline or waiting period for device authentication.
- Reconnecting a previously registered device does not add credit, consume another device slot, or transfer its identity to another phone.
- A phone whose MAC address changes can still reconnect through its browser token or Ed25519 identity key.
- If browser storage is cleared but the MAC address remains unchanged, the unique registered MAC can recognize the same device and restore its existing session.
- If browser storage is cleared and the MAC address has also changed, LibreFi cannot prove that the browser belongs to the previously registered device. That device cannot be recovered unless its registered identity key is still available.
- A different physical device may join only when the voucher's configured device limit has an available slot. It receives a separate logical device identity.

## Repeated recovery and credential replacement

- A current retail purchase voucher remains reusable for recovery from its registered device after repeated disconnects. Recovery does not redeem its purchased time again.
- The original current coin recovery code remains reusable by its original registered device after repeated disconnects. Successful recovery does not invalidate or replace it.
- A disconnect or successful recovery does not generate a new recovery code.
- Redeeming a new retail purchase voucher replaces the previous recovery credential.
- If a subsequent coin payment is accepted while a retail voucher is the current credential, LibreFi issues a new seven-character coin recovery code. Further coin payments reuse that new code.
- A superseded credential cannot recover the session.
## Recovery dialog

The user recovery dialog accepts both retail voucher codes and seven-character coin recovery codes. When session initialization reports that recovery is required, LibreFi opens that dialog automatically.
