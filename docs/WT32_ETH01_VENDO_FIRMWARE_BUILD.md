# WT32-ETH01 Vendo Firmware Build

This procedure creates a **local, credential-specific WT32-ETH01 firmware binary** on the Windows installation PC. GitHub Actions intentionally compiles only the placeholder template; it does not receive Vendo credentials and does not publish a template binary as flashable firmware.

## Before building

1. Register the controller in LibreFi Admin → Vendos.
2. Copy the 64-character Vendo ID from the registered Vendo entry.
3. Keep the raw 64-character credential shown when the Vendo was created. The server stores only its hash and will not show the raw credential again.
   - If the credential was not saved, use **Rotate credential** in Admin → Vendos and save the newly displayed credential. The old credential is invalidated.
   - The credential is shown only once; it remains valid until it is rotated or revoked. It is not a one-use login token.
4. Install Arduino CLI on the Windows PC and make sure `arduino-cli` is available in PowerShell's PATH.
5. Connect the WT32-ETH01 to the PC only for later flashing. This build step does not need the board connected.

## Build on Windows

Open PowerShell in the LibreFi repository folder (for example, `C:\Users\Administrator\Downloads\LibreFi2`) and run:

```powershell
Set-ExecutionPolicy -Scope Process Bypass
.\scripts\build-wt32-firmware.ps1
```

The script prompts for the Vendo ID and a hidden credential input. It then:

- Copies `esp8266.ino` to a temporary sketch folder.
- Replaces only the two expected credential placeholders in that temporary copy.
- Installs/updates the Arduino ESP32 platform and the ArduinoJson/WebSockets libraries.
- Compiles for `esp32:esp32:wt32-eth01`, matching the WT32 CI board target.
- Keeps the temporary sketch and Arduino build intermediates in a unique temporary folder, then deletes that folder after compilation.

The original `esp8266.ino` is not modified. Credentials are not sent to GitHub, written to GitHub Actions secrets, or printed by the script.

## Output

On success, the local firmware binary is:

```
firmware-build\wt32-eth01\LibreFiVendo.ino.bin
```

The output directory is ignored by Git. The binary contains the Vendo credential, so keep it private. Do not upload it to a public repository, attach it to a public issue, or share it with another Vendo.

You can choose another output directory:

```powershell
.\scripts\build-wt32-firmware.ps1 -OutputDirectory "D:\LibreFiFirmware\Vendo1"
```

## Flashing is a separate step

The build script **does not flash** the WT32. Before flashing, confirm the exact WT32-ETH01 board revision, USB-to-TTL adapter voltage (3.3V UART logic), wiring, and COM port. Use a dedicated flash/verification procedure only after those details are confirmed.

A successful compile proves source compatibility with the selected Arduino board target; it does not prove the physical coin acceptor inhibit circuit works. The current wiring note records GPIO14 as not connected to the acceptor's physical control circuit. Do not treat the firmware's acceptor state as proof that the physical acceptor is inhibited.
