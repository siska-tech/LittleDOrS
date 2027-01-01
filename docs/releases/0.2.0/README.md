# LittleDOʳS 0.2.0 — PicoCalc RP2350

通常配布は AUTO の Core UF2 `core-020-auto.uf2` です。対象は PicoCalc と Pico 2（RP2350、内蔵 Flash 4 MiB）の組合せです。資格確認済みの RC.4 と同一の Core を使用し、画面と `VER` には `0.2.0-rc.4` と表示されます。

## 更新

1. `core-020-auto.uf2` の SHA-256 を `SHA256SUMS.txt` と照合します。
2. Pico 2 を BOOTSEL モードで起動し、PC に表示されたドライブへ UF2 をコピーします。
3. 再起動後、Console で `VER` と `MEM` を確認します。Core UF2 の書込み先は `[0x10000000, 0x10040000)` です。既存の LittleFS と SD は引き続き使用できます。

## 起動時と運用中の動作

起動時は SAFE を基準に Read と Write を照合し、STRETCH、MIXED、PRODUCT、SAFE のいずれかを選びます。SAFE の検証にも失敗した場合や PSRAM を検出できない場合は、PSRAM を無効にして起動を続けます。

運用中に転送異常を検出した場合は、その場で別の速度に切り替わらず、影響した領域を隔離して既存の XMEM ハンドルを失効させ、PSRAM をオフラインにします。再起動で AUTO の診断をやり直します。高速動作で障害が再発する場合は、別配布の **Compatibility / Recovery** を取得して PRODUCT 固定版へ切り替えてください。[復旧手順](RECOVERY-0.2.0.md)

高速動作は **CONDITIONAL-RELEASE** です。物理波形、個体差、温度・電圧の評価は **ELECTRICAL-PENDING** です。[既知の制約](KNOWN-LIMITATIONS-0.2.0.md)

[リリースノート](RELEASE-NOTES-0.2.0.md) · [配布判定](XMEM-020-FINAL-DISTRIBUTION.md)
