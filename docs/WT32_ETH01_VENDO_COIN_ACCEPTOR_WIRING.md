# WT32-ETH01 Vendo Coin Acceptor Wiring

This note records the confirmed coin-pulse wiring for the WT32-ETH01 vendo controller. It does **not** document a physical coin-acceptance inhibit circuit; that control path still needs to be identified and verified.

## Confirmed coin-pulse detection wiring

The coin acceptor's pulse output is isolated through channel 1 of a PC817 optocoupler module:

| Connection | Wiring |
|---|---|
| Coin acceptor 12V | PC817 channel 1 input positive (IN1) |
| Coin acceptor COIN output | PC817 channel 1 input negative (G) |
| PC817 output V1 | WT32-ETH01 GPIO4 |
| PC817 output G | WT32-ETH01 GND |
| Coin acceptor COUNTER terminal | Not connected |

The acceptor's NO switch setting is used. The above input-side polarity was the arrangement that successfully detected coin pulses; the earlier COIN-to-IN1 / acceptor-GND-to-G arrangement did not detect pulses.

The WT32 firmware uses GPIO4 as the coin-pulse input (COIN_PIN) with INPUT_PULLUP and a falling-edge interrupt. Keep the PC817 isolation jumper removed as previously configured.

## Important: GPIO4 is not the acceptor-enable output

- **GPIO4** receives coin-pulse signals through the PC817. It is an input for pulse detection.
- **GPIO14** is currently declared as SLOT_PIN in the firmware, but it is **not connected to the user's acceptor control circuit**. Driving GPIO14 HIGH or LOW therefore does not physically open or inhibit this coin acceptor.
- The firmware's acceptorEnabled flag can ignore coin pulses in software, but that alone does not stop a powered acceptor from physically accepting coins.
- Do not treat the current GPIO14 OPEN/CLOSED log or output as proof that the physical acceptor is being enabled or disabled.

The actual physical acceptance-control method and its WT32 output pin remain **unverified**. Do not connect GPIO14, change acceptor wiring, or assume that the COIN or COUNTER terminals are enable inputs without identifying the acceptor model/control circuit and verifying its documentation first. If the acceptor has no inhibit input, a separately designed power-switching circuit may be required; its wiring and safe polarity must be established before implementation.

## Power and safety

- The acceptor is powered from its 12V supply.
- The step-down converter supplies the WT32-ETH01 as configured.
- **Never connect 12V directly to a WT32-ETH01 GPIO or 3.3V pin.**
- Keep the optocoupler isolation between the acceptor pulse circuit and the WT32 input.

## Firmware pin reference

| Firmware name | GPIO | Current role |
|---|---:|---|
| COIN_PIN | 4 | Coin-pulse input from PC817 |
| SLOT_PIN | 14 | Firmware OPEN/CLOSED output; currently not physically connected to the acceptor control circuit |
| LED_PIN | 15 | Status LED |

This document describes the confirmed wiring and current limitation, not a completed physical acceptor-gating implementation.
