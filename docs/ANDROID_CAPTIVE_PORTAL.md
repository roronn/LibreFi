# Android Captive Portal and Customer Session Synchronization

## Customer page inside Android's Wi-Fi sign-in window

Android captive-portal WebViews now run the same customer session initialization and page UI as a regular browser. The WebView receives its own browser token, and `/api/init` resolves it to the active session already associated with the physical device when that device association is available.

The captive-portal page displays the session countdown, coin insertion, voucher recovery, pause, rates, and other customer controls. It does not automatically redirect customers away from the sign-in window.

The customer page stays inside Android's Wi-Fi sign-in window. LibreFi does not show an **OPEN IN BROWSER** action and does not initiate an external-browser handoff. Customers can still open the portal manually in a regular browser if they choose to do so.

## Server-authoritative countdown synchronization

The customer page initially receives `remaining_seconds` from `/api/init`. It then synchronizes against:

- `POST /api/session/status with the browser token in its JSON body`

The endpoint:
- Authenticates the request using the session's browser token.
- Settles elapsed session time using the existing session accounting rules.
- Returns `remaining_seconds`, `paused`, `status`, and the server timestamp.
- Does not mark the customer Wi-Fi-connected, change the disconnect timestamp, or record new customer activity.

The browser refreshes the displayed countdown every 10 seconds and when the page becomes visible or focused. The timer continues to animate locally between server updates. This keeps the captive-portal WebView and regular browser aligned to the same stored session balance without treating background polling as Wi-Fi activity.

## Customer vendo WebSocket reconnection

The customer coin-insertion socket at `/ws` now retries after an unexpected close:
- It authenticates again with the same browser token.
- The server restores the existing session reservation before looking for another vendo.
- Reconnection does not create another reservation or reset the current 30-second coin-insertion window.
- The heartbeat sends through whichever socket is currently active.
- Explicit customer completion, cancellation, or an empty vendo list stops reconnect attempts.

The separate authenticated device socket at `/ws/vendo` is unchanged. Vendo authentication, payment sequencing, and payment processing are not replaced by this customer-browser reconnect logic.

## Manual verification

1. Open the captive portal on Android and confirm the customer page and countdown load without an automatic redirect.
2. Open `http://10.0.0.1` in the regular browser on the same phone and compare the remaining time. Both pages should represent the same session balance.
3. Leave both pages open for at least 20 seconds. Their displayed countdowns should resynchronize with the server.
4. Background and reopen the Android captive-portal window. Confirm the page refreshes its session status.
5. Confirm there is no LibreFi browser-handoff button or automatic external-browser redirect.
6. During an active coin-insertion window, briefly interrupt the customer browser connection and restore it. Confirm the dialog reconnects to the existing reservation and the original 30-second deadline is not reset.
7. Confirm that closing the coin dialog still sends the existing `DONE` message and ends the reservation normally.
8. Confirm that the independent `/ws/vendo` connection and coin-payment sequence continue to work.
