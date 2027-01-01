# LittleDOʳS 0.2.0

PicoCalc RP2350 の 8 MiB PSRAM を XMEM として XAP から使用できます。通常配布は AUTO のみです。高速動作で障害が再発した場合に使う PRODUCT 固定版は、Compatibility / Recovery パッケージとして別途取得できます。STRETCH と SAFE の固定版は開発・診断用です。

- **起動時のフォールバック。** AUTO は SAFE を基準に Read と Write を照合し、STRETCH、MIXED、PRODUCT、SAFE、または PSRAM 無効を選びます。
- **運用中の障害隔離。** DMA・バス異常を検出すると、不完全な Read をゼロ化し、影響した領域を隔離して既存ハンドルを失効させます。PSRAM をオフラインにし、その場での速度切替は行いません。再起動で診断をやり直せます。[PRODUCT 固定版への復旧手順](RECOVERY-0.2.0.md)
- 独立した PIO のステートマシンで CE# Low のデジタル上限を制御します。
- PicoCalc Audio の予約枠を確保し、PSRAM を使う構成でも実機の PWM 再生を確認しました。
- XAP と XSV のパッケージ ABI は 1.0、XMEM ABI は 1.1 です。

高速動作の判定は **CONDITIONAL-RELEASE** です。PicoCalc RP2350A A2 一台、150 MHz で機能を評価しました。物理波形・個体差・温度・電圧条件は **ELECTRICAL-PENDING** です。[既知の制約](KNOWN-LIMITATIONS-0.2.0.md)

配布 Core は資格確認済み RC.4 と同一です。ファームウェアのバージョン表示は `0.2.0-rc.4` です。[配布判定](XMEM-020-FINAL-DISTRIBUTION.md)
