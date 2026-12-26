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

## Recovery eligibility

Recovery is available only for the original registered device/session association, after the configured Wi-Fi disconnect grace period, and while the session still has remaining time. Recovery does not credit the voucher or coin payment a second time.

The user recovery dialog accepts both retail voucher codes and seven-character coin recovery codes. When session initialization reports that recovery is required, LibreFi opens that dialog automatically.
